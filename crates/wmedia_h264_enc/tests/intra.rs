//! Independent decoder verification uses only the external FFmpeg executable.
use std::{
    io::Write,
    process::{Command, Stdio},
};
use wmedia_core::{Encoder, FramePool, Output, Session, SubmitError, TimeBase, Timestamp, Video};
use wmedia_h264::{
    bits::BitReader,
    nal::{split_annex_b, unescape},
};
use wmedia_h264_enc::{EncodingMode, H264Config, H264Encoder, Profile, RateControl, Tools};

mod common;
#[cfg(feature = "rayon")]
use common::rejected;
use common::{Change, basic};

fn size(width: u32, height: u32) -> Video {
    Video {
        width: width.try_into().unwrap(),
        height: height.try_into().unwrap(),
    }
}

#[test]
fn session_and_headers() {
    let base = TimeBase::new(1, 30).unwrap();
    let ticks = TimeBase::new(1, 90000).unwrap();
    assert!(
        H264Encoder::new(
            H264Config {
                keyframe_interval: Some(1),
                tools: Tools {
                    deblocking: false,
                    ..Default::default()
                },
                ..basic(RateControl::Cqp(25))
            },
            size(15, 16),
            base,
            ticks
        )
        .is_err()
    );
    assert!(
        H264Encoder::new(
            H264Config {
                keyframe_interval: Some(1),
                tools: Tools {
                    deblocking: false,
                    ..Default::default()
                },
                ..basic(RateControl::Cqp(52))
            },
            size(16, 16),
            base,
            ticks
        )
        .is_err()
    );
    let mut enc = H264Encoder::new(
        H264Config {
            keyframe_interval: Some(1),
            tools: Tools {
                deblocking: false,
                ..Default::default()
            },
            ..basic(RateControl::Cqp(25))
        },
        size(18, 10),
        base,
        ticks,
    )
    .unwrap();
    let mut pool = FramePool::new(size(18, 10), 1).unwrap();
    let mut frame = pool.try_acquire().unwrap().freeze();
    frame.pts = Some(Timestamp {
        ticks: 23110,
        time_base: base,
    });
    enc.send(frame.clone()).unwrap();
    let Err(SubmitError::Full(retry)) = enc.send(frame) else {
        panic!()
    };
    let Output::Ready(pkt) = enc.receive().unwrap() else {
        panic!()
    };
    assert_eq!(pkt.timing.pts, Some(23110 * 3000));
    assert_eq!(pkt.timing.pts, pkt.timing.dts);
    assert!(pkt.flags.random_access);
    let units = split_annex_b(&pkt.data).unwrap();
    assert_eq!(
        units.iter().map(|n| n[0] & 31).collect::<Vec<_>>(),
        [7, 8, 5]
    );
    let raw = unescape(&units[2][1..]).unwrap();
    let mut bits = BitReader::new(&raw);
    assert_eq!([bits.ue(), bits.ue(), bits.ue()], [Ok(0), Ok(2), Ok(0)]);
    enc.send(retry).unwrap();
    enc.finish().unwrap();
    assert!(matches!(enc.receive(), Ok(Output::Ready(_))));
    assert!(matches!(enc.receive(), Ok(Output::End)));
    enc.reset().unwrap();
    assert!(enc.reconstruction().is_none());
    assert!(matches!(enc.receive(), Ok(Output::NeedInput)));
}

fn verify(w: usize, h: usize, qps: &[u8], live: bool) {
    verify_tools(w, h, qps, live, Profile::Baseline, Tools::default());
}

#[test]
#[ignore = "requires FFmpeg"]
fn cabac_roundtrip() {
    let tools = Tools::default();
    verify_tools(16, 16, &[26], true, Profile::Main, tools);
    verify_tools(66, 50, &[26, 0, 12, 39, 51], true, Profile::Main, tools);
    verify_tools(2, 2, &[0, 51], true, Profile::Main, tools);
}

#[test]
#[ignore = "requires FFmpeg"]
fn subpel_roundtrip() {
    for profile in [Profile::Baseline, Profile::Main] {
        let tools = Tools {
            subpixel: true,
            ..Tools::default()
        };
        verify_tools(66, 50, &[0, 24, 41, 51], true, profile, tools);
        verify_tools(6, 10, &[21], true, profile, tools);
    }
}

#[test]
#[ignore = "requires FFmpeg"]
fn modes_roundtrip() {
    for profile in [Profile::Baseline, Profile::Main] {
        for subpixel in [false, true] {
            let tools = Tools {
                subpixel,
                mode_decision: true,
                ..Tools::default()
            };
            verify_tools(82, 66, &[0, 24, 41, 51], true, profile, tools);
            verify_tools(6, 10, &[21], true, profile, tools);
        }
    }
}

#[test]
#[ignore = "requires FFmpeg"]
fn aq_roundtrip() {
    for profile in [Profile::Baseline, Profile::Main] {
        for mode_decision in [false, true] {
            let tools = Tools {
                subpixel: mode_decision,
                mode_decision,
                spatial_aq: true,
                ..Default::default()
            };
            verify_tools(82, 66, &[0, 1, 18, 27, 39, 50, 51], true, profile, tools);
        }
    }
}

fn verify_tools(w: usize, h: usize, qps: &[u8], live: bool, profile: Profile, tools: Tools) {
    verify_slices((w, h), qps, live, profile, tools, None, None)
}

// Five independently encoded rows. The middle one changes after a full
// repeat. Both outside runs can merge, including a cropped bottom row.
fn skipped_rows(profile: Profile, merge: bool) -> (Vec<u8>, Vec<u8>) {
    let video = size(50, 78);
    let tb = TimeBase::new(1, 30).unwrap();
    let mut enc = H264Encoder::new(
        H264Config {
            profile,
            keyframe_interval: Some(3),
            slices: 5,
            tools: Tools {
                mode_decision: true,
                ..Default::default()
            },
            ..basic(RateControl::Cqp(26))
        },
        video,
        tb,
        tb,
    )
    .unwrap();
    let mut tuning = enc.config().search;
    assert!(!tuning.merge_skipped_slices);
    tuning.merge_skipped_slices = merge;
    enc.change(|c| c.search = tuning).unwrap();
    let mut pool = FramePool::new(video, 1).unwrap();
    let (mut stream, mut expected) = (Vec::new(), Vec::new());
    for n in 0..5 {
        let mut frame = pool.try_acquire().unwrap();
        for p in 0..3 {
            let (data, stride) = frame.plane_mut(p).unwrap();
            data.fill(128);
            if n == 2 && p == 0 {
                data[32 * stride..48 * stride].fill(48);
            }
        }
        enc.send(frame.freeze()).unwrap();
        let Output::Ready(packet) = enc.receive().unwrap() else {
            panic!()
        };
        let starts: Vec<_> = split_annex_b(&packet.data)
            .unwrap()
            .into_iter()
            .filter(|unit| matches!(unit[0] & 31, 1 | 5))
            .map(|unit| BitReader::new(&unescape(&unit[1..]).unwrap()).ue().unwrap())
            .collect();
        let want: &[u32] = match (merge, n) {
            (true, 1 | 4) => &[0],
            (true, 2) => &[0, 8, 12],
            _ => &[0, 4, 8, 12, 16],
        };
        assert_eq!(starts, want, "{profile:?} frame {n}");
        stream.extend_from_slice(&packet.data);
        for (plane, width) in enc.reconstruction().unwrap().iter().zip([50, 25, 25]) {
            for row in plane.data.chunks_exact(plane.stride) {
                expected.extend_from_slice(&row[..width]);
            }
        }
    }
    (stream, expected)
}

