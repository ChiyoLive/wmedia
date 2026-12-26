//! Session contract, hostile input and independent decoding of AAC-LC.
use std::{
    io::Write,
    process::{Command, Stdio},
    thread,
};
use wmedia_aac::AudioSpecificConfig;
use wmedia_audio::aac::{AacEncoder, Error, PRIMING};
use wmedia_core::{
    Audio, Encoder, FramePool, Output, Packet, PcmBlock, Session, SubmitError, TimeBase, Timestamp,
    Video,
};
use wmedia_format::{AudioTrack, Container, Recording};
use wmedia_h264_enc::{H264Config, H264Encoder, RateControl};

fn media(rate: u32, channels: u32) -> Audio {
    Audio {
        sample_rate: rate.try_into().unwrap(),
        channels: channels.try_into().unwrap(),
    }
}

fn noise(n: usize, scale: f32) -> Vec<f32> {
    let mut s = 0x2545f491u32;
    (0..n)
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            s as i32 as f32 / 2f32.powi(31) * scale
        })
        .collect()
}

// A chord with a drum hit every quarter second, different in each channel.
fn music(rate: u32, channels: usize, frames: usize) -> Vec<f32> {
    let hiss = noise(frames, 0.4);
    (0..frames * channels)
        .map(|i| {
            let (n, c) = (i / channels, i % channels);
            let t = n as f32 / rate as f32;
            let tone = |f: f32| (t * f * std::f32::consts::TAU).sin();
            let chord = tone(220.) + tone(277.2) * 0.7 + tone(1320. + 110. * c as f32) * 0.3;
            let hit = (-((n % (rate as usize / 4)) as f32) / 400.).exp();
            0.15 * chord + hit * hiss[n] * if c == 0 { 1. } else { 0.4 }
        })
        .collect()
}

fn drain(e: &mut AacEncoder, out: &mut Vec<Packet<Audio>>) -> bool {
    loop {
        match e.receive().unwrap() {
            Output::Ready(p) => out.push(p),
            Output::NeedInput => return false,
            Output::End => return true,
            Output::Pending => panic!("synchronous session"),
        }
    }
}

fn encode(e: &mut AacEncoder, pcm: &[f32], block: usize) -> Vec<Packet<Audio>> {
    let media = e.stream().media;
    let mut out = Vec::new();
    for b in pcm.chunks(block * media.channels.get() as usize) {
        assert!(!drain(e, &mut out));
        e.send(PcmBlock::from_interleaved(media, b).unwrap())
            .unwrap();
    }
    e.finish().unwrap();
    assert!(drain(e, &mut out));
    out
}

fn bytes(packets: &[Packet<Audio>]) -> Vec<&[u8]> {
    packets.iter().map(|p| &p.data[..]).collect()
}

// Every access unit must fit the decoder's input buffer.
fn check_buffer(packets: &[Packet<Audio>], bitrate: u32) {
    let media = packets[0].stream.media;
    let capacity = 6144. * f64::from(media.channels.get());
    let average = f64::from(bitrate) * 1024. / f64::from(media.sample_rate.get());
    let mut fill = capacity;
    for p in packets {
        fill -= p.data.len() as f64 * 8.;
        assert!(fill >= -1., "decoder buffer underflow");
        fill = (fill + average).min(capacity);
    }
}

