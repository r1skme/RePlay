//! Encodes a moving picture and sound with what every Windows has, writes a file and reads it back.
//! Needs the DLLs: `REPLAY_AV` points to them.

use replay_av::*;
use replay_core::config::{Container, Quality, SoundCodec};
use replay_core::ring::{Codec, Format, Packet};

fn paint(f: &mut Frame, n: i64) {
    let inner = f.get_mut();
    let (w, h) = (inner.width as usize, inner.height as usize);
    for y in 0..h {
        let row = unsafe { std::slice::from_raw_parts_mut(inner.data[0].add(y * inner.linesize[0] as usize), w) };
        for (x, p) in row.iter_mut().enumerate() {
            *p = (16 + ((x + y + n as usize * 4) / 8 % 2) * 180) as u8;
        }
    }
    for y in 0..h / 2 {
        unsafe { std::slice::from_raw_parts_mut(inner.data[1].add(y * inner.linesize[1] as usize), w) }.fill(128);
    }
}

fn clip(container: Container, survives: bool, sound: SoundCodec) -> (std::path::PathBuf, Info) {
    patterned_clip(container, survives, sound, false)
}

fn patterned_clip(container: Container, survives: bool, sound: SoundCodec, tail: bool) -> (std::path::PathBuf, Info) {
    let wish = Wish { width: 640, height: 360, quality: Quality::Balanced, ..Default::default() };
    let mut video = VideoEncoder::open_named("h264_mf", Codec::H264, &wish, None).unwrap();
    let mut first = SoundEncoder::open(sound, 160, 0).unwrap();
    let mut second = SoundEncoder::open(sound, 160, 0).unwrap();
    let mut packets: Vec<(u8, bool, i64, i64, Vec<u8>)> = Vec::new();
    for n in 0..180 {
        let mut f = video.picture().unwrap();
        paint(&mut f, n);
        video.send(&f, n, n % 60 == 0).unwrap();
        video.receive(|o| packets.push((0, o.key, o.pts, o.dts, o.data.to_vec()))).unwrap();
        let tone: Vec<f32> = (0..800).flat_map(|i| [((n * 800 + i) as f32 * 0.0576).sin() * 0.5; 2]).collect();
        let blank = vec![0.; 1600];
        first.push(if tail && n < 90 { &blank } else { &tone }, |o| packets.push((1, true, o.pts, o.dts, o.data.to_vec()))).unwrap();
        second.push(if tail { &tone } else { &blank }, |o| packets.push((2, true, o.pts, o.dts, o.data.to_vec()))).unwrap();
    }
    first.finish(|o| packets.push((1, true, o.pts, o.dts, o.data.to_vec()))).unwrap();
    second.finish(|o| packets.push((2, true, o.pts, o.dts, o.data.to_vec()))).unwrap();
    video.finish().unwrap();
    video.receive(|o| packets.push((0, o.key, o.pts, o.dts, o.data.to_vec()))).unwrap();
    let keyframe = packets.iter().find(|p| p.0 == 0 && p.1).unwrap().4.clone();
    let format =
        Format { streams: vec![video.stream(Some(&keyframe)), first.stream("Mix"), second.stream("Mic")], began: 1_798_741_805_000, game: "Test".into() };
    assert!(!format.streams[0].extradata.is_empty());
    static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("replay-av-{}-{n}.{}", std::process::id(), extension(container)));
    let mut m = Muxer::create(&path, &format, &FileOptions { container, survives, title: "Test".into(), streams: vec![] }, 0).unwrap();
    m.chapter(1_000_000, "Ace");
    for (stream, key, pts, dts, data) in &packets {
        m.write(&Packet { pointer: None, stream: *stream, key: *key, pts: *pts, dts: *dts, data }).unwrap();
    }
    m.finish().unwrap();
    let info = Reader::open(&path).unwrap().info().clone();
    (path, info)
}