#[test]
fn merge_skipped_slices_preserves_reconstruction_and_refresh() {
    for profile in [Profile::Baseline, Profile::Main] {
        let (original, pixels) = skipped_rows(profile, false);
        let (merged, actual) = skipped_rows(profile, true);
        assert!(merged.len() < original.len());
        assert_eq!(actual, pixels);
    }
}

#[test]
#[ignore = "requires FFmpeg"]
fn merged_skipped_slices_roundtrip() {
    for profile in [Profile::Baseline, Profile::Main] {
        let (stream, pixels) = skipped_rows(profile, true);
        compare_decode(stream, &pixels, 50, 78, &[26], 5);
    }
}

// Two still regions around one changing row band. The two anchors
// differ in the middle so that the intervening picture is coded as B.
fn skipped_b_rows(slices: u8, merge: bool, temporal: bool) -> (Vec<u8>, Vec<u8>) {
    let height = u32::from(slices) * 16 - 2;
    let video = size(50, height);
    let tb = TimeBase::new(1, 30).unwrap();
    let mut cfg = H264Config {
        profile: Profile::High,
        mode: EncodingMode::Recording,
        keyframe_interval: Some(60),
        b_frames: 1,
        slices,
        tools: Tools {
            mode_decision: true,
            rdo: true,
            ..Default::default()
        },
        ..basic(RateControl::Cqp(24))
    };
    cfg.search.merge_skipped_slices = merge;
    cfg.search.groups.reuse_distance = 0;
    cfg.search.groups.motion_floor = 0;
    cfg.search.b_prediction.temporal_direct_min_qp = temporal.then_some(0);
    cfg.search.b_prediction.deblock = true;
    let mut enc = H264Encoder::new(cfg, video, tb, tb).unwrap();
    let mut pool = FramePool::new(video, 3).unwrap();
    for n in 0..3 {
        let mut frame = pool.try_acquire().unwrap();
        for p in 0..3 {
            let (data, stride) = frame.plane_mut(p).unwrap();
            data.fill(128);
            if p == 0 {
                let start = usize::from(slices / 2) * 16 * stride;
                data[start..start + 16 * stride].fill([32, 176, 96][n]);
            }
        }
        let mut f = frame.freeze();
        f.pts = Some(Timestamp {
            ticks: n as i64,
            time_base: tb,
        });
        enc.send(f).unwrap();
    }
    enc.finish().unwrap();
    let mut stream = vec![];
    let mut pixels = [vec![], vec![], vec![]];
    for n in [0, 2, 1] {
        let Output::Ready(packet) = enc.receive().unwrap() else {
            panic!()
        };
        assert_eq!(packet.timing.pts, Some(n as i64));
        if n == 1 {
            let starts: Vec<_> = split_annex_b(&packet.data)
                .unwrap()
                .into_iter()
                .filter(|unit| unit[0] & 31 == 1)
                .map(|unit| BitReader::new(&unescape(&unit[1..]).unwrap()).ue().unwrap())
                .collect();
            if merge && !temporal {
                let middle = u32::from(slices / 2) * 4;
                assert_eq!(starts, [0, middle, middle + 4]);
            } else {
                assert_eq!(starts.len(), usize::from(slices));
            }
        }
        stream.extend_from_slice(&packet.data);
        for (plane, width) in enc.reconstruction().unwrap().iter().zip([50, 25, 25]) {
            for row in plane.data.chunks_exact(plane.stride) {
                pixels[n].extend_from_slice(&row[..width]);
            }
        }
    }
    assert!(matches!(enc.receive(), Ok(Output::End)));
    (stream, pixels.concat())
}

#[test]
fn only_spatial_direct_merges_skipped_b_rows() {
    for slices in [8, 16] {
        let (original, expected) = skipped_b_rows(slices, false, false);
        let (merged, actual) = skipped_b_rows(slices, true, false);
        assert!(merged.len() < original.len());
        assert_eq!(actual, expected);
        skipped_b_rows(slices, true, true);
    }
}

#[test]
#[ignore = "requires FFmpeg"]
fn merged_spatial_direct_roundtrip() {
    for slices in [8, 16] {
        let (stream, pixels) = skipped_b_rows(slices, true, false);
        compare_decode(
            stream,
            &pixels,
            50,
            usize::from(slices) * 16 - 2,
            &[24; 3],
            3,
        );
    }
}

#[test]
#[ignore = "requires FFmpeg"]
fn balanced_slice_boundaries_only_move_at_idr() {
    let (w, h) = (66, 254);
    let video = size(w, h);
    let tb = TimeBase::new(1, 60).unwrap();
    let mut enc = H264Encoder::new(
        H264Config {
            profile: Profile::High,
            keyframe_interval: Some(60),
            slices: 2,
            tools: Tools {
                subpixel: true,
                mode_decision: true,
                spatial_aq: true,
                ..Default::default()
            },
            ..basic(RateControl::Cqp(26))
        },
        video,
        tb,
        tb,
    )
    .unwrap();
    let mut tuning = enc.config().search;
    tuning.balance_slices = true;
    enc.change(|c| c.search = tuning).unwrap();
    let mut pool = FramePool::new(video, 1).unwrap();
    let mut stream = Vec::new();
    let mut expected = Vec::new();
    let mut boundaries = Vec::new();
    for n in 0..6 {
        let mut frame = pool.try_acquire().unwrap();
        let (data, stride) = frame.plane_mut(0).unwrap();
        for (y, row) in data.chunks_mut(stride).enumerate() {
            for (x, sample) in row.iter_mut().enumerate() {
                *sample = if (y < 128) == (n >= 2) {
                    (13 * x + 7 * y + n) as u8
                } else {
                    128
                };
            }
        }
        if n == 3 {
            enc.request_idr();
        }
        enc.send(frame.freeze()).unwrap();
        let Output::Ready(packet) = enc.receive().unwrap() else {
            panic!()
        };
        assert_eq!(packet.flags.random_access, n == 0 || n == 3);
        let starts: Vec<_> = split_annex_b(&packet.data)
            .unwrap()
            .into_iter()
            .filter(|unit| matches!(unit[0] & 31, 1 | 5))
            .map(|unit| BitReader::new(&unescape(&unit[1..]).unwrap()).ue().unwrap())
            .collect();
        assert_eq!(starts.len(), 2);
        assert_eq!(starts[0], 0);
        assert_eq!(starts[1] % w.div_ceil(16), 0);
        boundaries.push(starts[1] / w.div_ceil(16));
        stream.extend_from_slice(&packet.data);
        for (plane, width) in enc.reconstruction().unwrap().iter().zip([w, w / 2, w / 2]) {
            for row in plane.data.chunks_exact(plane.stride) {
                expected.extend_from_slice(&row[..width as usize]);
            }
        }
    }
    assert!(boundaries[0] > 8 && boundaries[3] < 8);
    assert_eq!(boundaries[..3], [boundaries[0]; 3]);
    assert_eq!(boundaries[3..], [boundaries[3]; 3]);
    compare_decode(stream, &expected, w as usize, h as usize, &[26], 6);
}

