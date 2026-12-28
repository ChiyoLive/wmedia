//! One stream, independent live and recording consumers, no filesystem IO.
use std::{
    io::Write,
    process::{Command, Stdio},
    sync::Arc,
};
use wmedia_aac::{Aac, AudioSpecificConfig};
use wmedia_core::{
    Audio, Bytes, ColorTags, Encoder, FramePool, Output, Packet, PacketFlags, PacketTiming,
    StreamDesc, TimeBase, Timestamp, Video,
};
use wmedia_format::{AudioTrack, AudioWrite, Container, MuxError, Recording, TrackError, TrackId};
use wmedia_h264_enc::{H264Config, H264Encoder, RateControl};

const KINDS: [Container; 3] = [Container::FragmentedMp4, Container::Mp4, Container::Flv];

fn audio() -> Arc<StreamDesc<Audio>> {
    let media = Audio {
        sample_rate: 48000.try_into().unwrap(),
        channels: 2.try_into().unwrap(),
    };
    let config = AudioSpecificConfig::lc(media).unwrap();
    StreamDesc::for_codec::<Aac>(&config, TimeBase::from_sample_rate(media.sample_rate))
}

fn silence(desc: &Arc<StreamDesc<Audio>>, pts: i64) -> Packet<Audio> {
    // One silent raw stereo AAC-LC frame, 48 kHz, 1024 samples per channel.
    Packet {
        stream: desc.clone(),
        data: Bytes::from_static(&[0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c]),
        timing: PacketTiming {
            pts: Some(pts),
            dts: Some(pts),
            duration: Some(1024),
        },
        flags: PacketFlags {
            random_access: true,
        },
    }
}

/// A recording with one sound track.
fn with_sound(kind: Container, stream: &Arc<StreamDesc<Audio>>) -> (Recording, TrackId) {
    let mut mux = Recording::new(kind);
    let track = mux.add_audio(AudioTrack::new(stream.clone())).unwrap();
    (mux, track)
}

fn timeline(kind: Container, rate: RateControl) -> Vec<u8> {
    let size = Video {
        width: 66.try_into().unwrap(),
        height: 34.try_into().unwrap(),
    };
    let interval = TimeBase::new(1, 30).unwrap();
    let mut enc = H264Encoder::new(
        H264Config {
            keyframe_interval: Some(60),
            ..H264Config::basic(rate)
        },
        size,
        interval,
        TimeBase::new(1, 90000).unwrap(),
    )
    .unwrap();
    let mut pool = FramePool::new(size, 1).unwrap();
    let mut live = Recording::new(Container::Flv);
    let audio = audio();
    let mut recording = None;
    let mut bytes = Vec::new();
    let mut a = 0;
    for i in 0..10 {
        if i == 3 {
            enc.request_idr();
        }
        let mut handle = pool.try_acquire().unwrap();
        for p in 0..3 {
            let (pixels, _) = handle.plane_mut(p).unwrap();
            for (j, x) in pixels.iter_mut().enumerate() {
                *x = (j + 7 * i + 31 * p) as u8;
            }
        }
        let mut frame = handle.freeze();
        frame.pts = Some(Timestamp {
            ticks: 23110 + i as i64,
            time_base: interval,
        });
        enc.send(frame).unwrap();
        let Output::Ready(packet) = enc.receive().unwrap() else {
            panic!()
        };
        assert_eq!(packet.flags.random_access, i == 0 || i == 3);
        if i == 2 {
            let mut canceled = Recording::new(kind);
            assert!(canceled.video(&packet).unwrap().is_empty());
            assert_eq!(canceled.finish().unwrap_err(), MuxError::NotStarted);
            recording = Some(with_sound(kind, &audio));
        }
        if let Some((r, track)) = &mut recording {
            let chunk = r.video(&packet).unwrap();
            assert_eq!(chunk.is_empty(), i == 2);
            bytes.extend_from_slice(&chunk);
            let origin = 23113 * 1600;
            if i <= 3 {
                let early = r.audio(*track, &silence(&audio, origin - 1024)).unwrap();
                assert!(early.into_bytes().is_empty());
            }
            if i == 3 {
                assert_eq!(r.video(&packet), Err(MuxError::Timestamp));
                let mut changed = packet.clone();
                Arc::make_mut(&mut changed.stream).media.width = 128.try_into().unwrap();
                assert_eq!(r.video(&changed), Err(MuxError::ConfigurationChanged));
            }
            if i >= 3 {
                while 480 + a * 1024 < (i as i64 - 2) * 1600 {
                    bytes.extend_from_slice(
                        &r.audio(*track, &silence(&audio, origin + 480 + a * 1024))
                            .unwrap()
                            .into_bytes(),
                    );
                    a += 1;
                }
            }
        }
        if i == 6 {
            bytes.extend_from_slice(&recording.take().unwrap().0.finish().unwrap().data);
        }
        // The source epoch and live consumer must survive the stop.
        assert_eq!(packet.timing.pts, Some((23110 + i as i64) * 3000));
        assert!(!live.video(&packet).unwrap().is_empty());
    }
    assert_eq!(a, 6);
    bytes
}