#[test]
fn files_are_complete() {
    for (container, survives, sound) in [
        (Container::Mp4, true, SoundCodec::Aac),
        (Container::Mp4, false, SoundCodec::Aac),
        (Container::Mkv, true, SoundCodec::Flac),
        (Container::Mov, false, SoundCodec::Pcm),
    ] {
        let (path, info) = clip(container, survives, sound);
        println!("  > {container:?} survives {survives}: {info:?}");
        assert_eq!((info.width, info.height, info.fps), (640, 360, (60, 1)));
        assert!((2.9..=3.1).contains(&info.seconds), "{}", info.seconds);
        assert_eq!(info.sound.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["Mix", "Mic"]);
        assert_eq!(info.chapters.len(), 2);
        assert_eq!(info.chapters[1].1, "Ace");
        let mut r = Reader::open(&path).unwrap();
        let mut v = VideoDecoder::open(&r, None, 2).unwrap();
        let mut s = SoundDecoder::open(&r, r.sound[0]).unwrap();
        let (mut times, mut samples, mut loud, mut first_sound) = (Vec::new(), 0, 0f32, None);
        while let Some(p) = r.read().unwrap() {
            if p.stream == 0 {
                v.send(&p).unwrap();
                while let Some((_, t)) = v.receive().unwrap() {
                    times.push(t);
                }
            } else if p.stream == s.stream {
                s.decode(&p, |t, x| {
                    first_sound.get_or_insert(t);
                    samples += x.len() / 2;
                    loud = x.iter().fold(loud, |a, b| a.max(b.abs()));
                })
                .unwrap();
            }
        }
        v.finish();
        while let Some((_, t)) = v.receive().unwrap() {
            times.push(t);
        }
        assert_eq!(times.len(), 180);
        assert!(times[0].abs() < 0.001, "starts at {}", times[0]);
        assert!((times[179] - 179.0 / 60.0).abs() < 0.002, "ends at {}", times[179]);
        assert!(first_sound.unwrap().abs() < 0.03, "sound starts at {first_sound:?}");
        assert!(samples.abs_diff(144_000) < 6000, "{samples} samples");
        assert!((0.4..=0.6).contains(&loud), "{loud}");
        // Seeking ends at the keyframe before.
        r.seek(1.5).unwrap();
        let t = loop {
            let p = r.read().unwrap().unwrap();
            if p.stream == 0 {
                break p.time;
            }
        };
        assert!((0.9..=1.01).contains(&t), "{t}");
        drop(r);
        std::fs::remove_file(path).unwrap();
    }
}

#[test]
fn sound_costs_little() {
    let noise: Vec<f32> = (0..96_000u32).map(|n| (n.wrapping_mul(2_654_435_761) >> 16) as f32 / 65_536.0 - 0.5).collect();
    for codec in [SoundCodec::Aac, SoundCodec::Flac, SoundCodec::Pcm] {
        let mut e = SoundEncoder::open(codec, 192, 0).unwrap();
        let begin = std::time::Instant::now();
        for _ in 0..20 {
            e.push(&noise, |_| {}).unwrap();
        }
        let each = begin.elapsed().as_secs_f64() / 20.0;
        println!("  > {codec:?}: {:.3} % of one core for a track of loud noise", each * 100.0);
        assert!(each < 0.1);
    }
}

fn times(path: &std::path::Path) -> Vec<f64> {
    let mut r = Reader::open(path).unwrap();
    let mut v = VideoDecoder::open(&r, None, 2).unwrap();
    let mut list = Vec::new();
    while let Some(p) = r.read().unwrap() {
        if p.stream == 0 {
            v.send(&p).unwrap();
            while let Some((_, t)) = v.receive().unwrap() {
                list.push(t);
            }
        }
    }
    v.finish();
    while let Some((_, t)) = v.receive().unwrap() {
        list.push(t);
    }
    list
}

