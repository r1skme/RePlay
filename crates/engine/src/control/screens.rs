//! Fan out file commands, never desktop pixels. Each display has a
//! different store, replay ring, muxer, and local cursor sidecar.
use super::*;
use crate::session::display_title;
use replay_core::ipc::{DisplayAction, DisplayStatus};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum State {
    #[default]
    Off,
    Running,
    Paused,
}
#[derive(Default)]
pub(super) struct Group {
    maps: Vec<resources::Display>,
    resolved: Vec<Wanted>,
    /// The first Store is owned by Control, including in single-screen mode.
    others: Vec<Store>,
    states: Vec<State>,
    checkpoint: Option<(i64, usize, Option<String>)>,
    pub refresh: bool,
}

fn record(mut r: Record, n: usize) -> Record {
    if std::mem::take(&mut r.output.by_game) {
        r.output.folder = r.output.folder.join(files::clean(&r.title));
    }
    r.title = display_title(n, &r.title);
    r
}
fn save(mut s: Save, n: usize) -> Save {
    s.title = display_title(n, &s.title);
    s
}

impl Group {
    pub fn invalidate(&mut self) {
        for entry in &mut self.maps {
            entry.invalidate();
        }
    }
    pub fn resolve(&mut self, ids: &[String], handle: &Handle) -> Result<Option<Wanted>, &'static str> {
        let invalid = || tr("Выберите разные подключённые экраны", "Select distinct connected displays");
        if ids.len() < 2 {
            return Err(invalid());
        }
        if self.maps.len() != ids.len() {
            if ids.len() > gpu::monitors().len() {
                return Err(disconnected());
            }
            self.maps.resize_with(ids.len(), Default::default);
        }
        let mut found = Vec::with_capacity(ids.len());
        for (entry, id) in self.maps.iter_mut().zip(ids) {
            let source = entry.get(id).ok_or_else(disconnected)?;
            // An old display name and its new device path can identify
            // the same monitor even if the strings are different.
            if found.contains(&source) {
                return Err(invalid());
            }
            found.push(source);
        }
        if self.others.is_empty() {
            for _ in 1..ids.len() {
                let h = handle.clone();
                self.others.push(Store::start(move |e| h.tell(Act::Store(e))));
            }
            self.states = vec![State::Off; ids.len()];
            self.refresh = true;
        }
        if self.states.len() != found.len() {
            return Err(invalid());
        }
        self.resolved = found;
        Ok(self.resolved.first().copied())
    }
    pub fn changed(&self, session: &Session) -> bool {
        !self.others.is_empty() && self.resolved.iter().copied().ne(session.displays().map(|(w, _, _)| w))
    }
    pub fn count(&self) -> usize {
        self.others.len() + 1
    }
    pub fn outputs(&self, first: Wanted, main: &Store, replay: bool) -> Vec<(Wanted, Sender<Msg>, bool)> {
        std::iter::once((first, main.send.clone()))
            .chain(self.resolved.iter().copied().skip(1).zip(self.others.iter().map(|s| s.send.clone())))
            .enumerate()
            .map(|(n, (w, out))| (w, out, replay || self.states.get(n) != Some(&State::Off)))
            .collect()
    }
    fn stores<'a>(&'a self, main: &'a Store) -> impl Iterator<Item = &'a Store> + 'a {
        std::iter::once(main).chain(&self.others)
    }
    pub fn send(&self, main: &Store, m: Msg) {
        let send = |msg| {
            let _ = main.send.send(msg);
        };
        if self.others.is_empty() {
            if let Msg::Record(r) = m {
                main.begin(r);
            } else {
                send(m);
            }
            return;
        }
        match m {
            Msg::Record(r) => {
                for (n, s) in self.stores(main).enumerate() {
                    s.begin(record(r.clone(), n));
                }
            }
            Msg::Save(request) => {
                for (n, s) in self.stores(main).enumerate() {
                    let _ = s.send.send(Msg::Save(save(request.clone(), n)));
                }
            }
            other => {
                for store in &self.others {
                    let copy = match &other {
                        Msg::Pause(on) => Msg::Pause(*on),
                        Msg::StopRecord => Msg::StopRecord,
                        Msg::Marker(label) => Msg::Marker(label.clone()),
                        Msg::Ring(plan) => Msg::Ring(plan.clone()),
                        Msg::SourceChanged => Msg::SourceChanged,
                        // Recovery inspects the common folder exactly once.
                        _ => break,
                    };
                    let _ = store.send.send(copy);
                }
                send(other);
            }
        }
    }
    /// Return the new global recording and pause status only for the
    /// failed take. The other files continue on the shared clock.
    pub fn retire(&mut self, main: &Store, ticket: u64) -> Option<(bool, bool, usize)> {
        let n = self.stores(main).position(|s| s.owns(ticket))?;
        if self.states.is_empty() {
            return Some((false, false, n));
        }
        if self.states[n] == State::Off {
            return None;
        }
        self.states[n] = State::Off;
        let running = self.states.iter().any(|s| *s != State::Off);
        Some((running, running && !self.states.contains(&State::Running), n))
    }

    pub fn sync(&self, session: Option<&Session>, replay: bool) {
        if self.states.is_empty() {
            return;
        }
        if let Some(session) = session {
            for (state, (_, _, stats)) in self.states.iter().zip(session.displays()) {
                stats.rest(!replay && *state != State::Running);
            }
        }
    }
    pub fn stop(&mut self) {
        for s in &mut self.others {
            s.stop();
        }
    }
    pub fn set_recording(&mut self, active: bool) {
        self.states.fill(if active { State::Running } else { State::Off });
    }
    pub fn pause(&mut self, on: bool) {
        for state in &mut self.states {
            if *state != State::Off {
                *state = if on { State::Paused } else { State::Running };
            }
        }
    }
    pub fn checkpoint(&mut self, ticket: i64) {
        self.checkpoint = Some((ticket, self.count(), None));
    }
    pub fn complete(&mut self, ticket: i64, why: Option<String>) -> Option<(i64, Option<String>)> {
        let (id, left, error) = self.checkpoint.as_mut()?;
        if *id != ticket {
            return None;
        }
        if error.is_none() {
            *error = why;
        }
        *left -= 1;
        if *left != 0 {
            return None;
        }
        self.checkpoint.take().map(|(id, _, error)| (id, error))
    }
}

