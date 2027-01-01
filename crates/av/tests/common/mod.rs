//! Stereo PCM measurement tone at 48 kHz. Left channel only, so tests
//! can measure attenuation on the other channel independently.
pub fn wave(path: &std::path::Path, hz: f32) {
    use std::io::Write;
    let mut writer = std::io::BufWriter::new(std::fs::File::create_new(path).unwrap());
    let frames = 48000u32 * 3;
    writer.write_all(b"RIFF").unwrap();
    writer.write_all(&(frames * 4 + 36).to_le_bytes()).unwrap();
    writer.write_all(b"WAVEfmt ").unwrap();
    for n in [16u32, 0x00020001, 48000, 192000, 0x00100004] {
        writer.write_all(&n.to_le_bytes()).unwrap();
    }
    writer.write_all(b"data").unwrap();
    writer.write_all(&(frames * 4).to_le_bytes()).unwrap();
    for frame in 0..frames {
        let s = if (19200..64800).contains(&frame) { (frame as f32 * (std::f32::consts::TAU * hz / 48000.)).sin() * 11000. } else { 0. };
        writer.write_all(&(s as i16).to_le_bytes()).unwrap();
        writer.write_all(&0i16.to_le_bytes()).unwrap();
    }
    writer.flush().unwrap();
}