#[test]
fn montages() {
    let (path, _) = clip(Container::Mp4, true, SoundCodec::Aac);
    let out = path.with_extension("cut.mp4");
    let part = |from, to, speed| Part { hold: None, path: path.clone(), from, to, speed };

    // One cut without loss. It begins between two keyframes, and players must not show what lies before.
    cut(&[part(1.5, 2.5, 1.0)], &out, Container::Mp4, &mut |_| true).unwrap();
    let info = Reader::open(&out).unwrap().info().clone();
    let list = times(&out);
    println!("  > cut: {:.3} s, {} pictures from {:.3}, {} tracks", info.seconds, list.len(), list[0], info.sound.len());
    assert!((0.95..=1.06).contains(&info.seconds), "{}", info.seconds);
    assert!(list[0].abs() < 0.02 && (58..=62).contains(&list.len()), "{} from {}", list.len(), list[0]);
    assert_eq!(info.sound.len(), 2);

    std::fs::remove_file(&out).unwrap();
    // Two parts joined.
    cut(&[part(0.0, 1.0, 1.0), part(2.0, 3.0, 1.0)], &out, Container::Mp4, &mut |_| true).unwrap();
    let info = Reader::open(&out).unwrap().info().clone();
    assert!((1.95..=2.05).contains(&info.seconds), "{}", info.seconds);
    assert_eq!(times(&out).len(), 120);
    std::fs::remove_file(&out).unwrap();

    // Encoded again: standing, slow motion, another rate, and not larger than allowed.
    for (shape, speed, fps, most) in [(Shape::Fill(0.5), 0.5, 30, 0u64), (Shape::Blur, 2.0, 60, 0), (Shape::Bars, 1.0, 60, 200_000)] {
        let r = Render {
            effects: Default::default(),
            parts: vec![part(0.5, 2.5, speed), part(0.0, 0.5, 1.0)],
            to: out.clone(),
            container: Container::Mp4,
            size: (270, 480),
            fps: (fps, 1),
            shape,
            codec: replay_core::config::CodecWish::H264,
            quality: Quality::Balanced,
            most_bytes: most,
            gains: vec![1.0, 0.0],
            kbps: 96,
            fade: 0.2,
            vendor: 0,
        };
        let mut last = 0.0;
        let size = render(&r, &mut |p| {
            last = p;
            true
        })
        .unwrap();
        let info = Reader::open(&out).unwrap().info().clone();
        println!("  > {shape:?} {speed}x: {:.3} s, {size} bytes, {}x{}", info.seconds, info.width, info.height);
        assert!((info.seconds - r.seconds()).abs() < 0.08, "{} instead of {}", info.seconds, r.seconds());
        assert_eq!(times(&out).len() as f64, (r.seconds() * fps as f64).round());
        assert!(most == 0 || size <= most);
        assert!(last > 0.8);
        // The sound reaches to the end and is not silent.
        let mut s = SoundSource::open(&out, &[]).unwrap();
        s.seek(r.seconds() * 0.5).unwrap();
        let mut sound = Vec::new();
        s.next(4800, &mut sound).unwrap();
        assert!(sound.iter().any(|x| x.abs() > 0.3), "silence");
        drop(s);
        std::fs::remove_file(&out).unwrap();
    }
    // Cancelling leaves no file.
    assert!(cut(&[part(0.0, 3.0, 1.0)], &out, Container::Mp4, &mut |_| false).is_err());
    assert!(!out.exists());

    let animation = path.with_extension("gif");
    let size = gif(&[part(0.0, 1.0, 1.0)], &animation, 320, 15, &mut |_| true).unwrap();
    println!("  > GIF: {size} bytes");
    assert!(size > 1000);
    let (w, h, pixels) = thumbnail(&path, 1.0, 320).unwrap();
    assert_eq!((w, h, pixels.len()), (320, 180, 320 * 180 * 4));
    let sound = extract_sound(&path, 1, "Mic").unwrap();
    assert!(Reader::open(&sound).unwrap().info().seconds > 2.9);
    for f in [path, animation, sound] {
        std::fs::remove_file(f).unwrap();
    }
}