#[test]
fn session_contract_and_positions() {
    let format = media(48_000, 2);
    let mut e = AacEncoder::new(format, 128_000).unwrap();
    let config = AudioSpecificConfig::read(&e.stream().codec.init_data).unwrap();
    assert_eq!(config, AudioSpecificConfig::lc(format).unwrap());
    let pcm = music(48_000, 2, 10_000);
    let whole = encode(&mut e, &pcm, 1024);
    // Priming, then ten units for 10000 samples.
    assert_eq!(whole.len(), 11);
    for (i, p) in whole.iter().enumerate() {
        assert_eq!(p.timing.pts, Some((i as i64 - 1) * i64::from(PRIMING)));
        assert_eq!(p.timing.duration, Some(1024));
        assert!(p.flags.random_access);
    }
    let block = PcmBlock::from_interleaved(format, &pcm).unwrap();
    assert!(matches!(
        e.send(block.clone()),
        Err(SubmitError::Finished(_))
    ));
    // The split into blocks does not matter, and reset forgets everything.
    for size in [1, 480, 1023, 5000, 20_000] {
        e.reset().unwrap();
        assert!(bytes(&encode(&mut e, &pcm, size)) == bytes(&whole));
    }
    e.reset().unwrap();
    e.send(block.clone()).unwrap();
    let Err(SubmitError::Full(block)) = e.send(block) else {
        panic!("expected backpressure")
    };
    let mono = PcmBlock::from_interleaved(media(48_000, 1), &[0.; 10]).unwrap();
    assert!(matches!(e.send(mono), Err(SubmitError::Unsupported(_))));
    e.reset().unwrap();
    e.send(block).unwrap();
    // Nothing in, nothing out.
    e.reset().unwrap();
    e.finish().unwrap();
    assert!(matches!(e.receive(), Ok(Output::End)));
}

#[test]
fn positions_follow_the_first_block_and_gaps_are_refused() {
    let format = media(48_000, 1);
    let mut e = AacEncoder::new(format, 64_000).unwrap();
    let samples = TimeBase::new(1, 48_000).unwrap();
    let millis = TimeBase::new(1, 1000).unwrap();
    let block = |ticks, time_base| {
        let mut b = PcmBlock::from_planar(format, &[&[0.1; 480]]).unwrap();
        b.pts = Some(Timestamp { ticks, time_base });
        b
    };
    e.send(block(1_000_000, samples)).unwrap();
    e.send(block(1_000_480, samples)).unwrap();
    for ticks in [1_000_959, 1_000_961, 0] {
        let Err(SubmitError::Failed(_, error)) = e.send(block(ticks, samples)) else {
            panic!("expected a gap")
        };
        assert_eq!(error, Error::Discontinuity);
    }
    // 1000960 samples are 20853.3 ms. A coarse clock may round that.
    e.send(block(20_853, millis)).unwrap();
    assert!(e.send(block(20_861, millis)).is_err());
    let mut plain = block(0, samples);
    plain.pts = None;
    e.send(plain).unwrap();
    e.finish().unwrap();
    let mut out = Vec::new();
    assert!(drain(&mut e, &mut out));
    assert_eq!(out[0].timing.pts, Some(1_000_000 - 1024));
    assert_eq!(out.len(), 3);
    e.reset().unwrap();
    for ticks in [i64::MAX, i64::MIN] {
        assert!(matches!(
            e.send(block(ticks, samples)),
            Err(SubmitError::Failed(_, Error::Timestamp))
        ));
    }
    e.send(block(-500, samples)).unwrap();
}

#[test]
fn unsupported_formats_are_refused() {
    let refused =
        |rate, channels, bitrate| match AacEncoder::new(media(rate, channels), bitrate).err() {
            Some(Error::Unsupported { setting } | Error::Invalid { setting, .. }) => setting,
            other => panic!("{other:?}"),
        };
    assert_eq!(refused(32_000, 2, 128_000), "this sample rate");
    assert_eq!(refused(96_000, 2, 128_000), "this sample rate");
    assert_eq!(refused(48_000, 3, 128_000), "more than two channels");
    assert_eq!(refused(48_000, 2, 47_999), "bitrate");
    assert_eq!(refused(48_000, 1, 256_001), "bitrate");
    assert_eq!(refused(48_000, 1, 0), "bitrate");
}