#[test]
#[ignore = "requires FFmpeg"]
fn sliced_high_roundtrip() {
    let tools = Tools {
        subpixel: true,
        mode_decision: true,
        spatial_aq: true,
        ..Default::default()
    };
    for (w, h, slices) in [(18, 18, 2), (82, 130, 4), (98, 66, 1)] {
        verify_slices(
            (w, h),
            &[0, 24, 35, 51],
            true,
            Profile::High,
            tools,
            Some(slices),
            None,
        );
    }
}

#[test]
#[ignore = "requires FFmpeg"]
fn sliced_baseline_and_main_roundtrip() {
    for profile in [Profile::Baseline, Profile::Main] {
        let tools = Tools {
            subpixel: true,
            mode_decision: true,
            spatial_aq: true,
            ..Default::default()
        };
        verify_slices(
            (82, 130),
            &[0, 24, 35, 51],
            true,
            profile,
            tools,
            Some(4),
            None,
        );
    }
}

#[test]
#[ignore = "requires FFmpeg"]
fn level_five_cropped_baseline_and_main_roundtrip() {
    // The last slice starts beyond the level 4.2 frame limit (8,704 MBs).
    for profile in [Profile::Baseline, Profile::Main] {
        verify_slices(
            (2562, 1122),
            &[35],
            false,
            profile,
            Tools::default(),
            Some(8),
            None,
        );
    }
}

#[test]
fn search_tiers_require_cavlc_mode_decision_and_valid_qp() {
    let tb = TimeBase::new(1, 60).unwrap();
    for (profile, mode_decision, qp, allowed) in [
        (Profile::Baseline, true, 0, true),
        (Profile::Baseline, true, 51, true),
        (Profile::Baseline, true, 52, false),
        (Profile::Baseline, false, 27, false),
        (Profile::Main, true, 27, false),
    ] {
        let mut enc = H264Encoder::new(
            H264Config {
                profile,
                keyframe_interval: Some(60),
                slices: 2,
                tools: Tools {
                    subpixel: true,
                    mode_decision,
                    spatial_aq: false,
                    ..Default::default()
                },
                ..basic(RateControl::Cqp(27))
            },
            size(48, 64),
            tb,
            tb,
        )
        .unwrap();
        let original = enc.config().search;
        assert_eq!(
            enc.change(|c| c.tools.directional_intra = true).is_ok(),
            profile == Profile::Baseline && mode_decision
        );
        assert!(enc.change(|c| c.tools.rdo = true).is_err());
        let mut tuning = original;
        tuning.motion.paired_search_min_qp = Some(34);
        assert!(enc.change(|c| c.search = tuning).is_err());
        assert_eq!(enc.config().search, original);
        tuning = original;
        tuning.motion.fast_search_max_qp = Some(qp);
        assert_eq!(enc.change(|c| c.search = tuning).is_ok(), allowed);
        assert_eq!(enc.config().search, if allowed { tuning } else { original });
    }
}

#[test]
fn immediate_directional_decision_survives_reset_and_uses_no_extra_input() {
    let time = TimeBase::new(1, 60).unwrap();
    let size = size(48, 34);
    let mut enc = H264Encoder::new(
        H264Config {
            keyframe_interval: Some(60),
            tools: Tools {
                mode_decision: true,
                ..Default::default()
            },
            ..basic(RateControl::Cqp(22))
        },
        size,
        time,
        time,
    )
    .unwrap();
    let mut pool = FramePool::new(size, 1).unwrap();
    let mut frame = pool.try_acquire().unwrap();
    for i in 0..3 {
        let (pixels, stride) = frame.plane_mut(i).unwrap();
        for (y, row) in pixels.chunks_mut(stride).enumerate() {
            for (x, pixel) in row.iter_mut().enumerate() {
                *pixel = if i == 0 {
                    ((x + y) % 16 * 14) as u8
                } else {
                    128
                };
            }
        }
    }
    let input = frame.freeze();
    let run = |e: &mut H264Encoder| {
        e.send(input.clone()).unwrap();
        let Output::Ready(packet) = e.receive().unwrap() else {
            panic!("expected immediate output")
        };
        assert_eq!(e.in_flight(), 0);
        assert!(e.change(|c| c.tools.directional_intra ^= true).is_err());
        e.reset().unwrap();
        packet.data
    };
    let old = run(&mut enc);
    enc.change(|c| c.tools.directional_intra = true).unwrap();
    let angles = run(&mut enc);
    assert_ne!(old, angles);
    assert_eq!(angles, run(&mut enc));
    enc.change(|c| c.tools.directional_intra = false).unwrap();
    assert_eq!(old, run(&mut enc));
}

#[test]
#[ignore = "requires FFmpeg"]
fn cavlc_intra16_roundtrip() {
    let tools = Tools {
        subpixel: true,
        mode_decision: true,
        spatial_aq: true,
        ..Default::default()
    };
    for threshold in [0, 2, 255] {
        verify_slices(
            (82, 130),
            &[11, 12, 24, 35, 51],
            true,
            Profile::Baseline,
            tools,
            Some(4),
            Some(threshold),
        );
    }
}