/// What is left when the PC goes off in the middle of a recording.
#[test]
fn a_cut_off_recording_still_plays() {
    let wish = Wish { width: 320, height: 180, quality: Quality::Light, ..Default::default() };
    let mut video = VideoEncoder::open_named("h264_mf", Codec::H264, &wish, None).unwrap();
    let path = std::env::temp_dir().join(format!("replay-power-{}.mp4", std::process::id()));
    let mut m: Option<Muxer> = None;
    for n in 0..1200 {
        let mut f = video.picture().unwrap();
        paint(&mut f, n);
        video.send(&f, n, n == 0).unwrap();
        let mut packets = Vec::new();
        video.receive(|o| packets.push((o.key, o.pts, o.dts, o.data.to_vec()))).unwrap();
        for (key, pts, dts, data) in packets {
            let m = m.get_or_insert_with(|| {
                let format = Format { streams: vec![video.stream(Some(&data))], began: 0, game: String::new() };
                Muxer::create(&path, &format, &FileOptions { survives: true, ..Default::default() }, 0).unwrap()
            });
            m.write(&Packet { pointer: None, stream: 0, key, pts, dts, data: &data }).unwrap();
        }
    }
    let copy = path.with_extension("copy.mp4");
    std::fs::copy(&path, &copy).unwrap();
    let info = Reader::open(&copy).unwrap().info().clone();
    println!("  > {:.1} of 20 seconds are there without an ending", info.seconds);
    assert!(info.seconds > 13.0);
    drop(m);
    for f in [path, copy] {
        std::fs::remove_file(f).unwrap();
    }
}
#[test]
fn the_editor_finds_every_picture() {
    let (path, _) = clip(Container::Mp4, false, SoundCodec::Aac);
    let mut p = Preview::open(&path, None, (320, 320)).unwrap();
    let mut always = || true;
    let s = p.at(1.5, &mut always).unwrap().unwrap();
    assert_eq!((s.width, s.height, s.pixels.len()), (320, 180, 320 * 180 * 4));
    assert!((s.time - 1.5).abs() < 0.001, "{}", s.time);
    assert!((p.next().unwrap().unwrap().time - 91.0 / 60.0).abs() < 0.001);
    // Back by one picture, then a jump to the last one.
    assert!((p.at(89.0 / 60.0, &mut always).unwrap().unwrap().time - 89.0 / 60.0).abs() < 0.001);
    assert!((p.at(9.0, &mut always).unwrap().unwrap().time - 179.0 / 60.0).abs() < 0.001);
    assert!(p.next().unwrap().is_none());
    let frame = detail_thumbnail(&path, 2.95, 160, &mut always).unwrap().unwrap();
    assert!((frame.time - 2.95).abs() < 0.001, "last second thumbnail is exact");
    assert_eq!((frame.width, frame.height), (160, 90));
    assert!(detail_thumbnail(&path, 1.87, 160, &mut || false).unwrap().is_none());
    let near = p.near(1.5).unwrap().unwrap().time;
    assert!((0.9..=1.01).contains(&near), "{near}");
    assert!(p.at(0.5, &mut || false).unwrap().is_none(), "a search can be given up");

    let list = peaks(&path, 0, 20, &mut always).unwrap();
    assert!((60..=62).contains(&list.len()) && list[5..55].iter().all(|v| (115..145).contains(v)), "{list:?}");
    let range = peaks_range(&path, 0, 20, 1, 1, &mut always).unwrap();
    assert_eq!(range.len(), 20);
    assert!(range.iter().zip(&list[20..40]).all(|(a, b)| a.abs_diff(*b) <= 2));
    assert!(peaks_range(&path, 0, 20, 8, 1, &mut always).unwrap().is_empty());
    assert!(peaks_range(&path, 0, 20, 0, 1, &mut || false).unwrap().is_empty());
    assert!(peaks(&path, 1, 20, &mut always).unwrap().iter().all(|v| *v < 3));
    for speed in [1.0, 0.5, 2.0] {
        let mut sound = PartSound::open(&path, 0.5, speed, &[1.0, 1.0]).unwrap();
        let mut out = Vec::new();
        for _ in 0..30 {
            sound.next(960, &mut out).unwrap();
        }
        assert_eq!(out.len(), 30 * 1920);
        let loud = out[20_000..].iter().fold(0f32, |a, b| a.max(b.abs()));
        assert!((0.4..0.65).contains(&loud), "speed {speed}: {loud}");
    }
    drop(p);
    std::fs::remove_file(path).unwrap();
}
#[test]
fn volume_edit_preserves_each_encoded_picture_and_marker() {
    let (path, _) = clip(Container::Mp4, false, SoundCodec::Aac);
    let out = path.with_extension("mix.mp4");
    let job = Render {
        effects: Default::default(),
        parts: vec![Part { hold: None, path: path.clone(), from: 0.0, to: 3.0, speed: 1.0 }],
        to: out.clone(),
        container: Container::Mp4,
        size: (640, 360),
        fps: (60, 1),
        shape: Shape::Bars,
        codec: replay_core::config::CodecWish::Auto,
        quality: Quality::High,
        most_bytes: 0,
        gains: vec![0.4, 0.0],
        kbps: 160,
        fade: 0.25,
        vendor: 0,
    };
    let video = |file: &std::path::Path| {
        let mut r = Reader::open(file).unwrap();
        let v = r.video.unwrap();
        let mut d = VideoDecoder::open(&r, None, 2).unwrap();
        let mut rows = Vec::new();
        while let Some(p) = r.read().unwrap() {
            if p.stream != v {
                continue;
            }
            d.send(&p).unwrap();
            while let Some((f, _)) = d.receive().unwrap() {
                let data = f.get();
                let bytes = unsafe { std::slice::from_raw_parts(data.data[0], data.width as usize) };
                rows.push(bytes.to_vec());
            }
        }
        rows
    };
    render(&job, &mut |_| true).unwrap();
    let info = Reader::open(&out).unwrap().info().clone();
    assert_eq!(info.sound.len(), 1);
    assert_eq!(info.chapters.last().unwrap().1, "Ace");
    let before = video(&path);
    assert!(before.len() > 170);
    assert_eq!(before, video(&out));
    let mut source = SoundSource::open(&out, &[]).unwrap();
    source.seek(1.0).unwrap();
    let mut samples = vec![];
    source.next(4800, &mut samples).unwrap();
    let max = samples.into_iter().map(f32::abs).fold(0., f32::max);
    assert!((0.15..0.27).contains(&max), "peak {max}");
    drop(source);
    let original_bytes = std::fs::read(&out).unwrap();
    assert!(render(&job, &mut |_| true).is_err());
    assert_eq!(std::fs::read(&out).unwrap(), original_bytes);
    std::fs::remove_file(&out).unwrap();
    assert!(render(&job, &mut |_| false).is_err());
    assert!(!out.exists());
    let same = Render { to: path.clone(), ..job };
    assert!(render(&same, &mut |_| true).is_err());
    assert!(path.is_file());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn selecting_an_audio_track_also_filters_probe_packets() {
    let (path, _) = clip(Container::Mp4, false, SoundCodec::Aac);
    let mut mismatches = Vec::new();
    for track in 0..2 {
        let mut r = Reader::open(&path).unwrap();
        let stream = r.sound[track];
        r.select(&[stream]);
        let mut count = 0;
        while let Some(p) = r.read().unwrap() {
            if p.stream != stream {
                mismatches.push((track, stream, p.stream));
            }
            count += 1;
        }
        assert!(count > 100);
    }
    std::fs::remove_file(path).unwrap();
    assert!(mismatches.is_empty(), "{} unexpected audio packets, first = {:?}", mismatches.len(), mismatches.first());
}

#[test]
fn exported_stems_follow_mutes_and_speed_without_sound_past_a_trim() {
    use replay_av::effects::AudioMode;
    let (path, _) = patterned_clip(Container::Mp4, false, SoundCodec::Aac, true);
    let out = path.with_extension("privacy.mp4");
    let mut job = Render {
        effects: Default::default(),
        parts: vec![Part { hold: None, path: path.clone(), from: 0., to: 1.47, speed: 1. }],
        to: out.clone(),
        container: Container::Mp4,
        size: (640, 360),
        fps: (60, 1),
        shape: Shape::Bars,
        codec: replay_core::config::CodecWish::Auto,
        quality: Quality::High,
        most_bytes: 0,
        gains: vec![],
        kbps: 128,
        fade: 0.,
        vendor: 0,
    };
    let peak = |track: usize| {
        let mut source = SoundSource::open(&out, &if track == 0 { vec![1., 0.] } else { vec![0., 1.] }).unwrap();
        source.seek(0.).unwrap();
        let mut data = Vec::new();
        for _ in 0..36 {
            source.next(4096, &mut data).unwrap();
        }
        data.into_iter().map(f32::abs).fold(0., f32::max)
    };
    job.effects.audio = AudioMode::Separate;
    job.effects.stems.insert(path.clone(), vec![0., 0.4]);
    for speed in [1., 0.5, 2., 4.] {
        job.parts[0].speed = speed;
        render(&job, &mut |_| true).unwrap();
        let info = Reader::open(&out).unwrap().info().clone();
        assert_eq!(info.sound.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["Mix", "Mic"]);
        assert!((info.seconds - 1.47 / speed).abs() < 0.07);
        let quiet = peak(0);
        let independent = peak(1);
        assert!(quiet < 0.001, "{speed}x leaked the loud marker after trim: {quiet}");
        assert!((0.13..0.3).contains(&independent), "stem peak {independent}");
        let mut preview = PartSound::section(&path, 0., 1.47, speed, &[]).unwrap();
        let mut audible = vec![];
        for _ in 0..36 {
            preview.next(4096, &mut audible).unwrap();
        }
        assert!(audible.iter().all(|s| s.abs() < 0.001));
        std::fs::remove_file(&out).unwrap();
    }
    job.parts[0].speed = 1.;
    job.effects.stems.insert(path.clone(), vec![0., 0.]);
    render(&job, &mut |_| true).unwrap();
    assert_eq!(Reader::open(&out).unwrap().info().sound.len(), 1);
    std::fs::remove_file(&out).unwrap();
    job.effects.audio = AudioMode::Silent;
    for size in [(640, 360), (320, 180)] {
        job.size = size;
        render(&job, &mut |_| true).unwrap();
        let info = Reader::open(&out).unwrap().info().clone();
        assert!(info.sound.is_empty());
        assert_eq!((info.width, info.height), size);
        std::fs::remove_file(&out).unwrap();
    }
    for subset in [vec![0usize], vec![]] {
        cut_tracks(&job.parts, &out, Container::Mp4, Some(&subset), &mut |_| true).unwrap();
        assert_eq!(Reader::open(&out).unwrap().info().sound.len(), subset.len());
        std::fs::remove_file(&out).unwrap();
    }
    // Composing a new picture does not require a new generation of AAC.
    let encoded = |p: &std::path::Path, track: usize| {
        let mut r = Reader::open(p).unwrap();
        let stream = r.sound[track];
        r.select(&[stream]);
        let mut packets = Vec::new();
        while let Some(p) = r.read().unwrap() {
            packets.push(((p.time * 48000.).round() as i64, p.bytes().to_vec()));
        }
        packets
    };
    job.parts[0].to = Reader::open(&path).unwrap().info().seconds;
    job.effects.audio = AudioMode::Separate;
    job.effects.stems.insert(path.clone(), vec![0., 1.]);
    render(&job, &mut |_| true).unwrap();
    for track in 0..2 {
        let before = encoded(&path, track);
        let after = encoded(&out, track);
        assert!(before.len() > 130);
        assert_eq!(before.len(), after.len());
        assert!(before == after, "AAC or its time changed for track {track}");
    }
    std::fs::remove_file(&out).unwrap();
    job.effects.stems.insert(path.clone(), vec![0., 0.]);
    render(&job, &mut |_| true).unwrap();
    assert_eq!(Reader::open(&out).unwrap().info().sound.len(), 1);
    std::fs::remove_file(&out).unwrap();
    std::fs::remove_file(path).unwrap();
}

mod common;
#[test]
fn narration_ducks_the_original_but_never_retimes_or_reencodes_copied_pictures() {
    use replay_av::{
        dub::{Cue, Role},
        effects::AudioMode,
    };
    let (path, _) = clip(Container::Mp4, false, SoundCodec::Aac);
    let wave = path.with_extension("speech.wav");
    common::wave(&wave, 940.);
    let duration = dub::inspect(&wave).unwrap();
    assert_eq!(duration, 3.);
    // Starting at source second 0.2 puts the tone in [0.7, 1.65].
    let mut voice = Cue::new(wave.clone(), Role::Voice, 0.5, duration);
    voice.from = 0.2;
    voice.to = 2.;
    let mut bed = Cue::new(wave.clone(), Role::Background, 0., duration);
    bed.volume = 0.25;
    let mut job = Render {
        effects: effects::Effects { cues: vec![voice, bed], audio: AudioMode::Separate, ..Default::default() },
        parts: vec![Part { hold: None, path: path.clone(), from: 0., to: 3., speed: 1. }],
        to: path.with_extension("voice.mp4"),
        container: Container::Mp4,
        size: (640, 360),
        fps: (60, 1),
        shape: Shape::Bars,
        codec: replay_core::config::CodecWish::Auto,
        quality: Quality::High,
        most_bytes: 0,
        gains: vec![],
        kbps: 192,
        fade: 0.,
        vendor: 0,
    };
    let pictures = |path: &std::path::Path| {
        let mut reader = Reader::open(path).unwrap();
        let stream = reader.video.unwrap();
        let mut packets = Vec::new();
        while let Some(p) = reader.read().unwrap() {
            if p.stream == stream {
                packets.push(p.bytes().to_vec());
            }
        }
        packets
    };
    let data = |path: &std::path::Path, stream: usize| {
        let mut gain = vec![0.; 4];
        gain[stream] = 1.;
        let mut source = SoundSource::open(path, &gain).unwrap();
        let mut raw = Vec::new();
        for _ in 0..36 {
            source.next(4096, &mut raw).unwrap();
        }
        raw
    };
    let peak = |raw: &[f32], t: f64, channel: usize| raw.chunks_exact(2).skip((t * 48000.) as usize).take(3600).map(|p| p[channel].abs()).fold(0., f32::max);
    render(&job, &mut |_| true).unwrap();
    let before = pictures(&path);
    assert_eq!(before.len(), 180);
    let after = pictures(&job.to);
    assert!(before == after, "the soundtrack edit changed video packets");
    let info = Reader::open(&job.to).unwrap().info().clone();
    assert_eq!(info.sound.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["Mix", "Mic", "Voice-over", "Background"]);
    let mix = data(&job.to, 0);
    let voice = data(&job.to, 2);
    let bed = data(&job.to, 3);
    let (dry, soft, recovered) = (peak(&mix, 0.42, 1), peak(&mix, 1., 1), peak(&mix, 2.65, 1));
    println!("dry {dry}, during speech {soft}, restored {recovered}");
    assert!(dry > 0.45 && recovered > 0.45 && (0.13..0.23).contains(&soft));
    assert!(peak(&voice, 0.52, 0) < 0.002 && peak(&voice, 0.98, 0) > 0.30 && peak(&voice, 1.76, 0) < 0.002);
    assert!((0.07..0.11).contains(&peak(&bed, 0.53, 0)));
    std::fs::remove_file(&job.to).unwrap();
    job.parts =
        vec![Part { hold: None, path: path.clone(), from: 0., to: 2., speed: 2. }, Part { hold: None, path: path.clone(), from: 2., to: 3., speed: 0.5 }];
    render(&job, &mut |_| true).unwrap();
    let over_cut = data(&job.to, 2);
    // AAC is allowed different packet padding but the voice does not
    // fade out on the cut and keeps its exact start and end.
    for offset in [0.52, 0.8, 0.99, 1.02, 1.4, 1.82] {
        assert!((peak(&over_cut, offset, 0) - peak(&voice, offset, 0)).abs() < 0.02);
    }
    assert!(over_cut.chunks_exact(2).skip(48000 - 96).take(192).map(|p| p[0].abs()).fold(0., f32::max) > 0.30);
    std::fs::remove_file(&job.to).unwrap();
    job.effects.audio = AudioMode::Silent;
    render(&job, &mut |_| true).unwrap();
    assert!(Reader::open(&job.to).unwrap().info().sound.is_empty());
    for p in [job.to, wave, path] {
        std::fs::remove_file(p).unwrap();
    }
}

#[test]
fn a_freeze_holds_one_source_frame_and_mutes_only_the_original_audio() {
    let (path, _) = clip(Container::Mp4, false, SoundCodec::Aac);
    let to = path.with_extension("hold.mp4");
    let main = Part { path: path.clone(), from: 0., to: 0.75, speed: 1., hold: None };
    let held = Part { hold: Some(0.75), from: 30., to: 32., ..main.clone() };
    let parts = vec![main.clone(), held.clone(), Part { from: 0.75, to: 3., ..main }];
    let job = Render {
        parts,
        to: to.clone(),
        container: Container::Mp4,
        size: (640, 360),
        fps: (60, 1),
        shape: Shape::Bars,
        codec: replay_core::config::CodecWish::Auto,
        quality: Quality::High,
        most_bytes: 0,
        gains: vec![],
        kbps: 128,
        fade: 0.,
        vendor: 0,
        effects: Default::default(),
    };
    assert!(!can_copy(&job.parts, Container::Mp4).unwrap());
    assert!(cut(&job.parts, &to, Container::Mp4, &mut |_| true).is_err() && !to.exists());
    let mut preview = PartSound::part(&held, 30.25, &[]).unwrap();
    preview.set_gains(&[1., 1.]);
    let mut v = Vec::new();
    preview.next(777, &mut v).unwrap();
    assert_eq!(v, vec![0.; 1554]);
    render(&job, &mut |_| true).unwrap();
    let info = Reader::open(&to).unwrap().info().clone();
    assert_eq!(times(&to).len(), 300);
    assert!((info.seconds - 5.).abs() < 0.045);
    assert_eq!(info.chapters.iter().filter(|(_, text)| text == "Ace").count(), 1);
    assert!(info.chapters.iter().any(|(t, text)| text == "Ace" && (*t - 3.).abs() < 0.01));
    let mut audio = SoundSource::open(&to, &[]).unwrap();
    let mut data = Vec::new();
    for _ in 0..60 {
        audio.next(4000, &mut data).unwrap();
    }
    let peak = |begin: usize, end: usize| data[begin * 96..end * 96].iter().map(|v| v.abs()).fold(0f32, f32::max);
    println!("hold peaks {:.3} {:.5} {:.3}", peak(100, 680), peak(810, 2690), peak(2860, 4900));
    assert!(peak(100, 680) > 0.4 && peak(810, 2690) < 0.002 && peak(2860, 4900) > 0.4);
    drop(audio);
    let mut decoder = PictureSource::open(&to, 0.).unwrap();
    let mut original = PictureSource::open(&path, 0.).unwrap();
    let read = |d: &mut PictureSource, t: f64| {
        let f = d.at(t + 0.00025).unwrap().unwrap().get();
        unsafe { std::slice::from_raw_parts(f.data[0].add(f.linesize[0] as usize * 64), 640).to_vec() }
    };
    for t in [0.1, 0.76, 1.033, 1.081, 1.4, 2.734, 2.82, 3.48, 4.8] {
        let source = if t < 0.75 {
            t
        } else if t < 2.75 {
            0.75
        } else {
            t - 2.
        };
        let a = read(&mut decoder, t);
        let b = read(&mut original, source);
        let error = a.iter().zip(b).map(|(a, b)| a.abs_diff(b) as u32).sum::<u32>() / 640;
        assert!(error < 7, "t={t} with source {source} mismatch {error}");
    }
    drop(original);
    drop(decoder);
    let image = still(&held, 31.2, 1.95, 5., job.size, job.shape, &job.effects).unwrap();
    let reference = still(&job.parts[2], 0.75, 2.75, 5., job.size, job.shape, &job.effects).unwrap();
    assert!(image == reference);
    let gif = to.with_extension("gif");
    gif_edited(&job.parts, &gif, (320, 180), 15, Shape::Bars, &job.effects, &mut |_| true).unwrap();
    let movie = inset::Video::open(gif.clone()).unwrap();
    assert!((movie.duration - 5.).abs() < 0.035);
    let mut frames = inset::Frames::default();
    let mut last = Vec::new();
    for time in [0.95, 1.44, 2.21] {
        let request = inset::Request { video: movie.clone(), time, layer: 0, stamp: 0, bounds: (320, 180) };
        let image = frames.decode(&[request], &mut || true).unwrap().unwrap();
        let first = &image[0].pixels[0..640];
        if !last.is_empty() {
            assert_eq!(&last[..], first);
        }
        last = first.to_vec();
    }
    drop(frames);
    for f in [to, path, gif] {
        std::fs::remove_file(f).unwrap();
    }
}