fn atoms(mut data: &[u8]) -> Vec<(&[u8], &[u8])> {
    let mut out = vec![];
    while data.len() >= 8 {
        let n = u32::from_be_bytes(data[..4].try_into().unwrap()) as usize;
        assert!(n >= 8);
        if n > data.len() {
            break;
        }
        out.push((&data[4..8], &data[..n]));
        data = &data[n..];
    }
    out
}

#[test]
fn late_join_and_stop() {
    for kind in KINDS {
        let data = timeline(kind, RateControl::Crf(24));
        match kind {
            Container::Flv => assert!(data.starts_with(b"FLV\x01\x05")),
            Container::Mp4 => {
                let boxes = atoms(&data);
                assert_eq!(boxes.last().unwrap().0, b"moov");
                assert_eq!(boxes.len(), 13);
            }
            Container::FragmentedMp4 => {
                let boxes = atoms(&data);
                assert_eq!(boxes[1].0, b"moov");
                assert_eq!(boxes.len(), 23);
                assert_eq!(boxes[22].0, b"mfra");
                for pair in boxes[2..22].as_chunks::<2>().0 {
                    assert_eq!(pair[0].0, b"moof");
                    assert_eq!(pair[1].0, b"mdat");
                }
                assert_eq!(atoms(&data[..data.len() - 1]).len(), 22);
            }
            _ => unreachable!(),
        }
    }
}

