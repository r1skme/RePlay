//! Optional interoperability test. This generates short mono measurement
//! pulses with a separate FFmpeg binary and decodes them in the shipped AV.
use replay_av::{
    RATE,
    dub::{self, Cue, Role},
};
use std::process::Command;

#[test]
#[ignore = "needs an external ffmpeg with MP3, Opus and Vorbis encoders"]
fn seek_and_decode_local_audio_formats() {
    let dir = std::env::temp_dir().join(format!("replay-dub-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    struct Place(std::path::PathBuf);
    impl Drop for Place {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _place = Place(dir.clone());
    let mut problems = Vec::new();
    for (codec, ext) in [
        ("pcm_s16le", "wav"),
        ("pcm_s24le", "wav"),
        ("pcm_f32le", "wav"),
        ("flac", "flac"),
        ("libmp3lame", "mp3"),
        ("aac", "aac"),
        ("aac", "m4a"),
        ("libopus", "opus"),
        ("libvorbis", "ogg"),
    ] {
        let path = dir.join(format!("{codec}.{ext}"));
        let sample_rate = if codec == "libopus" { "48000" } else { "44100" };
        let done = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-nostdin",
                "-f",
                "lavfi",
                "-i",
                "sine=f=723:r=44100:d=3.0",
                "-af",
                "volume=0:enable='lt(t,1.4)+gt(t,2.3)'",
                "-ar",
                sample_rate,
                "-c:a",
                codec,
            ])
            .arg(&path)
            .status()
            .unwrap();
        assert!(done.success(), "Generate {codec}.{ext}");
        let result = (|| -> replay_av::Result<_> {
            let duration = dub::inspect(&path)?;
            let wave = replay_av::peaks_range(&path, 0, 20, 1, 2, &mut || true)?;
            let cue = Cue { from: 1., to: 2.8, fade: 0., ..Cue::new(path, Role::Voice, 0., duration) };
            let mut mixer = dub::Mixer::default();
            let mut levels = vec![];
            for n in 0..18 {
                let mut block = vec![0.; RATE as usize / 5];
                mixer.mix(std::slice::from_ref(&cue), n * i64::from(RATE) / 10, 2 * i64::from(RATE), &mut block)?;
                let level = block.iter().map(|s| s.abs()).fold(0., f32::max);
                levels.push(level);
            }
            Ok((duration, wave, levels))
        })();
        match result {
            Err(e) => problems.push(format!("{codec}.{ext} {e}")),
            Ok((duration, wave, levels)) => {
                let ok = (duration - 3.).abs() < 0.2
                    && wave.len() >= 35
                    && *wave[12..19].iter().max().unwrap() > 5
                    && levels[..3].iter().all(|s| *s < 0.015)
                    && levels[6..11].iter().all(|s| *s > 0.03)
                    && levels[15..].iter().all(|s| *s < 0.015);
                println!("{codec}.{ext} {duration:.4}s {levels:.3?}");
                if !ok {
                    problems.push(format!("{codec}.{ext} incorrect pulse"))
                }
            }
        }
    }
    assert!(problems.is_empty(), "{problems:#?}");
}
