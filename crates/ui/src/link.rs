//! Talks to the recorder, which is another process, without ever making the window wait for it.

use crate::window::Waker;
use replay_core::ipc::{self, Answer, Command, Devices, Status};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::UI::WindowsAndMessaging::IsIconic;

#[derive(Default)]
pub struct Seen {
    /// None while the recorder does not run.
    pub status: Option<Status>,
    pub asked: bool,
    pub devices: Option<Devices>,
    /// What went wrong with commands. Taken by the window.
    pub told: Vec<String>,
}

enum Ask {
    Do(Command),
    Devices,
}

#[derive(Clone)]
pub struct Link {
    send: Option<Sender<Ask>>,
    pub seen: Arc<Mutex<Seen>>,
}

impl Link {
    pub fn start(waker: Waker) -> Self {
        let (send, receive) = channel();
        let seen = Arc::new(Mutex::new(Seen::default()));
        let shared = seen.clone();
        let _ = std::thread::Builder::new().name("link".into()).stack_size(1 << 18).spawn(move || {
            let mut last = None;
            loop {
                let status = match ipc::ask(&Command::Status) {
                    Ok(Answer::Status(s)) => Some(*s),
                    _ => None,
                };
                {
                    let mut s = shared.lock().unwrap();
                    (s.status, s.asked) = (status.clone(), true);
                }
                if status != last || last.is_none() {
                    last = status;
                    waker.wake();
                }
                let hidden = unsafe { IsIconic(waker.handle()) }.as_bool();
                match receive.recv_timeout(Duration::from_millis(if hidden { 3000 } else { 500 })) {
                    Ok(Ask::Do(c)) => {
                        let why = match ipc::ask(&c) {
                            Ok(Answer::Failed { why }) => why,
                            Ok(_) => continue,
                            Err(_) => replay_core::tr("Рекордер не запущен", "The recorder is not running").to_string(),
                        };
                        shared.lock().unwrap().told.push(why);
                        waker.wake();
                    }
                    Ok(Ask::Devices) => {
                        if let Ok(Answer::Devices(d)) = ipc::ask(&Command::Devices) {
                            shared.lock().unwrap().devices = Some(d);
                            waker.wake();
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        });
        Link { send: Some(send), seen }
    }

    /// Shows a certain state instead of asking, for tests and pictures.
    pub fn fixed(status: Option<Status>, devices: Option<Devices>) -> Self {
        Link { send: None, seen: Arc::new(Mutex::new(Seen { status, asked: true, devices, told: Vec::new() })) }
    }

    pub fn tell(&self, c: Command) {
        if let Some(s) = &self.send {
            let _ = s.send(Ask::Do(c));
        }
    }

    pub fn ask_devices(&self) {
        if let Some(s) = &self.send {
            let _ = s.send(Ask::Devices);
        }
    }

    pub fn status(&self) -> Option<Status> {
        self.seen.lock().unwrap().status.clone()
    }
}

/// Something that takes a while, such as an export. They run one after the other, below everything else on the PC.
#[derive(Clone)]
pub struct Job {
    pub id: u32,
    pub title: String,
    pub part: f64,
    pub stop: bool,
    pub result: Option<Result<Outcome, String>>,
    pub started: Option<Instant>,
    pub ended: Option<Instant>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    pub text: String,
    pub path: Option<std::path::PathBuf>,
}

pub type Progress<'a> = &'a mut dyn FnMut(f64) -> bool;
type Work = Box<dyn FnOnce(Progress) -> Result<Outcome, String> + Send>;

enum Task {
    Run(u32, Work),
    After(Box<dyn FnOnce() + Send>),
}

#[derive(Clone)]
pub struct Jobs {
    pub list: Arc<Mutex<Vec<Job>>>,
    send: Sender<Task>,
}

impl Jobs {
    pub fn start(waker: Waker) -> Self {
        let (send, receive) = channel::<Task>();
        let list: Arc<Mutex<Vec<Job>>> = Default::default();
        let shared = list.clone();
        let _ = std::thread::Builder::new().name("jobs".into()).spawn(move || {
            crate::gently();
            for task in receive {
                let (id, work) = match task {
                    Task::After(done) => {
                        done();
                        continue;
                    }
                    Task::Run(id, work) => (id, work),
                };
                let mut told = Instant::now();
                if let Some(item) = shared.lock().unwrap().iter_mut().find(|j| j.id == id) {
                    item.started = Some(told);
                }
                let stop = |list: &Mutex<Vec<Job>>| list.lock().unwrap().iter().any(|j| j.id == id && j.stop);
                let result = if stop(&shared) {
                    Err(String::new())
                } else {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        work(&mut |part| {
                            let mut l = shared.lock().unwrap();
                            let Some(j) = l.iter_mut().find(|j| j.id == id) else { return false };
                            if part.is_finite() {
                                j.part = part.clamp(0., 1.);
                            }
                            let go = !j.stop;
                            drop(l);
                            if told.elapsed() > Duration::from_millis(100) {
                                told = Instant::now();
                                waker.wake();
                            }
                            go
                        })
                    }))
                    .unwrap_or_else(|_| Err(replay_core::tr("Задача прервана из-за ошибки", "The task stopped unexpectedly").into()))
                };
                if let Err(e) = &result
                    && !e.is_empty()
                {
                    replay_core::log!("Job failed: {e}");
                }
                let mut l = shared.lock().unwrap();
                if let Some(j) = l.iter_mut().find(|j| j.id == id) {
                    if j.stop {
                        // The user knows.
                        j.id = 0;
                    }
                    (j.result, j.ended) = (Some(result), Some(Instant::now()));
                }
                l.retain(|j| j.id != 0);
                drop(l);
                waker.wake();
            }
        });
        Jobs { list, send }
    }

    pub fn add(&self, title: impl Into<String>, work: impl FnOnce(Progress) -> Result<Outcome, String> + Send + 'static) {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.list.lock().unwrap().push(Job { id, title: title.into(), part: 0.0, stop: false, result: None, started: None, ended: None });
        if self.send.send(Task::Run(id, Box::new(work))).is_err() {
            self.list.lock().unwrap().iter_mut().filter(|j| j.result.is_none()).for_each(|j| {
                j.result = Some(Err(replay_core::tr("Не удалось запустить задачу", "Task worker is unavailable").into()));
                j.ended = Some(Instant::now());
            });
        }
    }

    /// The completion callback sits behind the current queue. It only runs
    /// after the encoders and their temporary file guards have returned.
    pub fn end_after_queue(&self, cancel: bool, done: impl FnOnce() + Send + 'static) {
        if cancel {
            for j in self.list.lock().unwrap().iter_mut().filter(|j| j.result.is_none()) {
                j.stop = true;
            }
        }
        if let Err(mpsc_err) = self.send.send(Task::After(Box::new(done)))
            && let Task::After(done) = mpsc_err.0
        {
            done();
        }
    }

    pub fn busy(&self) -> bool {
        self.list.lock().unwrap().iter().any(|j| j.result.is_none())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn completion_only_runs_after_cleanup_and_skips_cancelled_work() {
        let jobs = Jobs::start(Waker::NONE);
        let (started, ready) = channel();
        let (release, gate) = channel();
        let (done, wait) = channel();
        let cleaned = Arc::new(AtomicBool::new(false));
        let mark = cleaned.clone();
        jobs.add("active", move |keep| {
            started.send(()).unwrap();
            gate.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(!keep(0.75));
            mark.store(true, Ordering::Release);
            Err(String::new())
        });
        ready.recv_timeout(Duration::from_secs(3)).unwrap();
        let skipped = Arc::new(AtomicBool::new(true));
        let flag = skipped.clone();
        jobs.add("queued", move |_| {
            flag.store(false, Ordering::Release);
            Ok(Outcome::default())
        });
        let after = cleaned.clone();
        jobs.end_after_queue(true, move || done.send(after.load(Ordering::Acquire)).unwrap());
        assert!(wait.try_recv().is_err() && jobs.busy());
        release.send(()).unwrap();
        assert!(wait.recv_timeout(Duration::from_secs(3)).unwrap());
        assert!(skipped.load(Ordering::Acquire));
        assert!(!jobs.busy());
        assert!(jobs.list.lock().unwrap().is_empty());
    }
}
