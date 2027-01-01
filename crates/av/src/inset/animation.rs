//! Independent GIF decoder for transparent, loopable overlays. Windows
//! Imaging Component normally returns only the first frame of the file.
//! Keep one canvas and the region required by "restore previous" disposal.
use super::*;
use ::gif::{ColorOutput, DecodeOptions, Decoder, DisposalMethod, MemoryLimit};
use std::{fs::File, io::BufReader, num::NonZeroU64};

type Source = Decoder<BufReader<File>>;
const MAX_AREA: usize = 4096 * 2160;
fn decoder(path: &Path, scan: bool) -> Result<Source> {
    let file = File::open(path).map_err(|_| problem(path))?;
    let mut config = DecodeOptions::new();
    config.set_color_output(ColorOutput::RGBA);
    config.check_frame_consistency(true);
    config.set_memory_limit(MemoryLimit::Bytes(NonZeroU64::new((4 * MAX_AREA) as u64).unwrap()));
    config.skip_frame_decoding(scan);
    let source = config.read_info(BufReader::new(file)).map_err(|_| problem(path))?;
    let (w, h) = (source.width() as usize, source.height() as usize);
    if !(1..=MAX_AREA).contains(&(w * h)) || w > 16384 || h > 16384 {
        return Err(problem(path));
    }
    Ok(source)
}

fn delay(delay: u16) -> u64 {
    u64::from(delay.max(1))
}

pub(super) fn open(path: PathBuf) -> Result<Video> {
    let mut source = decoder(&path, true)?;
    let size = (source.width() as u32, source.height() as u32);
    let (mut hundredths, mut frames) = (0u64, 0u64);
    while let Some(frame) = source.read_next_frame().map_err(|_| problem(&path))? {
        hundredths += delay(frame.delay);
        frames += 1;
        if frames > 100_000 || hundredths > 86_400 * 100 {
            return Err(problem(&path));
        }
    }
    let duration = hundredths as f64 / 100.;
    let video = Video { path, start: 0., speed: 1., duration, size, frame: Frame::Original, mirror: false, repeat: true };
    if !video.valid(duration) {
        return Err(problem(&video.path));
    }
    Animation::new(&video.path)?.prepare(0., &mut || true)?;
    Ok(video)
}

#[derive(Default)]
struct Previous {
    top: usize,
    left: usize,
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}

impl Previous {
    fn apply(&mut self, image: &mut [u8], stride: usize) {
        for row in 0..self.height {
            let from = (row + self.top) * stride + self.left;
            let dst = &mut image[from..from + self.width];
            if self.pixels.is_empty() { dst.fill(0) } else { dst.copy_from_slice(&self.pixels[row * self.width..(row + 1) * self.width]) }
        }
        self.height = 0;
        self.pixels.clear();
    }
}

pub(super) struct Animation {
    decoder: Source,
    path: PathBuf,
    image: Vec<u8>,
    previous: Previous,
    start: u64,
    end: u64,
}

impl Animation {
    pub fn new(path: &Path) -> Result<Self> {
        let decoder = decoder(path, false)?;
        let image = vec![0; decoder.width() as usize * decoder.height() as usize * 4];
        Ok(Self { decoder, path: path.into(), image, previous: Previous::default(), start: 0, end: 0 })
    }
    pub fn size(&self) -> (u32, u32) {
        (self.decoder.width() as u32, self.decoder.height() as u32)
    }
    pub fn prepare(&mut self, time: f64, alive: &mut dyn FnMut() -> bool) -> Result<Option<f64>> {
        let required = (time * 100. + 1e-7).floor() as u64;
        if required < self.start {
            *self = Self::new(&self.path)?;
        }
        let stride = self.decoder.width() as usize * 4;
        while self.end <= required {
            if !alive() {
                return Ok(None);
            }
            let Some(frame) = self.decoder.read_next_frame().map_err(|_| problem(&self.path))? else { return Err(problem(&self.path)) };
            let (w, h) = (frame.width as usize * 4, frame.height as usize);
            let (left, top) = (frame.left as usize * 4, frame.top as usize);
            if left + w > stride || (top + h) * stride > self.image.len() || w * h != frame.buffer.len() || w * h == 0 {
                return Err(problem(&self.path));
            }
            self.previous.apply(&mut self.image, stride);
            if matches!(frame.dispose, DisposalMethod::Previous | DisposalMethod::Background) {
                (self.previous.width, self.previous.height, self.previous.left, self.previous.top) = (w, h, left, top);
            }
            for (n, row) in frame.buffer.chunks_exact(w).enumerate() {
                let a = (top + n) * stride + left;
                let out = &mut self.image[a..a + w];
                if frame.dispose == DisposalMethod::Previous {
                    self.previous.pixels.extend_from_slice(out);
                }
                for (src, dst) in row.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
                    if src[3] != 0 {
                        dst.copy_from_slice(&[src[2], src[1], src[0], 255]);
                    }
                }
            }
            self.start = self.end;
            self.end += delay(frame.delay);
        }
        Ok(Some(self.start as f64 / 100.))
    }
    pub fn show(&self, size: (u32, u32)) -> Shown {
        let (w, h) = self.size();
        let (width, height) = size;
        let pixels = if (w, h) == size {
            self.image.clone()
        } else {
            let mut pixels = vec![0; width as usize * height as usize * 4];
            for y in 0..height {
                let sy = (2 * y + 1) * h / (2 * height);
                for x in 0..width {
                    let sx = (2 * x + 1) * w / (2 * width);
                    let a = ((sy * w + sx) * 4) as usize;
                    let b = ((y * width + x) * 4) as usize;
                    pixels[b..b + 4].copy_from_slice(&self.image[a..a + 4]);
                }
            }
            pixels
        };
        Shown { pixels, width, height, time: self.start as f64 / 100. }
    }
}

#[test]
fn restores_transparent_partial_frames_and_rewinds_to_the_first_frame() {
    use ::gif::{Encoder, Frame as Cell};
    let path = std::env::temp_dir().join(format!("replay-dispose-{}.gif", std::process::id()));
    let file = File::create_new(&path).unwrap();
    let mut output = Encoder::new(file, 4, 2, &[0, 0, 0, 255, 0, 0, 0, 0, 255, 0, 255, 0]).unwrap();
    for (left, width, dispose, pixels) in [
        (0, 4, DisposalMethod::Keep, vec![1, 1, 1, 0]),
        (1, 2, DisposalMethod::Previous, vec![2, 0]),
        (2, 1, DisposalMethod::Background, vec![3]),
        (3, 1, DisposalMethod::Keep, vec![2]),
    ] {
        output.write_frame(&Cell { left, width, height: 1, delay: 10, dispose, buffer: pixels.into(), transparent: Some(0), ..Default::default() }).unwrap();
    }
    drop(output);
    let video = open(path.clone()).unwrap();
    assert_eq!(video.duration, 0.4);
    let mut gif = Animation::new(&path).unwrap();
    let red = [0u8, 0, 255, 255];
    let blue = [255, 0, 0, 255];
    let green = [0, 255, 0, 255];
    let blank = [0; 4];
    for (at, expected) in [
        (0., [red, red, red, blank]),
        (0.1, [red, blue, red, blank]),
        (0.2, [red, red, green, blank]),
        (0.3, [red, red, blank, blue]),
        (0.51, [red, blue, red, blank]),
    ] {
        gif.prepare(video.source_time(at), &mut || true).unwrap();
        assert_eq!(&gif.show((4, 2)).pixels[..16], expected.concat());
    }
    drop(gif);
    std::fs::remove_file(path).unwrap();
}
