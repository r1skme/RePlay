//! Bounded, ordered AAC workers for the editor. A long export must never
//! queue the whole soundtrack or contend with live recording at high priority.
use super::*;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};

const IN_FLIGHT: usize = 4;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentThread() -> *mut std::ffi::c_void;
    fn SetThreadPriority(thread: *mut std::ffi::c_void, priority: i32) -> i32;
}

pub(crate) fn gently() {
    unsafe {
        SetThreadPriority(GetCurrentThread(), -1);
    }
}

pub(super) fn budget() -> usize {
    thread::available_parallelism().map_or(0, |count| if count.get() <= 2 { 0 } else { (count.get() / 2).min(5) })
}

pub(super) enum Encoder {
    Inline(SoundEncoder),
    Worker(Worker),
}

impl Encoder {
    pub fn new(encoder: SoundEncoder, parallel: bool, kbps: u32) -> Result<Self> {
        if !parallel {
            return Ok(Self::Inline(encoder));
        }
        match Worker::start(encoder) {
            Ok(worker) => Ok(Self::Worker(worker)),
            Err(_) => Ok(Self::Inline(SoundEncoder::open(SoundCodec::Aac, kbps, 0)?)),
        }
    }

    pub fn push(&mut self, values: &mut Vec<f32>, mut write: impl FnMut(Out<'_>) -> Result<()>) -> Result<()> {
        match self {
            Self::Inline(encoder) => {
                let mut status = Ok(());
                encoder.push(values, |packet| {
                    if status.is_ok() {
                        status = write(packet);
                    }
                })?;
                status
            }
            Self::Worker(worker) => {
                let old = if worker.buffered >= IN_FLIGHT { worker.read(write)? } else { Vec::new() };
                worker.send(Some(std::mem::replace(values, old)))
            }
        }
    }

    pub fn finish(&mut self, mut write: impl FnMut(Out<'_>) -> Result<()>) -> Result<()> {
        match self {
            Self::Inline(encoder) => {
                let mut status = Ok(());
                encoder.finish(|packet| {
                    if status.is_ok() {
                        status = write(packet);
                    }
                })?;
                status
            }
            Self::Worker(worker) => {
                worker.send(None)?;
                while worker.buffered > 0 {
                    worker.read(&mut write)?;
                }
                Ok(())
            }
        }
    }
}

struct Batch {
    storage: Vec<f32>,
    packets: Vec<(i64, Vec<u8>)>,
}

pub(super) struct Worker {
    input: Option<Sender<Option<Vec<f32>>>>,
    output: Receiver<Result<Batch>>,
    handle: Option<JoinHandle<()>>,
    buffered: usize,
}

fn failed() -> Error {
    Error::new("audio export worker stopped")
}

impl Worker {
    fn start(mut encoder: SoundEncoder) -> std::io::Result<Self> {
        let (input, rx) = mpsc::channel::<Option<Vec<f32>>>();
        let (tx, output) = mpsc::channel();
        let handle = thread::Builder::new().name("RePlay AAC".into()).spawn(move || {
            // THREAD_PRIORITY_BELOW_NORMAL. The recording engine keeps its own priorities.
            gently();
            while let Ok(values) = rx.recv() {
                let mut packets = Vec::with_capacity(2);
                let keep = |p: Out<'_>| packets.push((p.pts, p.data.to_vec()));
                let status = match &values {
                    Some(samples) => encoder.push(samples, keep),
                    None => encoder.finish(keep),
                };
                let finished = values.is_none() || status.is_err();
                let batch = status.map(|()| Batch { storage: values.unwrap_or_default(), packets });
                if tx.send(batch).is_err() || finished {
                    break;
                }
            }
        })?;
        Ok(Self { input: Some(input), output, handle: Some(handle), buffered: 0 })
    }
    fn send(&mut self, values: Option<Vec<f32>>) -> Result<()> {
        self.input.as_ref().ok_or_else(failed)?.send(values).map_err(|_| failed())?;
        self.buffered += 1;
        Ok(())
    }
    fn read(&mut self, mut write: impl FnMut(Out<'_>) -> Result<()>) -> Result<Vec<f32>> {
        let batch = self.output.recv().map_err(|_| failed())??;
        self.buffered -= 1;
        for (pts, data) in batch.packets {
            write(Out { pts, dts: pts, key: true, data: &data })?;
        }
        Ok(batch.storage)
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // Close the work channel first. Returning at most IN_FLIGHT+1
        // batches never blocks, even when cancellation discards the result.
        self.input.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoder(parallel: bool) -> Encoder {
        Encoder::new(SoundEncoder::open(SoundCodec::Aac, 192, 0).unwrap(), parallel, 192).unwrap()
    }
    fn encoded(parallel: bool) -> Vec<(i64, Vec<u8>)> {
        let mut lane = encoder(parallel);
        let mut packets = Vec::new();
        let mut record = |o: Out<'_>| {
            assert_eq!(o.dts, o.pts);
            packets.push((o.pts, o.data.to_vec()));
            Ok(())
        };
        for i in 0..31 {
            let mut samples: Vec<_> = (0..2 * (307 + 29 * i)).map(|n| ((n + i) as f32 * 0.03).sin() * 0.3).collect();
            lane.push(&mut samples, &mut record).unwrap();
        }
        lane.finish(&mut record).unwrap();
        packets
    }

    #[test]
    fn worker_keeps_aac_bytes_timestamps_and_partial_tail() {
        let reference = encoded(false);
        assert!(reference.len() > 10);
        assert_eq!(reference, encoded(true));
    }

    #[test]
    fn dropping_an_export_with_pending_work_does_not_wait_for_a_reader() {
        for count in 0..=IN_FLIGHT {
            let mut lane = encoder(true);
            for _ in 0..count {
                lane.push(&mut vec![0.1; 2048], |_| Ok(())).unwrap();
            }
        }
        let mut lane = encoder(true);
        for _ in 0..16 {
            if let Err(e) = lane.push(&mut vec![0.1; 2048], |_| Err(Error::new("writer closed"))) {
                assert_eq!(e.text, "writer closed");
                return;
            }
        }
        panic!("writer failure was lost");
    }
}
