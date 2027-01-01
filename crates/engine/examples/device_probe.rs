//! Measure device discovery separately from the explicit codec check.
//! No capture, no recording, and no audio endpoints with REPLAY_TEST_SILENT.
use replay_engine::diag;
use std::time::Instant;
fn main() {
    for test in [false, true] {
        let begin = Instant::now();
        let d = diag::devices(None, test);
        println!(
            "{} {:.3} ms, {} displays, codecs {:?}",
            if test { "optional test" } else { "settings" },
            begin.elapsed().as_secs_f64() * 1000.,
            d.screens.len(),
            d.encoders.iter().map(|e| (&e.name, e.ten_bit)).collect::<Vec<_>>()
        );
        if !test {
            assert!(!d.tested && d.encoders.is_empty());
        }
    }
}