impl Control {
    fn attach_display(&mut self, n: usize) -> Result<(), String> {
        let Some(session) = self.session.as_mut().filter(|s| s.deferred(n)) else { return Ok(()) };
        let mut c = self.c.clone();
        ease(&mut c, self.easier);
        session.attach(n, &c, self.easier, self.live.clone())
    }

    // Starting replay during a manual take is allowed to activate more
    // displays, but never to close or restart the existing file.
    pub(super) fn attach_group(&mut self) -> Result<(), String> {
        for n in 0..self.group.states.len() {
            if let Err(why) = self.attach_display(n) {
                self.group.sync(self.session.as_ref(), false);
                return Err(why);
            }
        }
        Ok(())
    }

    pub(super) fn display_action(&mut self, id: String, action: DisplayAction) -> Answer {
        use DisplayAction::*;
        let fail = |why: &str| Answer::Failed { why: why.into() };
        let bad = || fail(tr("Обновите список экранов", "Refresh the display list"));
        let Target::Screens(ids) = &self.c.video.target else { return bad() };
        let Some(n) = ids.iter().position(|k| k == &id) else { return bad() };
        if action == Start {
            if self.asleep {
                return fail(tr("Экран недоступен", "Screen is unavailable"));
            }
            if let Err(why) = self.fixed_source(false) {
                return fail(why);
            }
            if self.session.as_ref().is_some_and(|s| self.group.changed(s)) {
                return bad();
            }
        }
        let Some(state) = self.group.states.get(n).copied() else { return bad() };
        let Some(store) = self.group.stores(&self.store).nth(n) else { return bad() };
        let send = store.send.clone();
        let has_data = store.stats.held_ms.load(Relaxed) > 0;
        let mut next = state;
        match action {
            Save => {
                if self.ring.is_none() || !has_data {
                    return fail(tr("Нет повтора этого экрана", "No replay on this display"));
                }
                let request = self.save_request(None, self.title(), None);
                let _ = send.send(Msg::Save(save(request, n)));
                self.tone(Tone::Save);
                return Answer::Done;
            }
            Start if state == State::Off => {
                let first = !self.recording;
                let r = self.record_request();
                let force = r.lead_in <= 0.;
                if !store.begin(record(r, n)) {
                    return bad();
                }
                if self.session.is_none() {
                    self.group.states[n] = State::Running;
                    self.recording = true;
                    self.next_try = 0;
                    self.update();
                    if self.session.is_none() {
                        self.group.states[n] = State::Off;
                        self.recording = self.group.states.iter().any(|s| *s != State::Off);
                        self.paused = self.recording && !self.group.states.contains(&State::Running);
                        let _ = send.send(Msg::StopRecord);
                        return fail(if self.problem.is_empty() { tr("Запись не началась", "Recording did not start") } else { &self.problem });
                    }
                } else if let Err(why) = self.attach_display(n) {
                    let _ = send.send(Msg::StopRecord);
                    return fail(&why);
                } else if force && let Some(session) = &self.session {
                    session.keyframe_at(n);
                }
                if first {
                    self.tone(Tone::Start);
                    self.notice(Mark::Recording, tr("Запись идёт", "Recording"), &display_title(n, ""), None);
                }
                next = State::Running;
            }
            Finish if state != State::Off => {
                if self.group.states.iter().filter(|s| **s != State::Off).count() == 1 {
                    return self.command(Command::Record);
                }
                let _ = send.send(Msg::StopRecord);
                next = State::Off;
            }
            Pause if state == State::Running => {
                let _ = send.send(Msg::Pause(true));
                next = State::Paused;
            }
            Resume if state == State::Paused => {
                let _ = send.send(Msg::Pause(false));
                if let Some(s) = &self.session {
                    s.keyframe_at(n);
                }
                next = State::Running;
            }
            _ => {}
        }
        self.group.states[n] = next;
        self.group.sync(self.session.as_ref(), self.replay);
        self.recording = self.group.states.iter().any(|s| *s != State::Off);
        self.paused = self.recording && !self.group.states.contains(&State::Running);
        self.show_light();
        Answer::Done
    }