fn verify_slices(
    (w, h): (usize, usize),
    qps: &[u8],
    live: bool,
    profile: Profile,
    tools: Tools,
    slices: Option<u8>,
    cavlc_intra16: Option<u8>,
) {
    let size = size(w as u32, h as u32);
    let base = TimeBase::new(1001, 30000).unwrap();
    let mut pool = FramePool::new(size, 1).unwrap();
    let mut stream = Vec::new();
    let mut expected = Vec::new();
    let mut rng = 123456789u32;
    let frames = if live { 38 } else { 6 };
    for &qp in qps {
        let intra_only = !live && slices.is_none();
        let config = H264Config {
            profile,
            keyframe_interval: Some(if intra_only { 1 } else { 35 }),
            slices: slices.unwrap_or(1),
            tools: Tools {
                deblocking: !intra_only,
                ..tools
            },
            ..basic(RateControl::Cqp(qp))
        };
        let mut enc = H264Encoder::new(config, size, base, base).unwrap();
        if let Some(threshold) = cavlc_intra16 {
            let mut tuning = enc.config().search;
            tuning.motion.cavlc_intra16 = Some(threshold);
            // Exercise mixed 4x4 directions, spatial P probes and Intra16
            // on cropped slices alongside the original threshold extremes.
            if threshold == 2 {
                enc.change(|c| c.tools.directional_intra = true).unwrap();
                let mut probe = wmedia_h264_enc::tuning::IntraProbe::default();
                probe.change_percent = 0;
                tuning.motion.intra_probe = Some(probe);
            }
            enc.change(|c| c.search = tuning).unwrap();
        }
        for frame in 0..frames {
            let mut input = pool.try_acquire().unwrap();
            for (i, (pw, ph)) in [(w, h), (w / 2, h / 2), (w / 2, h / 2)]
                .into_iter()
                .enumerate()
            {
                let (data, stride) = input.plane_mut(i).unwrap();
                for y in 0..ph {
                    for x in 0..pw {
                        rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                        data[y * stride + x] = match frame {
                            0 => 128,
                            1 => [0, 255, 0][i],
                            2 => (x * 7 + y * 5 + i * 31) as u8,
                            3 => (rng >> 24) as u8,
                            4 => {
                                if (x / 8 + y / 8 + i) % 2 == 0 {
                                    0
                                } else {
                                    255
                                }
                            }
                            6..=9 => 128,
                            // Smooth and sharp macroblocks in the same slice exercise
                            // mixed transform-size contexts and intra neighbours.
                            10..=12 if slices.is_some() && (x / 16 + y / 16) % 2 == 0 => {
                                ((x + y + frame * 3 + i) % 128 + 32) as u8
                            }
                            10.. => {
                                (((x + frame) * 11 + (y + frame / 2) * 3 + i * 25) % 192 + 32) as u8
                            }
                            _ => {
                                if x % 17 == 0 && y % 13 == 0 {
                                    255
                                } else {
                                    128
                                }
                            }
                        };
                    }
                }
            }
            enc.send(input.freeze()).unwrap();
            let Output::Ready(pkt) = enc.receive().unwrap() else {
                panic!()
            };
            stream.extend_from_slice(&pkt.data);
            for (plane, width) in enc.reconstruction().unwrap().iter().zip([w, w / 2, w / 2]) {
                for row in plane.data.chunks_exact(plane.stride) {
                    expected.extend_from_slice(&row[..width]);
                }
            }
        }
    }
    compare_decode(stream, &expected, w, h, qps, frames);
}

fn compare_decode(stream: Vec<u8>, expected: &[u8], w: usize, h: usize, qps: &[u8], frames: usize) {
    let mut child = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-xerror",
            "-err_detect",
            "explode",
            "-f",
            "h264",
            "-i",
            "pipe:0",
            "-fps_mode",
            "passthrough",
            "-pix_fmt",
            "yuv420p",
            "-f",
            "rawvideo",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || stdin.write_all(&stream));
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}x{}: {}",
        w,
        h,
        String::from_utf8_lossy(&output.stderr)
    );
    writer.join().unwrap().unwrap();
    assert_eq!(output.stdout.len(), expected.len());
    if let Some(i) = output.stdout.iter().zip(expected).position(|(a, b)| a != b) {
        let n = w * h * 3 / 2;
        panic!(
            "size {w}x{h}, qp {}, frame {}, byte {}: decoder {}, encoder {}",
            qps[i / n / frames],
            i / n % frames,
            i % n,
            output.stdout[i],
            expected[i]
        );
    }
}

#[test]
#[ignore = "requires external ffmpeg"]
fn independent_reconstruction() {
    verify(2, 2, &[0, 26, 51], false);
    verify(50, 34, &(0..=51).collect::<Vec<_>>(), false);
    verify(320, 180, &[0, 17, 32, 51], false);
}

#[test]
#[ignore = "requires external ffmpeg"]
fn filtered_inter_reconstruction() {
    verify(2, 2, &[0, 26, 51], true);
    verify(50, 34, &(0..=51).collect::<Vec<_>>(), true);
    verify(320, 180, &[0, 17, 32, 51], true);
}

// A stationary sidebar and a scrolling region with repeated glyph-sized gaps.
// The last strip and bottom macroblock are cropped. No font dependency.
fn screen_sequence(check_decode: bool) {
    const W: usize = 530;
    const H: usize = 186;
    const FRAMES: usize = 10;
    let size = size(W as u32, H as u32);
    let base = TimeBase::new(1, 30).unwrap();
    let mut pool = FramePool::new(size, 1).unwrap();
    let mut stream = Vec::new();
    let mut expected = Vec::new();
    let mut rng = 32733u32;
    let page: Vec<u8> = (0..(W + 160) * (H + 160))
        .map(|_| {
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            if rng >> 30 == 0 { 16 } else { 235 }
        })
        .collect();
    const SHIFTS: [(i32, i32); 6] = [(0, 16), (0, -15), (14, 0), (-16, 0), (11, 7), (-11, -7)];
    for (dx, dy) in SHIFTS {
        let mut enc = H264Encoder::new(
            H264Config {
                keyframe_interval: Some(60),
                ..basic(RateControl::Cqp(26))
            },
            size,
            base,
            base,
        )
        .unwrap();
        let mut idr = 0;
        let mut predicted = 0;
        for t in 0..FRAMES {
            let mut image = pool.try_acquire().unwrap();
            let (data, stride) = image.plane_mut(0).unwrap();
            for y in 0..H {
                for x in 0..W {
                    let offset = |step: i32| {
                        if x < 256 {
                            0
                        } else if step < 0 {
                            (FRAMES - 1 - t) * step.unsigned_abs() as usize
                        } else {
                            t * step as usize
                        }
                    };
                    let col = x + offset(dx);
                    let row = y + offset(dy);
                    data[y * stride + x] = if row % 19 < 3 || col % 9 == 0 {
                        235
                    } else {
                        page[row * (W + 160) + col]
                    };
                }
            }
            image.plane_mut(1).unwrap().0.fill(128);
            image.plane_mut(2).unwrap().0.fill(128);
            enc.send(image.freeze()).unwrap();
            let Output::Ready(packet) = enc.receive().unwrap() else {
                panic!()
            };
            if t == 0 {
                idr = packet.data.len()
            } else {
                predicted += packet.data.len();
            }
            if check_decode {
                stream.extend_from_slice(&packet.data);
                for (plane, width) in enc.reconstruction().unwrap().iter().zip([W, W / 2, W / 2]) {
                    for row in plane.data.chunks_exact(plane.stride) {
                        expected.extend_from_slice(&row[..width]);
                    }
                }
            }
        }
        // A full lost search would re-code nearly the entire moving half.
        assert!(
            4 * predicted < (FRAMES - 1) * idr,
            "shift {dx},{dy}: {predicted} P bytes, IDR {idr}"
        );
    }
    if check_decode {
        compare_decode(stream, &expected, W, H, &[26; SHIFTS.len()], FRAMES);
    }
}

