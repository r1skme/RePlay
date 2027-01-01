//! One in-flight filter task per editor. Changing a mask while it runs
//! invalidates that result, without queuing one job for each mouse event.
//! The texture belongs to the UI thread. CPU pixels can be reused on export.
use super::*;

type Product = (Vec<Mark>, Arc<Vec<u8>>);
#[derive(Default)]
pub(super) struct Preview {
    shown: Vec<Mark>,
    pixels: Option<Arc<Vec<u8>>>,
    texture: Option<(u32, Image)>,
    work: Option<Receiver<Product>>,
}

impl Preview {
    pub fn texture(&self, sheet: &Sheet) -> Option<&Image> {
        self.texture.as_ref().filter(|_| self.matches(sheet)).map(|(_, i)| i)
    }
    pub fn matches(&self, sheet: &Sheet) -> bool {
        self.shown.iter().eq(sheet.marks.iter().filter(|m| m.tool.filter()))
    }
    pub fn cached(&self, sheet: &Sheet) -> Option<Arc<Vec<u8>>> {
        if self.matches(sheet) { self.pixels.clone() } else { None }
    }
    pub fn sample<'a>(&'a self, sheet: &Sheet, source: &'a Shot) -> Option<&'a [u8]> {
        self.matches(sheet).then(|| self.pixels.as_deref().unwrap_or(&source.pixels).as_slice())
    }
    fn launch(&mut self, source: &Arc<Shot>, sheet: &Sheet, waker: Waker) -> bool {
        let input = source.clone();
        let marks = sheet.marks.iter().filter(|m| m.tool.filter()).cloned().collect::<Vec<_>>();
        let (tx, rx) = mpsc::sync_channel(1);
        if std::thread::Builder::new()
            .name("image preview".into())
            .spawn(move || {
                crate::gently();
                let result = filters::apply(&input, &marks).into_owned();
                if tx.send((marks, Arc::new(result))).is_ok() {
                    waker.wake();
                }
            })
            .is_err()
        {
            return false;
        }
        self.work = Some(rx);
        true
    }

    /// The caller must cover affected areas and suppress the magnifier when
    /// the texture belongs to a previous version of the document.
    pub fn sync(&mut self, c: &Canvas, source: &Arc<Shot>, sheet: &Sheet, waker: Waker, dragging: bool) -> Option<(&Image, Option<&[Mark]>)> {
        let mut changed = false;
        if let Some(rx) = &self.work {
            match rx.try_recv() {
                Ok((marks, pixels)) => {
                    self.work = None;
                    if marks.iter().eq(sheet.marks.iter().filter(|m| m.tool.filter())) {
                        self.shown = marks;
                        self.pixels = Some(pixels);
                        changed = true;
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => self.work = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if !self.matches(sheet) {
            if !sheet.marks.iter().any(|m| m.tool.filter()) {
                self.shown.clear();
                self.pixels = None;
                changed = true;
            } else if self.work.is_none() && !dragging && !self.launch(source, sheet, waker) {
                // No spare thread: synchronous processing still produces a safe image.
                self.shown = sheet.marks.iter().filter(|m| m.tool.filter()).cloned().collect();
                self.pixels = Some(Arc::new(filters::apply(source, &self.shown).into_owned()));
                changed = true;
            }
        }
        let pixels = self.pixels.as_deref().unwrap_or(&source.pixels);
        let reuse = self.texture.as_ref().is_some_and(|(serial, i)| *serial == c.serial && (!changed || c.refill(i, pixels).is_ok()));
        if !reuse {
            self.texture = c.load(source.width, source.height, pixels).ok().map(|i| (c.serial, i));
        }
        let stale = (!self.matches(sheet)).then_some(self.shown.as_slice());
        self.texture.as_ref().map(|(_, t)| (t, stale))
    }
}