    pub(super) fn display_status(&self, st: &mut Status) {
        let Target::Screens(ids) = &self.c.video.target else { return };
        if ids.len() != self.group.states.len() {
            // No acquisition or encoder for a dormant group. The UI can
            // still request a single display by its persistent identifier.
            if !self.replay && !self.recording && self.session.is_none() && ids.len() > 1 {
                st.displays = ids.iter().cloned().map(|id| DisplayStatus { id, ..Default::default() }).collect();
            }
            return;
        }
        let mut video = self.session.as_ref().map(|s| s.displays());
        for ((id, state), store) in ids.iter().zip(&self.group.states).zip(self.group.stores(&self.store)) {
            let mut display = DisplayStatus {
                id: id.clone(),
                recording: self.recording && *state != State::Off,
                paused: self.recording && *state == State::Paused,
                held_secs: store.stats.held_ms.load(Relaxed) as f64 / 1000.,
                held_bytes: store.stats.held_bytes.load(Relaxed),
                recorded_secs: store.stats.recorded_ms.load(Relaxed) as f64 / 1000.,
                recorded_bytes: store.stats.recorded_bytes.load(Relaxed),
                ..Default::default()
            };
            if let Some((_, about, stats)) = video.as_mut().and_then(Iterator::next) {
                display.width = about.width;
                display.height = about.height;
                display.source = if about.width > 0 { stats.source().0.into() } else { String::new() };
                display.encoder = about.encoder.clone();
                display.fps = if stats.idle() || display.width == 0 { 0 } else { stats.sampling.load(Relaxed) };
                if !st.displays.iter().any(|d| d.fps > 0) && display.fps > 0 {
                    st.fresh = stats.rate.load(Relaxed) as f32 / 10.;
                    st.source_size = stats.source().1;
                }
                display.lost = stats.lost.load(Relaxed);
                display.total = stats.total.load(Relaxed);
                display.repeated = stats.repeated.load(Relaxed);
                display.mbps = stats.mbits.load(Relaxed) as f32 / 10.;
                st.hardware &= about.hardware;
            }
            st.displays.push(display);
        }
        // The first selected monitor may be stopped, or it may never
        // have started. Use an actually running encoder for Home.
        if let Some(current) = st.displays.iter().find(|d| d.fps > 0).or_else(|| st.displays.iter().find(|d| d.width > 0)) {
            st.width = current.width;
            st.height = current.height;
            st.source.clone_from(&current.source);
            st.encoder.clone_from(&current.encoder);
            st.fps = st.displays.iter().filter(|d| d.fps > 0).map(|d| d.fps).min().unwrap_or(st.fps);
        }
        st.recorded_secs = st.displays.iter().filter(|d| d.recording).map(|d| d.recorded_secs).fold(0., f64::max);
        st.recorded_bytes = st.displays.iter().filter(|d| d.recording).map(|d| d.recorded_bytes).sum();
        st.held_secs = st.displays.iter().map(|d| d.held_secs).reduce(f64::min).unwrap_or(0.);
        st.held_bytes = st.displays.iter().map(|d| d.held_bytes).sum();
        st.total = st.displays.iter().map(|d| d.total).sum();
        st.repeated = st.displays.iter().map(|d| d.repeated).sum();
        st.lost = st.displays.iter().map(|d| d.lost).sum();
        st.mbps = st.displays.iter().map(|d| d.mbps).sum();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_broken_file_leaves_the_other_screen_running() {
        let mut main = Store::start(|_| {});
        let mut group = Group { others: vec![Store::start(|_| {})], states: vec![State::Running, State::Running], ..Default::default() };
        let c = Config::default();
        let request = Record { ticket: 0, title: "Group".into(), audio: c.audio, output: c.output, lead_in: 0. };
        group.send(&main, Msg::Record(request.clone()));
        let ticket = group.others[0].current_ticket();
        assert_eq!(group.retire(&main, ticket), Some((true, false, 1)));
        assert!(group.states[0] == State::Running && group.states[1] == State::Off);
        assert_eq!(group.retire(&main, ticket), None);
        group.others[0].send.send(Msg::StopRecord).unwrap();
        assert!(group.others[0].begin(request));
        group.states[1] = State::Paused;
        assert_eq!(group.retire(&main, ticket), None);
        assert_eq!(group.retire(&main, main.current_ticket()), Some((true, true, 0)));
        assert_eq!(group.retire(&main, group.others[0].current_ticket()), Some((false, false, 1)));
        group.stop();
        main.stop();
    }
    #[test]
    fn retarget_waits_for_every_file_and_does_not_lose_the_first_error() {
        let mut g = Group { checkpoint: Some((49, 3, None)), ..Default::default() };
        assert_eq!(g.complete(12, None), None);
        assert_eq!(g.complete(49, Some("out of space".into())), None);
        assert_eq!(g.complete(49, None), None);
        assert_eq!(g.complete(49, Some("second".into())), Some((49, Some("out of space".into()))));
        assert_eq!(g.complete(49, None), None);
    }
}