#[test]
fn large_scroll_beside_static_sidebar() {
    screen_sequence(false);
}

#[test]
#[ignore = "requires external ffmpeg"]
fn scroll_reconstruction() {
    screen_sequence(true);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "requires external ffmpeg"]
fn zero_scroll_reconstruction_across_thin_slices() {
    const W: usize = 162;
    const H: usize = 318;
    const ROWS: [usize; 9] = [0, 79, 158, 79, 0, 31, 62, 62, 31];
    let size = size(W as u32, H as u32);
    let tb = TimeBase::new(1, 60).unwrap();
    let mut pool = FramePool::new(size, 1).unwrap();
    let mut seed = 37u32;
    let page: Vec<_> = (0..W * (H + 160))
        .map(|_| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 24) as u8
        })
        .collect();
    for slices in [1, 8, 16] {
        let mut config = H264Config::preset(EncodingMode::ZeroLatency, RateControl::Cqp(24));
        config.slices = slices;
        let mut enc = H264Encoder::new(config, size, tb, tb).unwrap();
        let mut stream = Vec::new();
        let mut expected = Vec::new();
        let mut first = 0;
        for (n, top) in ROWS.into_iter().enumerate() {
            let mut image = pool.try_acquire().unwrap();
            for k in 0..3 {
                let (data, pitch) = image.plane_mut(k).unwrap();
                let step = if k == 0 { 1 } else { 2 };
                for (y, row) in data.chunks_mut(pitch).take(H / step).enumerate() {
                    let start = (top / step + y) * W + k * 17;
                    row[..W / step].copy_from_slice(&page[start..start + W / step]);
                }
            }
            enc.send(image.freeze()).unwrap();
            let Output::Ready(packet) = enc.receive().unwrap() else {
                panic!("immediate picture was delayed")
            };
            if n == 0 {
                first = packet.data.len();
            } else if n == 1 {
                assert!(packet.data.len() * 4 < first * 3, "lost the long scroll");
            }
            stream.extend_from_slice(&packet.data);
            for (p, width) in enc.reconstruction().unwrap().iter().zip([W, W / 2, W / 2]) {
                for row in p.data.chunks_exact(p.stride) {
                    expected.extend_from_slice(&row[..width]);
                }
            }
        }
        enc.finish().unwrap();
        assert!(matches!(enc.receive().unwrap(), Output::End));
        compare_decode(stream, &expected, W, H, &[24], ROWS.len());
    }
}

#[test]
fn equal_luma_does_not_hide_chroma_changes() {
    let size = size(48, 32);
    let base = TimeBase::new(1, 30).unwrap();
    let mut enc = H264Encoder::new(
        H264Config {
            keyframe_interval: Some(60),
            ..basic(RateControl::Cqp(26))
        },
        size,
        base,
        base,
    )
    .unwrap();
    let mut pool = FramePool::new(size, 1).unwrap();
    for changed in [None, None, Some(1), Some(2), None, None] {
        let mut image = pool.try_acquire().unwrap();
        for i in 0..3 {
            let (plane, stride) = image.plane_mut(i).unwrap();
            plane.fill(128);
            if changed == Some(i) {
                for row in plane.chunks_exact_mut(stride).skip(8).take(8) {
                    row[8..16].fill(208);
                }
            }
        }
        enc.send(image.freeze()).unwrap();
        assert!(matches!(enc.receive(), Ok(Output::Ready(_))));
        for i in [1, 2] {
            let plane = enc.reconstruction().unwrap()[i];
            let actual = plane.data[12 * plane.stride + 12];
            let expected = if changed == Some(i) { 208 } else { 128 };
            assert!(actual.abs_diff(expected) <= 3);
        }
    }
}

#[test]
#[ignore = "requires FFmpeg"]
fn transient_non_reference_pictures_cross_frame_num_wrap() {
    let size = size(50, 34);
    let base = TimeBase::new(1, 60).unwrap();
    for (profile, count) in [
        (Profile::Baseline, 1),
        (Profile::Baseline, 2),
        (Profile::Main, 2),
    ] {
        let tools = Tools {
            mode_decision: true,
            subpixel: true,
            spatial_aq: true,
            ..Default::default()
        };
        let mut enc = H264Encoder::new(
            H264Config {
                profile,
                keyframe_interval: Some(60),
                slices: count,
                tools,
                ..basic(RateControl::Cqp(24))
            },
            size,
            base,
            base,
        )
        .unwrap();
        enc.change(|c| c.mode = EncodingMode::Recording).unwrap();
        let mut pool = FramePool::new(size, 40).unwrap();
        let flashes = [1, 17, 19, 36];
        for i in 0..40 {
            let mut f = pool.try_acquire().unwrap();
            let data = f.plane_mut(0).unwrap().0;
            for (k, b) in data.iter_mut().enumerate() {
                *b = if flashes.contains(&i) {
                    230
                } else {
                    25 + (k % 13) as u8
                };
            }
            enc.send(f.freeze()).unwrap();
        }
        enc.finish().unwrap();
        let (mut stream, mut expected) = (Vec::new(), Vec::new());
        for i in 0..40 {
            let Output::Ready(pkt) = enc.receive().unwrap() else {
                panic!()
            };
            assert_eq!(pkt.flags.random_access, i == 0);
            for nal in split_annex_b(&pkt.data).unwrap() {
                if nal[0] & 31 == 1 {
                    assert_eq!(nal[0] >> 5 == 0, flashes.contains(&i));
                }
            }
            stream.extend_from_slice(&pkt.data);
            for (plane, width) in enc.reconstruction().unwrap().iter().zip([50, 25, 25]) {
                for row in plane.data.chunks_exact(plane.stride) {
                    expected.extend_from_slice(&row[..width]);
                }
            }
        }
        compare_decode(stream, &expected, 50, 34, &[24], 40);
    }
}