fn hostile(frames: usize) -> Vec<(&'static str, Vec<f32>)> {
    let square = |n: usize| if (n / 50).is_multiple_of(2) { 1. } else { -1. };
    vec![
        ("silence", vec![0.; frames]),
        ("noise", noise(frames, 1.)),
        ("square", (0..frames).map(square).collect()),
        ("constant", vec![1.; frames]),
        (
            "impulses",
            (0..frames)
                .map(|n| if n % 3001 == 0 { 1. } else { 0. })
                .collect(),
        ),
        (
            "beyond full scale",
            noise(frames, 1.).iter().map(|v| v * 1e9).collect(),
        ),
        (
            "not numbers",
            (0..frames)
                .map(|n| match n % 700 {
                    0 => f32::NAN,
                    1 => f32::INFINITY,
                    2 => f32::NEG_INFINITY,
                    3 => f32::MIN_POSITIVE / 2.,
                    _ => 0.3 * square(n),
                })
                .collect(),
        ),
        (
            "fade",
            (0..frames)
                .map(|n| (n as f32 * 0.05).sin() * (-(n as f32) / 800.).exp())
                .collect(),
        ),
    ]
}

#[test]
fn hostile_input_keeps_the_rate_and_the_buffer() {
    for (name, pcm) in hostile(48_000) {
        for (channels, bitrate) in [(1, 24_000), (1, 256_000), (2, 48_000), (2, 512_000)] {
            let mut e = AacEncoder::new(media(48_000, channels), bitrate).unwrap();
            let interleaved: Vec<f32> = pcm
                .iter()
                .flat_map(|&v| (0..channels).map(move |c| if c == 0 { v } else { -0.5 * v }))
                .collect();
            let out = encode(&mut e, &interleaved, 1000);
            check_buffer(&out, bitrate);
            let bits: usize = out.iter().map(|p| p.data.len() * 8).sum();
            // Half the buffer may be spent up front.
            let limit = bitrate as f64 * 48. * 1024. / 48_000. + 3072. * channels as f64;
            assert!(bits as f64 <= limit, "{name}: {bits} of {limit}");
            if name == "silence" {
                assert!(out.iter().all(|p| p.data.len() < 12));
            }
        }
    }
}

fn adts(packets: &[Packet<Audio>]) -> Vec<u8> {
    let media = packets[0].stream.media;
    let index = if media.sample_rate.get() == 48_000 {
        3
    } else {
        4
    };
    let n = media.channels.get() as u8;
    let mut out = Vec::new();
    for p in packets {
        let len = p.data.len() + 7;
        out.extend_from_slice(&[
            0xff,
            0xf1,
            0x40 | index << 2 | n >> 2,
            (n & 3) << 6 | (len >> 11) as u8,
            (len >> 3) as u8,
            (len as u8) << 5 | 0x1f,
            0xfc,
        ]);
        out.extend_from_slice(&p.data);
    }
    out
}

