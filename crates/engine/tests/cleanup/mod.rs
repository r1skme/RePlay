//! Only for directories freshly and exclusively created by a test.
pub struct Owned(pub std::path::PathBuf);

impl Drop for Owned {
    fn drop(&mut self) {
        for _ in 0..15 {
            match std::fs::remove_dir_all(&self.0) {
                Ok(()) => return,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(40)),
            }
        }
        eprintln!("Test cleanup failed: {}", self.0.display());
        if !std::thread::panicking() {
            panic!("could not delete test recording");
        }
    }
}