fn intra_midpoint(
    width: u32,
    height: u32,
    deblock: bool,
    temporal: bool,
    enabled: bool,
) -> (Vec<u8>, Vec<u8>) {
    let clock = TimeBase::new(1, 60).unwrap();
    let size = size(width, height);
    let mut encoder = H264Encoder::new(
        H264Config {
            profile: Profile::High,
            keyframe_interval: Some(60),
            tools: Tools {
                subpixel: true,
                mode_decision: true,
                spatial_aq: false,
                ..Default::default()
            },
            ..basic(RateControl::Cqp(28))
        },
        size,
        clock,
        clock,
    )
    .unwrap();
    encoder.change(|c| c.mode = EncodingMode::Live).unwrap();
    encoder.change(|c| c.tools.rdo = true).unwrap();
    encoder
        .change(|c| c.tools.directional_intra = true)
        .unwrap();
    encoder.change(|c| c.b_frames = 1).unwrap();
    let mut tuning = encoder.config().search;
    tuning.b_prediction.intra8x8 = enabled;
    tuning.b_prediction.deblock = deblock;
    tuning.b_prediction.temporal_direct_min_qp = temporal.then_some(0);
    tuning.groups.motion_floor = 0;
    encoder.change(|c| c.search = tuning).unwrap();
    // A smooth foreground patch in the middle picture has no match in
    // either textured anchor. Mix it with blocks that can use motion.
    let mut pool = FramePool::new(size, 3).unwrap();
    for n in 0..3 {
        let mut input = pool.try_acquire().unwrap();
        for i in 0..3 {
            let (pixels, stride) = input.plane_mut(i).unwrap();
            for (y, row) in pixels.chunks_exact_mut(stride).enumerate() {
                for (x, v) in row.iter_mut().enumerate() {
                    let value = if n == 1 && (x / 16 + y / 16) % 3 != 2 {
                        x + 2 * y
                    } else {
                        11 * x + 7 * y + 11 * n
                    };
                    *v = ((value + 23 * i) % 168 + 44) as u8;
                }
            }
        }
        let mut frame = input.freeze();
        frame.pts = Some(Timestamp {
            ticks: n as i64,
            time_base: clock,
        });
        encoder.send(frame).unwrap();
    }
    encoder.finish().unwrap();
    let mut stream = Vec::new();
    let mut frames = [Vec::new(), Vec::new(), Vec::new()];
    for pts in [0, 2, 1] {
        let Output::Ready(packet) = encoder.receive().unwrap() else {
            panic!("missing picture")
        };
        assert_eq!(packet.timing.pts, Some(pts as i64));
        #[cfg(feature = "residual-stats")]
        if pts == 1 {
            let stats = encoder.picture_stats().unwrap();
            assert!(stats.bidirectional && !stats.reference);
            assert_eq!(stats.intra > 0, enabled);
        }
        stream.extend_from_slice(&packet.data);
        for (plane, w) in
            encoder
                .reconstruction()
                .unwrap()
                .iter()
                .zip([width, width / 2, width / 2])
        {
            for row in plane.data.chunks_exact(plane.stride) {
                frames[pts].extend_from_slice(&row[..w as usize]);
            }
        }
    }
    assert!(matches!(encoder.receive(), Ok(Output::End)));
    (stream, frames.concat())
}

#[test]
fn disposable_intra_changes_the_midpoint_only() {
    let (w, h) = (82, 66);
    let a = intra_midpoint(w, h, true, false, false);
    let b = intra_midpoint(w, h, true, false, true);
    let bytes = (w * h * 3 / 2) as usize;
    assert_ne!(a.0, b.0);
    assert_eq!(a.1[..bytes], b.1[..bytes]);
    assert_ne!(a.1[bytes..2 * bytes], b.1[bytes..2 * bytes]);
    assert_eq!(a.1[2 * bytes..], b.1[2 * bytes..]);
}

#[test]
#[ignore = "requires external ffmpeg"]
fn disposable_intra_with_unfiltered_edges() {
    for (w, h) in [(14, 66), (82, 14), (82, 66)] {
        for (filter, temporal) in [(true, false), (true, true), (false, false)] {
            let (stream, frames) = intra_midpoint(w, h, filter, temporal, true);
            compare_decode(stream, &frames, w as usize, h as usize, &[28], 3);
        }
    }
}

#[test]
#[ignore = "requires external ffmpeg"]
fn weighted_anchors_and_long_groups_across_exposure_changes() {
    let (w, h, frames) = (126, 98, 72);
    let video = size(w, h);
    let base = TimeBase::new(1, 60).unwrap();
    let mode = EncodingMode::Recording;
    let depth = mode.lookahead();
    let mut enc = H264Encoder::new(
        H264Config {
            profile: Profile::High,
            keyframe_interval: Some(240),
            slices: 2,
            tools: Tools {
                subpixel: true,
                spatial_aq: true,
                mode_decision: true,
                ..Default::default()
            },
            ..basic(RateControl::Crf(27))
        },
        video,
        base,
        base,
    )
    .unwrap();
    enc.change(|c| c.mode = mode).unwrap();
    enc.change(|c| c.tools.rdo = true).unwrap();
    enc.change(|c| c.tools.temporal_aq = true).unwrap();
    enc.change(|c| c.b_frames = 3).unwrap();
    let mut t = enc.config().search;
    t.groups.motion_groups = true;
    t.groups.motion_floor = 0;
    t.b_prediction.temporal_direct_min_qp = Some(0);
    t.b_prediction.deblock = true;
    t.b_prediction.intra8x8 = true;
    t.inter8_rate = 19;
    t.local_trellis = true;
    t.inter4_trellis = true;
    enc.change(|c| c.search = t).unwrap();

    let mut pool = FramePool::new(video, depth + 1).unwrap();
    let mut expected = vec![Vec::new(); frames];
    let mut stream = Vec::new();
    let (mut luma, mut chroma, mut four, mut long) = (false, false, false, false);
    for n in 0..frames + depth {
        if n < frames {
            if n == 40 {
                enc.request_idr();
            }
            let mut handle = pool.try_acquire().unwrap();
            // Freeze the translation on both changes so only the light
            // and colour balance change at the transition.
            let phase = n / 2 - usize::from(n >= 8) - usize::from(n >= 24);
            let bright = usize::from((8..24).contains(&n));
            for i in 0..3 {
                let (data, stride) = handle.plane_mut(i).unwrap();
                for (y, row) in data.chunks_mut(stride).enumerate() {
                    for (x, v) in row.iter_mut().enumerate() {
                        let col = x + if i == 0 { 2 * phase } else { phase };
                        let pattern = (col / 4 * 31 + y / 4 * 17 + col / 9 * 11) % 64;
                        *v = match i {
                            0 => 24 + pattern + bright * 90,
                            1 => 60 + pattern * (bright + 1) / 2 + bright * 45,
                            _ => 180 - pattern / 2 - bright * 40,
                        } as u8;
                    }
                }
            }
            let mut frame = handle.freeze();
            frame.pts = Some(Timestamp {
                ticks: n as i64,
                time_base: base,
            });
            enc.send(frame).unwrap();
        } else {
            enc.finish().unwrap();
        }
        let Output::Ready(packet) = enc.receive().unwrap() else {
            assert!(n < depth);
            continue;
        };
        let pts = packet.timing.pts.unwrap() as usize;
        assert_eq!(
            packet.flags.random_access,
            matches!(pts, 0 | 40),
            "pts={pts}"
        );
        long |= pts + depth == n + 3;
        for nal in split_annex_b(&packet.data).unwrap() {
            if nal[0] & 31 != 1 {
                continue;
            }
            let raw = unescape(&nal[1..]).unwrap();
            let mut bits = BitReader::new(&raw);
            if bits.ue().unwrap() != 0 || bits.ue().unwrap() != 0 {
                continue; // First slice of each P picture only.
            }
            assert_eq!(bits.ue(), Ok(0));
            bits.bits(12).unwrap(); // frame_num and POC
            if bits.flag().unwrap() {
                four |= bits.ue().unwrap() == 3;
            }
            assert!(!bits.flag().unwrap()); // default list order
            bits.ue().unwrap();
            bits.ue().unwrap();
            if bits.flag().unwrap() {
                luma = true;
                bits.se().unwrap();
                bits.se().unwrap();
            }
            chroma |= bits.flag().unwrap();
        }
        stream.extend_from_slice(&packet.data);
        assert!(expected[pts].is_empty());
        for (p, width) in enc.reconstruction().unwrap().iter().zip([w, w / 2, w / 2]) {
            for row in p.data.chunks_exact(p.stride) {
                expected[pts].extend_from_slice(&row[..width as usize]);
            }
        }
    }
    assert!(matches!(enc.receive(), Ok(Output::End)));
    assert!(
        luma && chroma && four && long,
        "{luma} {chroma} {four} {long}"
    );
    compare_decode(
        stream,
        &expected.concat(),
        w as usize,
        h as usize,
        &[27],
        frames,
    );
}