fn run(name: &str, args: &[&str], bytes: &[u8]) -> String {
    let mut child = Command::new(name)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success() && out.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn verify(data: &[u8], audio: usize) {
    run(
        "ffmpeg",
        &[
            "-v",
            "error",
            "-xerror",
            "-err_detect",
            "explode",
            "-i",
            "pipe:0",
            "-map",
            "0:v",
            "-map",
            "0:a",
            "-f",
            "null",
            "-",
        ],
        data,
    );
    let packets = run(
        "ffprobe",
        &[
            "-v",
            "error",
            "-show_entries",
            "packet=stream_index,pts_time,flags",
            "-of",
            "csv=p=0",
            "pipe:0",
        ],
        data,
    );
    for (id, n, start, step) in [("0", 4, 0., 1. / 30.), ("1", audio, 0.01, 1024. / 48000.)] {
        let rows: Vec<_> = packets.lines().filter(|s| s.starts_with(id)).collect();
        assert_eq!(rows.len(), n, "{packets}");
        assert!(rows[0].contains('K'));
        for (i, row) in rows.iter().enumerate() {
            let pts = row.split(',').nth(1).unwrap().parse::<f64>().unwrap();
            assert!((pts - start - i as f64 * step).abs() < 0.00051, "{packets}");
        }
    }
}

#[test]
#[ignore = "requires ffprobe and ffmpeg"]
fn independent_playback() {
    for kind in KINDS {
        let data = timeline(kind, RateControl::Crf(24));
        verify(&data, 6);
        if kind == Container::FragmentedMp4 {
            // Simulate a torn last mdat. Discard the matching incomplete fragment.
            let index = atoms(&data).last().unwrap().1.len();
            let torn = atoms(&data[..data.len() - index - 1]);
            let valid = torn[..torn.len() - 1]
                .iter()
                .map(|(_, b)| b.len())
                .sum::<usize>();
            verify(&data[..valid], 5);
        }
    }
}

#[test]
#[ignore = "requires ffprobe and ffmpeg"]
fn playback_with_vbv_and_filler() {
    let data = timeline(
        Container::FragmentedMp4,
        RateControl::Cbr {
            bitrate: 1_200_000,
            vbv_size: 1_200_000,
        },
    );
    assert!(
        data.windows(8)
            .any(|b| b == [0x0c, 255, 255, 255, 255, 255, 255, 255])
    );
    verify(&data, 6);
}

#[test]
fn decode_epoch_and_rejection_preserve_pending_samples() {
    let size = Video {
        width: 16.try_into().unwrap(),
        height: 16.try_into().unwrap(),
    };
    let base = TimeBase::new(1, 30).unwrap();
    let mut enc = H264Encoder::new(
        H264Config {
            keyframe_interval: Some(60),
            ..H264Config::basic(RateControl::Cqp(28))
        },
        size,
        base,
        base,
    )
    .unwrap();
    let mut pool = FramePool::new(size, 1).unwrap();
    enc.send(pool.try_acquire().unwrap().freeze()).unwrap();
    let Output::Ready(mut pkt) = enc.receive().unwrap() else {
        panic!()
    };
    let audio = audio();
    for kind in KINDS {
        let (mut mux, id) = with_sound(kind, &audio);
        pkt.timing.dts = Some(-1);
        pkt.timing.pts = Some(-2);
        assert_eq!(mux.video(&pkt), Err(MuxError::Timestamp));
        pkt.timing.pts = Some(i64::MAX);
        assert_eq!(mux.video(&pkt), Err(MuxError::Timestamp));
        pkt.timing.pts = Some(0);
        assert!(!mux.video(&pkt).unwrap().is_empty());
        let early = mux.audio(id, &silence(&audio, -1024)).unwrap();
        assert_eq!(early, AudioWrite::Trimmed);
        let first = mux.audio(id, &silence(&audio, 0)).unwrap();
        assert!(matches!(first, AudioWrite::Written(_)));
        pkt.timing.pts = Some(2);
        assert_eq!(mux.video(&pkt), Err(MuxError::Timestamp));
        pkt.timing.dts = Some(0);
        assert!(!mux.video(&pkt).unwrap().is_empty());
        pkt.timing.dts = Some(1);
        pkt.timing.pts = Some(1);
        assert!(!mux.video(&pkt).unwrap().is_empty());
        let end = mux.finish().unwrap().data;
        if kind == Container::Mp4 {
            assert!(end.windows(4).any(|w| w == b"ctts"));
        }
    }
}

/// Two pictures one second apart and audio units at the given sample positions.
fn tagged_with_audio(kind: Container, color: Option<ColorTags>, times: &[i64]) -> Vec<u8> {
    let size = Video {
        width: 32.try_into().unwrap(),
        height: 32.try_into().unwrap(),
    };
    let second = TimeBase::new(1, 1).unwrap();
    let mut enc = H264Encoder::new(
        H264Config {
            color,
            keyframe_interval: Some(60),
            ..H264Config::basic(RateControl::Cqp(28))
        },
        size,
        second,
        second,
    )
    .unwrap();
    let mut pool = FramePool::new(size, 1).unwrap();
    let track = audio();
    let (mut mux, id) = with_sound(kind, &track);
    let mut data = vec![];
    for i in 0..2 {
        let mut frame = pool.try_acquire().unwrap().freeze();
        frame.pts = Some(Timestamp {
            ticks: i,
            time_base: second,
        });
        enc.send(frame).unwrap();
        let Output::Ready(packet) = enc.receive().unwrap() else {
            panic!()
        };
        data.extend_from_slice(&mux.video(&packet).unwrap());
        for &t in times.iter().filter(|&&t| t / 48000 == i) {
            data.extend_from_slice(&mux.audio(id, &silence(&track, t)).unwrap().into_bytes());
        }
    }
    let last = *times.last().unwrap();
    let reason = match kind {
        Container::Mp4 => TrackError::Discontinuity {
            expected: last + 1024,
            actual: last,
        },
        _ => TrackError::Timestamp,
    };
    assert_eq!(
        mux.audio(id, &silence(&track, last)),
        Err(MuxError::Track { track: id, reason })
    );
    data.extend_from_slice(&mux.finish().unwrap().data);
    data
}

// A split encoder leaves gaps, and a microsecond clock rounds by one sample.
// Flat MP4 only takes the latter.
const GAPS: [i64; 6] = [0, 1024, 2047, 3072, 5000, 60000];

fn times(kind: Container) -> &'static [i64] {
    match kind {
        Container::Mp4 => &GAPS[..4],
        _ => &GAPS,
    }
}

#[test]
fn color_tags_reach_both_mp4_layouts() {
    let full = ColorTags {
        full_range: true,
        ..ColorTags::BT709
    };
    for kind in [Container::Mp4, Container::FragmentedMp4] {
        for (color, range) in [(ColorTags::BT709, 0), (full, 0x80)] {
            let data = tagged_with_audio(kind, Some(color), times(kind));
            let colr = [b"\0\0\0\x13colrnclx\0\x01\0\x01\0\x01" as &[u8], &[range]].concat();
            assert_eq!(data.windows(colr.len()).filter(|w| *w == colr).count(), 1);
        }
        let plain = tagged_with_audio(kind, None, times(kind));
        assert!(!plain.windows(4).any(|w| w == b"colr"));
    }
}