fn decode(format: &str, data: Vec<u8>, extra: &[&str]) -> Vec<f32> {
    let mut child = Command::new("ffmpeg")
        .args(["-v", "error", "-xerror", "-err_detect", "explode"])
        .args(["-f", format, "-i", "pipe:0", "-map", "0:a"])
        .args(extra)
        .args(["-c:a", "pcm_f32le", "-f", "f32le", "pipe:1"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let writer = thread::spawn(move || stdin.write_all(&data));
    let out = child.wait_with_output().unwrap();
    writer.join().unwrap().unwrap();
    let errors = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success() && errors.is_empty(), "{errors}");
    out.stdout
        .as_chunks()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect()
}

#[test]
#[ignore = "requires ffmpeg"]
fn ffmpeg_decodes_at_the_documented_delay() {
    for rate in [44_100, 48_000] {
        for (channels, bitrate, wanted) in [(1, 64_000, 12.), (2, 128_000, 12.), (2, 256_000, 20.)]
        {
            let n = channels as usize;
            let pcm = music(rate, n, 60_000);
            let mut e = AacEncoder::new(media(rate, channels), bitrate).unwrap();
            let out = decode("aac", adts(&encode(&mut e, &pcm, 1024)), &[]);
            assert_eq!(out.len(), 60 * 1024 * n);
            let out = &out[PRIMING as usize * n..];
            for c in 0..n {
                let pairs = || {
                    pcm.iter()
                        .zip(out)
                        .skip(c)
                        .step_by(n)
                        .map(|(a, b)| (f64::from(*a), f64::from(*b)))
                };
                let signal: f64 = pairs().map(|(a, _)| a * a).sum();
                let error: f64 = pairs().map(|(a, b)| (a - b).powi(2)).sum();
                let snr = 10. * (signal / error).log10();
                assert!(snr > wanted, "{rate} {channels} {bitrate}: {snr:.1} dB");
            }
        }
    }
}

#[test]
#[ignore = "requires ffmpeg"]
fn ffmpeg_decodes_hostile_input() {
    for (name, pcm) in hostile(30_000) {
        for bitrate in [24_000, 64_000, 256_000] {
            let mut e = AacEncoder::new(media(48_000, 1), bitrate).unwrap();
            let out = decode("aac", adts(&encode(&mut e, &pcm, 1024)), &[]);
            let peak = out.iter().fold(0f32, |m, v| m.max(v.abs()));
            // Input is limited to 8. Its band-limited version overshoots.
            assert!(peak < 32., "{name} at {bitrate}: peak {peak}");
        }
    }
}

// A click and an IDR picture at known times keep their distance in the file.
#[test]
#[ignore = "requires ffmpeg"]
fn sound_stays_in_sync_inside_a_recording() {
    let format = media(48_000, 2);
    let start = 100_000i64;
    let click = 24_321;
    let mut pcm = vec![0f32; 2 * 48_000];
    for i in 0..64 {
        pcm[2 * (click + i)] = 0.8 * (1. - i as f32 / 64.);
        pcm[2 * (click + i) + 1] = pcm[2 * (click + i)];
    }
    let mut e = AacEncoder::new(format, 128_000).unwrap();
    let mut first = PcmBlock::from_interleaved(format, &pcm).unwrap();
    first.pts = Some(Timestamp {
        ticks: start,
        time_base: e.stream().time_base,
    });
    e.send(first).unwrap();
    e.finish().unwrap();
    let mut sound = Vec::new();
    drain(&mut e, &mut sound);

    let size = Video {
        width: 64.try_into().unwrap(),
        height: 64.try_into().unwrap(),
    };
    let interval = TimeBase::new(1, 30).unwrap();
    let clock = TimeBase::new(1, 48_000).unwrap();
    let mut video = H264Encoder::new(
        H264Config {
            keyframe_interval: Some(30),
            ..H264Config::basic(RateControl::Cqp(30))
        },
        size,
        interval,
        clock,
    )
    .unwrap();
    let mut pool = FramePool::new(size, 2).unwrap();
    for (kind, name) in [
        (Container::FragmentedMp4, "mp4"),
        (Container::Mp4, "mp4"),
        (Container::Flv, "flv"),
    ] {
        video.reset().unwrap();
        let mut file = Vec::new();
        let mut r = Recording::new(kind);
        let mut track = AudioTrack::new(e.stream().clone());
        track.first_valid_sample = Some(start);
        let track = r.add_audio(track).unwrap();
        for i in 0..30 {
            let mut frame = pool.try_acquire().unwrap().freeze();
            frame.pts = Some(Timestamp {
                ticks: start + i * 1600,
                time_base: clock,
            });
            video.send(frame).unwrap();
            let Output::Ready(p) = video.receive().unwrap() else {
                panic!()
            };
            file.extend_from_slice(&r.video(&p).unwrap());
        }
        for p in &sound {
            file.extend_from_slice(&r.audio(track, p).unwrap().into_bytes());
        }
        file.extend_from_slice(&r.finish().unwrap().data);
        // Silence fills any distance between the file start and the sound.
        let out = decode(name, file, &["-af", "aresample=async=1:first_pts=0"]);
        let at = out.chunks(2).position(|v| v[0].abs() > 0.4).unwrap();
        // FLV rounds to milliseconds.
        let slack = if kind == Container::Flv { 49 } else { 8 };
        assert!(at.abs_diff(click) <= slack, "{kind:?}: {at} not {click}");
    }
}