#[test]
#[ignore = "requires external ffmpeg"]
fn recording_preserves_returning_anchors_across_wrap_and_long_holds() {
    let (w, h) = (126, 98);
    let base = TimeBase::new(1, 60).unwrap();
    let mode = EncodingMode::Recording;
    let depth = mode.lookahead();
    let frames = 240;
    for parallel in [false, true] {
        let mut config = H264Config::preset(mode, RateControl::Crf(28));
        config.slices = 3;
        config.keyframe_interval = Some(240);
        if parallel {
            #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
            {
                config.threads.pool = Some(std::sync::Arc::new(
                    rayon_core::ThreadPoolBuilder::new()
                        .num_threads(4)
                        .build()
                        .unwrap(),
                ));
                config.threads.pictures = Some(8);
            }
            #[cfg(any(not(feature = "rayon"), target_arch = "wasm32"))]
            continue;
        }
        let mut enc = H264Encoder::new(config, size(w, h), base, base).unwrap();
        let mut analyzer = enc.input_analyzer().unwrap();
        let mut pool = FramePool::new(size(w, h), depth + 2).unwrap();
        let mut stream = Vec::new();
        let mut pictures = vec![Vec::new(); frames];
        let mut four = [false; 2];
        let mut skipped = 0;
        let mut last_ref = 0;
        for n in 0..frames + depth {
            if n < frames {
                if matches!(n, 164 | 204) {
                    enc.request_idr();
                }
                let mut frame = pool.try_acquire().unwrap();
                // Four distinct poses on a fixed background, then a hold
                // longer than half the POC range. Change the cadence at
                // forced IDRs to exercise both reference layouts.
                let pose = match n {
                    92..164 => 3,
                    164..204 => n,
                    _ => n / 4 % 4,
                };
                for channel in 0..3 {
                    let (data, stride) = frame.plane_mut(channel).unwrap();
                    for (y, row) in data.chunks_mut(stride).enumerate() {
                        for (x, v) in row.iter_mut().enumerate() {
                            let phase = if (16..62).contains(&x) { pose } else { 0 };
                            *v = (24
                                + ((x + phase * 3) * 17
                                    + (y + phase * 7) * 13
                                    + x * y * 3
                                    + channel * 5)
                                    % 200) as u8;
                        }
                    }
                }
                let mut f = frame.freeze();
                f.pts = Some(Timestamp {
                    ticks: n as i64,
                    time_base: base,
                });
                if parallel {
                    enc.send_prepared(analyzer.prepare(f)).unwrap();
                } else {
                    enc.send(f).unwrap();
                }
            } else {
                enc.finish().unwrap();
            }
            let Output::Ready(packet) = enc.receive().unwrap() else {
                assert!(n < depth);
                continue;
            };
            let i = packet.timing.pts.unwrap() as usize;
            assert_eq!(packet.flags.random_access, matches!(i, 0 | 164 | 204));
            if !(164..204).contains(&i) {
                assert_eq!(i, n - depth);
                for nal in split_annex_b(&packet.data).unwrap() {
                    if nal[0] & 31 != 1 {
                        continue;
                    }
                    let raw = unescape(&nal[1..]).unwrap();
                    let mut bits = BitReader::new(&raw);
                    if bits.ue().unwrap() != 0 {
                        continue;
                    }
                    assert_eq!(bits.ue(), Ok(0));
                    assert_eq!(bits.ue(), Ok(0));
                    bits.bits(12).unwrap();
                    if bits.flag().unwrap() {
                        four[usize::from(i >= 204)] |= bits.ue().unwrap() == 3;
                    }
                    assert!(!bits.flag().unwrap());
                    if nal[0] >> 5 == 0 {
                        skipped += 1;
                    } else {
                        last_ref = i;
                    }
                    if (92..164).contains(&i) {
                        assert!(i - last_ref < 32);
                    }
                }
            }
            stream.extend_from_slice(&packet.data);
            assert!(pictures[i].is_empty());
            for (plane, width) in enc.reconstruction().unwrap().iter().zip([126, 63, 63]) {
                for row in plane.data.chunks_exact(plane.stride) {
                    pictures[i].extend_from_slice(&row[..width]);
                }
            }
        }
        assert_eq!(four, [true; 2]);
        assert!(skipped > 100);
        assert!(matches!(enc.receive(), Ok(Output::End)));
        compare_decode(
            stream,
            &pictures.concat(),
            w as usize,
            h as usize,
            &[28],
            frames,
        );
    }
}