#[test]
#[ignore = "requires ffprobe and ffmpeg"]
fn audio_gaps_keep_their_place() {
    for kind in KINDS {
        let data = tagged_with_audio(kind, Some(ColorTags::BT709), times(kind));
        run(
            "ffmpeg",
            &["-v", "error", "-xerror", "-i", "pipe:0", "-f", "null", "-"],
            &data,
        );
        let probe = |entries, select| {
            let args = [
                "-v",
                "error",
                "-select_streams",
                select,
                "-show_entries",
                entries,
                "-of",
                "csv=p=0",
                "pipe:0",
            ];
            run("ffprobe", &args, &data)
        };
        let found = probe("packet=pts_time", "a");
        let found: Vec<f64> = found
            .lines()
            .map(|l| l.trim_end_matches(',').parse().unwrap())
            .collect();
        assert_eq!(found.len(), times(kind).len());
        for (t, &want) in found.iter().zip(times(kind)) {
            assert!((t - want as f64 / 48000.).abs() < 0.00051, "{kind:?}");
        }
        let color = probe("stream=color_range,color_space,color_transfer", "v");
        assert_eq!(color.trim(), "tv,bt709,bt709", "{kind:?}");
    }
}

#[test]
#[ignore = "requires ffprobe and ffmpeg"]
fn verify_real_b_frames_and_audio_start() {
    use wmedia_core::Session;
    use wmedia_h264_enc::{EncodingMode, Profile};
    let size = Video {
        width: 32.try_into().unwrap(),
        height: 32.try_into().unwrap(),
    };
    let base = TimeBase::new(1, 30).unwrap();
    let config = H264Config {
        mode: EncodingMode::Live,
        profile: Profile::High,
        keyframe_interval: Some(5),
        slices: 2,
        b_frames: 1,
        ..H264Config::basic(RateControl::Cqp(24))
    };
    let mut enc = H264Encoder::new(config, size, base, base).unwrap();
    let mut pool = FramePool::new(size, 5).unwrap();
    for i in 0..5 {
        let mut h = pool.try_acquire().unwrap();
        for (j, s) in h.plane_mut(0).unwrap().0.iter_mut().enumerate() {
            *s = (j % 128 + i * 12) as u8;
        }
        let mut input = h.freeze();
        input.pts = Some(Timestamp {
            ticks: i as i64,
            time_base: base,
        });
        enc.send(input).unwrap();
    }
    enc.finish().unwrap();
    let mut packets = vec![];
    while let Output::Ready(p) = enc.receive().unwrap() {
        packets.push(p);
    }
    assert_eq!(packets.len(), 5);
    for kind in KINDS {
        let track = audio();
        let (mut mux, id) = with_sound(kind, &track);
        let mut data = vec![];
        for (i, p) in packets.iter().enumerate() {
            data.extend_from_slice(&mux.video(p).unwrap());
            if i == 0 {
                data.extend_from_slice(&mux.audio(id, &silence(&track, 0)).unwrap().into_bytes());
            }
        }
        data.extend_from_slice(&mux.finish().unwrap().data);
        run(
            "ffmpeg",
            &["-v", "error", "-xerror", "-i", "pipe:0", "-f", "null", "-"],
            &data,
        );
        let probe = run(
            "ffprobe",
            &[
                "-v",
                "error",
                "-show_entries",
                "packet=stream_index,pts_time,dts_time",
                "-of",
                "csv=p=0",
                "pipe:0",
            ],
            &data,
        );
        let video: Vec<_> = probe.lines().filter(|r| r.starts_with("0,")).collect();
        assert_eq!(video.len(), 5, "{probe}");
        for (i, display) in [1, 3, 2, 5, 4].into_iter().enumerate() {
            let mut times = video[i]
                .split(',')
                .skip(1)
                .map(|s| s.parse::<f64>().unwrap());
            assert!(
                (times.next().unwrap() - f64::from(display) / 30.).abs() < 0.00051,
                "{kind:?} {probe}"
            );
            assert!(
                (times.next().unwrap() - i as f64 / 30.).abs() < 0.00051,
                "{kind:?} {probe}"
            );
        }
        let start = probe
            .lines()
            .find(|r| r.starts_with("1,"))
            .unwrap()
            .split(',')
            .nth(1)
            .unwrap()
            .parse::<f64>()
            .unwrap();
        assert!((start - 1. / 30.).abs() < 0.00051, "{kind:?} {probe}");
    }
}