#[test]
#[ignore = "requires external ffmpeg"]
fn bidirectional_wrap_crop_and_forced_cut() {
    let (w, h) = (82, 66);
    let base = TimeBase::new(1, 60).unwrap();
    let frames = 143;
    let tools = Tools {
        subpixel: true,
        mode_decision: true,
        spatial_aq: true,
        ..Default::default()
    };
    let live = EncodingMode::Live;
    let recording = EncodingMode::Recording;
    use wmedia_h264_enc::PReferences::{Auto, One, Two};
    for (mode, count, qp, tree, rdo, limit, references) in [
        (live, 1, 0, false, false, 1, Auto),
        (live, 4, 27, false, false, 1, Auto),
        (live, 2, 51, false, false, 1, Auto),
        (live, 4, 27, true, false, 1, Auto),
        (live, 4, 27, true, true, 1, Auto),
        (live, 1, 0, false, true, 1, Auto),
        (live, 2, 51, false, true, 1, Auto),
        (live, 4, 27, true, true, 3, Auto),
        (live, 2, 27, false, true, 2, Auto),
        (recording, 4, 27, true, true, 1, Auto),
        (recording, 2, 27, true, true, 3, Auto),
        (recording, 1, 0, false, true, 1, Auto),
        (recording, 4, 51, false, true, 2, Auto),
        (live, 1, 27, true, true, 0, Two),
        (recording, 4, 27, true, true, 0, Two),
        (recording, 2, 27, true, true, 1, One),
        (live, 2, 27, true, true, 2, Two),
        (recording, 1, 27, false, true, 3, Two),
        (live, 3, 27, true, true, 3, One),
        (live, 3, 32, true, true, 1, Auto),
        (live, 1, 34, true, true, 1, Auto),
        (recording, 3, 34, true, true, 3, Two),
        (recording, 1, 35, true, true, 3, Two),
        (live, 3, 35, true, true, 3, One),
        (live, 4, 35, true, true, 1, Auto),
        (recording, 2, 35, true, true, 1, Two),
        (live, 1, 36, true, true, 1, Auto),
        (recording, 3, 30, true, true, 1, Auto),
        (recording, 4, 31, true, true, 1, Two),
    ] {
        let mut enc = H264Encoder::new(
            H264Config {
                profile: Profile::High,
                keyframe_interval: Some(140),
                slices: count,
                tools,
                ..basic(if tree {
                    RateControl::Crf(qp)
                } else {
                    RateControl::Cqp(qp)
                })
            },
            size(w, h),
            base,
            base,
        )
        .unwrap();
        enc.change(|c| c.mode = mode).unwrap();
        let depth = mode.lookahead();
        enc.change(|c| c.tools.temporal_aq = tree).unwrap();
        enc.change(|c| c.tools.rdo = rdo).unwrap();
        enc.change(|c| c.tools.directional_intra = rdo).unwrap();
        enc.change(|c| c.b_frames = limit).unwrap();
        enc.change(|c| c.p_references = references).unwrap();
        let pyramid = limit == 3 && references != Auto;
        enc.change(|c| c.b_pyramid = pyramid).unwrap();
        if rdo && limit > 0 {
            let mut tuning = enc.config().search;
            tuning.b_prediction.partition_cost = Some(3);
            tuning.b_prediction.deblock = matches!(qp, 34 | 35);
            tuning.b_prediction.intra8x8 = matches!(qp, 34..=36);
            tuning.b_prediction.temporal_direct_min_qp = matches!(qp, 35 | 36).then_some(0);
            if pyramid && qp == 35 {
                tuning.groups.full_span = true;
                tuning.b_prediction.temporal_8x8 = true;
                tuning.b_prediction.spatial_probe_percent = Some(90);
            }
            tuning.contrast_aq = qp == 34;
            tuning.motion.satd_refinement = (qp == 34).then_some(0);
            tuning.motion.subpartition_cost = Some(1);
            if qp == 30 {
                tuning.inter8_rate = 16;
                tuning.inter4_trellis = true;
            } else if qp == 31 {
                tuning.inter8_rate = 19;
                tuning.inter4_trellis = true;
                tuning.local_trellis = true;
                tuning.game_detail = true;
                tuning.b_prediction.temporal_direct_min_qp = Some(0);
                tuning.b_prediction.intra8x8 = true;
                tuning.b_prediction.deblock = true;
            } else if qp == 32 {
                let mut probe = wmedia_h264_enc::tuning::IntraProbe::default();
                probe.change_percent = 0;
                tuning.motion.intra_probe = Some(probe);
                tuning.motion.scroll = Some(Default::default());
            } else if matches!(qp, 34..=36) {
                let mut probe = wmedia_h264_enc::tuning::IntraProbe::default();
                probe.change_percent = 0;
                probe.rdo = true;
                tuning.motion.intra_probe = Some(probe);
            }
            enc.change(|c| c.search = tuning).unwrap();
        }
        if references == Two && limit > 0 {
            let mut t = enc.config().search;
            t.b_dependency_strength = 32;
            t.qp.disposable_b = 6;
            t.qp.outer_b_delta = 4;
            t.motion.zero_penalty = 3;
            t.b_prediction.non_direct = 4;
            enc.change(|c| c.search = t).unwrap();
        }
        let mut pool = FramePool::new(size(w, h), depth + 1).unwrap();
        let mut stream = Vec::new();
        let mut decoded = vec![Vec::new(); frames];
        let mut outputs = 0;
        let mut reordered = 0;
        let mut max_lead = 0;
        for n in 0..frames + depth {
            if n < frames {
                if n == 134 {
                    enc.request_idr();
                }
                let mut handle = pool.try_acquire().unwrap();
                for i in 0..3 {
                    let (bytes, stride) = handle.plane_mut(i).unwrap();
                    for (y, row) in bytes.chunks_mut(stride).enumerate() {
                        for (x, v) in row.iter_mut().enumerate() {
                            *v = if n < 5 {
                                128
                            } else {
                                ((x * 7 + y * 13 + n * 10 + i * 31) % 192 + 32) as u8
                            };
                        }
                    }
                }
                let mut f = handle.freeze();
                f.pts = Some(Timestamp {
                    ticks: n as i64,
                    time_base: base,
                });
                enc.send(f).unwrap();
            } else {
                enc.finish().unwrap();
            }
            let Output::Ready(packet) = enc.receive().unwrap() else {
                assert!(n < depth);
                continue;
            };
            assert_eq!(
                packet.timing.dts,
                Some(outputs as i64 - i64::from(limit > 0) - i64::from(pyramid))
            );
            let t = packet.timing.pts.unwrap() as usize;
            assert_eq!(packet.flags.random_access, matches!(t, 0 | 5 | 134));
            assert!(decoded[t].is_empty());
            reordered += usize::from(t != outputs);
            max_lead = max_lead.max(t.saturating_sub(outputs));
            outputs += 1;
            stream.extend_from_slice(&packet.data);
            for (plane, width) in enc.reconstruction().unwrap().iter().zip([w, w / 2, w / 2]) {
                for row in plane.data.chunks_exact(plane.stride) {
                    decoded[t].extend_from_slice(&row[..width as usize]);
                }
            }
        }
        assert_eq!(outputs, frames);
        if limit == 0 {
            assert_eq!(reordered, 0);
        } else if mode == recording && tree && limit > 1 {
            assert!(reordered > 0);
            assert!((1..=usize::from(limit)).contains(&max_lead));
        } else {
            assert!(reordered > 100);
            assert_eq!(max_lead, usize::from(limit));
        }
        assert!(matches!(enc.receive(), Ok(Output::End)));
        compare_decode(
            stream,
            &decoded.concat(),
            w as usize,
            h as usize,
            &[qp],
            frames,
        );
    }
}

#[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
#[path = "intra/pipeline.rs"]
mod pipeline;
