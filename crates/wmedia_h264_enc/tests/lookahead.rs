//! Bounded submission, control boundaries and delayed output.
use wmedia_core::{
    Encoder, Frame, FramePool, Output, Session, SubmitError, TimeBase, Timestamp, Video, Yuv420p,
};
use wmedia_h264_enc::{EncodingMode, Error, H264Config, H264Encoder, Profile, RateControl, Tools};

mod common;
use common::{Change, basic, rejected};

fn size() -> Video {
    Video {
        width: 32.try_into().unwrap(),
        height: 18.try_into().unwrap(),
    }
}
fn time() -> TimeBase {
    TimeBase::new(1, 60).unwrap()
}
fn open(mode: EncodingMode, rate: RateControl) -> H264Encoder {
    let mut encoder = H264Encoder::new(
        H264Config {
            keyframe_interval: Some(60),
            ..basic(rate)
        },
        size(),
        time(),
        time(),
    )
    .unwrap();
    assert_eq!(encoder.config().mode, EncodingMode::ZeroLatency);
    encoder.change(|c| c.mode = mode).unwrap();
    encoder
}
fn input(pool: &mut FramePool<Yuv420p>, n: i64, luma: u8) -> Frame<Yuv420p> {
    let mut frame = pool.try_acquire().unwrap();
    frame.plane_mut(0).unwrap().0.fill(luma);
    let mut frame = frame.freeze();
    frame.pts = Some(Timestamp {
        ticks: n,
        time_base: time(),
    });
    frame
}
fn check(encoder: &mut H264Encoder, n: i64, idr: bool) -> usize {
    let Output::Ready(packet) = encoder.receive().unwrap() else {
        panic!()
    };
    assert_eq!(packet.timing.pts, Some(n));
    assert_eq!(packet.timing.dts, Some(n));
    assert_eq!(packet.flags.random_access, idr);
    packet.data.len()
}

#[test]
fn recording_weights_follow_mode_and_reference_layout() {
    let mut e = H264Encoder::new(
        H264Config {
            profile: Profile::High,
            keyframe_interval: Some(30),
            ..basic(RateControl::Crf(25))
        },
        size(),
        time(),
        time(),
    )
    .unwrap();
    e.select(EncodingMode::Live).unwrap();
    e.change(|c| c.b_frames = 1).unwrap();
    let live = e.stream().clone();
    e.select(EncodingMode::Recording).unwrap();
    let flat = e.stream().clone();
    assert_ne!(live.codec.init_data, flat.codec.init_data);
    e.change(|c| c.b_frames = 3).unwrap();
    e.change(|c| c.b_pyramid = true).unwrap();
    assert_ne!(e.stream().codec.init_data, flat.codec.init_data);
    e.change(|c| c.b_pyramid = false).unwrap();
    assert_eq!(e.stream().codec.init_data, flat.codec.init_data);
    e.reset().unwrap();
    assert_eq!(e.stream().codec.init_data, flat.codec.init_data);
    e.select(EncodingMode::Live).unwrap();
    assert_eq!(e.stream().codec.init_data, live.codec.init_data);
}

#[test]
fn game_detail_requires_local_trellis_and_recording_rdo() {
    let tools = Tools {
        spatial_aq: true,
        mode_decision: true,
        subpixel: true,
        ..Default::default()
    };
    for mode in [EncodingMode::Live, EncodingMode::Recording] {
        let mut enc = H264Encoder::new(
            H264Config {
                profile: Profile::High,
                keyframe_interval: Some(60),
                tools,
                ..basic(RateControl::Crf(27))
            },
            size(),
            time(),
            time(),
        )
        .unwrap();
        enc.change(|c| c.mode = mode).unwrap();
        let original = enc.config().search;
        let mut policy = original;
        policy.inter8_rate = 19;
        policy.game_detail = true;
        policy.local_trellis = true;
        assert!(enc.change(|c| c.search = policy).is_err());
        enc.change(|c| c.tools.rdo = true).unwrap();
        policy.local_trellis = false;
        assert!(enc.change(|c| c.search = policy).is_err());
        assert_eq!(enc.config().search, original);
        policy.local_trellis = true;
        assert_eq!(
            enc.change(|c| c.search = policy).is_ok(),
            mode == EncodingMode::Recording
        );
    }
}

#[test]
fn queued_controls_survive_full_and_do_not_rewrite_earlier_frames() {
    for mode in [EncodingMode::Live, EncodingMode::Recording] {
        let mut enc = open(
            mode,
            RateControl::Cbr {
                bitrate: 480_000,
                vbv_size: 480_000,
            },
        );
        let depth = mode.lookahead();
        let mut pool = FramePool::new(size(), depth + 2).unwrap();
        for n in 0..=depth {
            enc.send(input(&mut pool, n as i64, 100)).unwrap();
            assert_eq!(enc.in_flight(), n + 1);
            if n < depth {
                assert!(matches!(enc.receive(), Ok(Output::NeedInput)));
            }
        }
        enc.request_idr();
        enc.set_bitrate(240_000).unwrap();
        assert!(enc.set_bitrate(0).is_err());
        assert!(enc.select(EncodingMode::ZeroLatency).is_err());
        let last = depth as i64 + 1;
        let Err(SubmitError::Full(retry)) = enc.send(input(&mut pool, last, 100)) else {
            panic!()
        };
        assert_eq!(check(&mut enc, 0, true), 1000);
        enc.send(retry).unwrap();
        enc.finish().unwrap();
        enc.finish().unwrap();
        assert!(matches!(
            enc.send(input(&mut pool, 99, 0)),
            Err(SubmitError::Finished(_))
        ));
        for i in 1..last {
            assert_eq!(check(&mut enc, i, false), 1000);
        }
        assert_eq!(check(&mut enc, last, true), 500);
        assert_eq!(enc.in_flight(), 0);
        assert!(matches!(enc.receive(), Ok(Output::End)));
        enc.reset().unwrap();
        enc.select(EncodingMode::ZeroLatency).unwrap();
        enc.send(input(&mut pool, 100, 60)).unwrap();
        assert_eq!(check(&mut enc, 100, true), 500);
    }
}

#[test]
fn short_tail_distinguishes_flash_from_cut_and_preserves_cqp() {
    let mut enc = open(EncodingMode::Live, RateControl::Cqp(24));
    let mut pool = FramePool::new(size(), 6).unwrap();
    for (n, value) in [10, 10, 235, 10, 150, 150].into_iter().enumerate() {
        enc.send(input(&mut pool, n as i64, value)).unwrap();
    }
    enc.finish().unwrap();
    for n in 0..6 {
        check(&mut enc, n, n == 0 || n == 4);
        assert_eq!(enc.last_qp(), Some(24));
    }
    assert!(matches!(enc.receive(), Ok(Output::End)));
}

#[test]
fn reset_releases_frames_and_clears_pending_control_and_errors() {
    let mut enc = open(
        EncodingMode::Live,
        RateControl::Abr {
            bitrate: 2880,
            vbv_size: 48,
        },
    );
    let mut pool = FramePool::new(size(), 1).unwrap();
    enc.send(input(&mut pool, 0, 123)).unwrap();
    assert!(pool.try_acquire().is_none());
    enc.finish().unwrap();
    for _ in 0..2 {
        assert!(matches!(enc.receive(), Err(Error::BufferExceeded)));
    }
    assert_eq!(enc.in_flight(), 1);
    enc.reset().unwrap();
    assert!(pool.try_acquire().is_some());
    assert!(matches!(enc.receive(), Ok(Output::NeedInput)));
    enc.finish().unwrap();
    assert!(matches!(enc.receive(), Ok(Output::End)));
}

#[test]
fn longer_reuse_protects_the_anchor() {
    let mut qps = Vec::new();
    for mode in [
        EncodingMode::ZeroLatency,
        EncodingMode::Live,
        EncodingMode::Recording,
    ] {
        let mut enc = open(mode, RateControl::Crf(28));
        let mut pool = FramePool::new(size(), 1).unwrap();
        let frame = input(&mut pool, 0, 128);
        for _ in 0..=mode.lookahead() {
            enc.send(frame.clone()).unwrap();
        }
        check(&mut enc, 0, true);
        qps.push(enc.last_qp().unwrap());
    }
    assert_eq!(qps, [24, 23, 22]);
}

#[test]
fn flash_does_not_displace_reference_or_consume_forced_idr() {
    for force in [false, true] {
        let mut enc = open(EncodingMode::Live, RateControl::Cqp(24));
        let mut pool = FramePool::new(size(), 3).unwrap();
        enc.send(input(&mut pool, 0, 80)).unwrap();
        if force {
            enc.request_idr();
        }
        enc.send(input(&mut pool, 1, 235)).unwrap();
        enc.send(input(&mut pool, 2, 80)).unwrap();
        enc.finish().unwrap();
        check(&mut enc, 0, true);
        let Output::Ready(packet) = enc.receive().unwrap() else {
            panic!()
        };
        let units = wmedia_h264::nal::split_annex_b(&packet.data).unwrap();
        assert_eq!(packet.flags.random_access, force);
        assert_eq!(units.last().unwrap()[0], if force { 0x65 } else { 0x01 });
        assert!(enc.reconstruction().unwrap()[0].data[0] > 180);
        check(&mut enc, 2, force);
        assert!(enc.reconstruction().unwrap()[0].data[0] < 100);
    }
}

#[test]
fn reordered_controls_and_irregular_decode_clock() {
    let mut baseline = open(EncodingMode::Live, RateControl::Cqp(24));
    assert!(baseline.change(|c| c.b_frames = 1).is_err());
    let mut enc = H264Encoder::new(
        H264Config {
            profile: Profile::High,
            keyframe_interval: Some(5),
            ..basic(RateControl::Abr {
                bitrate: 480000,
                vbv_size: 480000,
            })
        },
        size(),
        time(),
        time(),
    )
    .unwrap();
    let original = enc.stream().clone();
    assert!(enc.change(|c| c.b_frames = 1).is_err());
    enc.select(EncodingMode::Recording).unwrap();
    enc.change(|c| c.b_frames = 1).unwrap();
    assert_ne!(*enc.stream(), original);
    let mut pool = FramePool::new(size(), 13).unwrap();
    assert!(matches!(
        enc.send(pool.try_acquire().unwrap().freeze()),
        Err(SubmitError::Failed(_, Error::Timestamp))
    ));
    assert!(enc.send(input(&mut pool, i64::MIN, 100)).is_err());
    for (i, n) in [0, 1, 3, 4, 7, 8, 9, 10, 12, 14, 17, 20]
        .into_iter()
        .enumerate()
    {
        if n == 7 {
            enc.request_idr();
        }
        if n == 9 {
            enc.set_bitrate(420000).unwrap();
        }
        enc.send(input(&mut pool, n, 20 + 10 * i as u8)).unwrap();
        assert!(enc.send(input(&mut pool, n, 100)).is_err());
    }
    assert!(enc.change(|c| c.b_frames = 0).is_err());
    enc.finish().unwrap();
    for (pts, dts) in [0, 3, 1, 4, 7, 8, 9, 12, 10, 14, 20, 17]
        .into_iter()
        .zip([-1, 0, 1, 3, 4, 7, 8, 9, 10, 12, 14, 17])
    {
        let Output::Ready(p) = enc.receive().unwrap() else {
            panic!()
        };
        assert_eq!((p.timing.pts, p.timing.dts), (Some(pts), Some(dts)));
        assert_eq!(p.flags.random_access, matches!(pts, 0 | 7 | 14));
    }
    assert!(matches!(enc.receive(), Ok(Output::End)));
    enc.reset().unwrap();
    enc.select(EncodingMode::ZeroLatency).unwrap();
    assert_eq!(*enc.stream(), original);
    enc.send(input(&mut pool, 0, 100)).unwrap();
    check(&mut enc, 0, true);
}

#[test]
fn reset_discards_pending_b_and_rejects_unrepresentable_clock() {
    let open = |clock| {
        H264Encoder::new(
            H264Config {
                profile: Profile::High,
                keyframe_interval: Some(8),
                ..basic(RateControl::Cqp(26))
            },
            size(),
            time(),
            clock,
        )
        .unwrap()
    };
    let mut coarse = open(TimeBase::new(1, 1).unwrap());
    coarse.select(EncodingMode::Live).unwrap();
    let before = coarse.stream().clone();
    assert_eq!(
        rejected(coarse.change(|c| c.b_frames = 1)),
        "packet time base"
    );
    assert_eq!(before, *coarse.stream());
    let mut enc = open(time());
    enc.select(EncodingMode::Live).unwrap();
    enc.change(|c| c.b_frames = 1).unwrap();
    let mut pool = FramePool::new(size(), 3).unwrap();
    for n in 0..3 {
        enc.send(input(&mut pool, n, 80 + 12 * n as u8)).unwrap();
    }
    enc.finish().unwrap();
    for t in [0, 2] {
        let Output::Ready(p) = enc.receive().unwrap() else {
            panic!()
        };
        assert_eq!(p.timing.pts, Some(t));
    }
    assert_eq!(enc.in_flight(), 1);
    enc.reset().unwrap();
    assert_eq!(enc.in_flight(), 0);
    assert!(matches!(enc.receive(), Ok(Output::NeedInput)));
    for n in 0..3 {
        enc.send(input(&mut pool, n, 110)).unwrap();
    }
    enc.finish().unwrap();
    // A repeated frame should stay adjacent even with B support enabled.
    for t in 0..3 {
        let Output::Ready(p) = enc.receive().unwrap() else {
            panic!()
        };
        assert_eq!((p.timing.pts, p.timing.dts), (Some(t), Some(t - 1)));
        assert_eq!(p.flags.random_access, t == 0);
    }
    assert!(matches!(enc.receive(), Ok(Output::End)));
}

// Textured inputs with an unaligned last row exercise both AQ stages.
fn textured(pool: &mut FramePool<Yuv420p>, level: u8) -> Frame<Yuv420p> {
    let mut frame = pool.try_acquire().unwrap();
    let (data, stride) = frame.plane_mut(0).unwrap();
    for (y, row) in data.chunks_mut(stride).enumerate() {
        for (x, p) in row.iter_mut().enumerate() {
            *p = level + ((x * 11 + y * 7 + x * y) % 80) as u8;
        }
    }
    frame.freeze()
}

fn adaptive(rate: RateControl, interval: u32) -> H264Encoder {
    let tools = Tools {
        spatial_aq: true,
        ..Default::default()
    };
    H264Encoder::new(
        H264Config {
            keyframe_interval: Some(interval),
            tools,
            ..basic(rate)
        },
        size(),
        time(),
        time(),
    )
    .unwrap()
}

#[test]
fn temporal_aq_is_opt_in_and_scoped_to_buffered_adaptive_sessions() {
    let rate = RateControl::Crf(32);
    let mut enc = adaptive(rate, 60);
    assert!(enc.change(|c| c.tools.temporal_aq = true).is_err());
    assert!(
        open(EncodingMode::Live, rate)
            .change(|c| c.tools.temporal_aq = true)
            .is_err()
    );
    let mut fixed = adaptive(RateControl::Cqp(32), 60);
    fixed.select(EncodingMode::Live).unwrap();
    assert!(fixed.change(|c| c.tools.temporal_aq = true).is_err());

    let mut pool = FramePool::new(size(), 1).unwrap();
    let frame = textured(&mut pool, 40);
    let run = |enc: &mut H264Encoder| {
        for _ in 0..=enc.config().mode.lookahead() {
            enc.send(frame.clone()).unwrap();
        }
        assert!(matches!(enc.send(frame.clone()), Err(SubmitError::Full(_))));
        assert!(enc.change(|c| c.tools.temporal_aq ^= true).is_err());
        let Output::Ready(first) = enc.receive().unwrap() else {
            panic!()
        };
        enc.finish().unwrap();
        for _ in 0..enc.config().mode.lookahead() {
            assert!(matches!(enc.receive(), Ok(Output::Ready(_))));
        }
        assert!(matches!(enc.receive(), Ok(Output::End)));
        assert!(enc.change(|c| c.tools.temporal_aq ^= true).is_err());
        enc.reset().unwrap();
        first.data
    };
    for mode in [EncodingMode::Live, EncodingMode::Recording] {
        enc.select(mode).unwrap();
        let control = run(&mut enc);
        enc.change(|c| c.tools.temporal_aq = true).unwrap();
        let enabled = run(&mut enc);
        assert_ne!(enabled, control);
        assert_eq!(run(&mut enc), enabled);
        enc.select(mode).unwrap();
        assert_eq!(run(&mut enc), control);
    }
}

#[test]
fn logarithmic_tree_is_opt_in_and_scoped_to_buffered_aq() {
    use wmedia_h264_enc::tuning::TemporalModel;
    let mut pool = FramePool::new(size(), 1).unwrap();
    let frame = textured(&mut pool, 40);
    let run = |tree, model, rate| {
        let mut enc = adaptive(rate, 60);
        enc.change(|c| c.mode = EncodingMode::Recording).unwrap();
        enc.change(|c| c.tools.temporal_aq = tree).unwrap();
        let mut tuning = enc.config().search;
        assert_eq!(tuning.temporal_model, TemporalModel::Thresholds);
        tuning.temporal_model = model;
        enc.change(|c| c.search = tuning).unwrap();
        let once = |e: &mut H264Encoder| {
            let mut packets = Vec::new();
            for _ in 0..=e.config().mode.lookahead() {
                e.send(frame.clone()).unwrap();
            }
            e.finish().unwrap();
            while let Output::Ready(p) = e.receive().unwrap() {
                packets.push(p.data);
            }
            assert_eq!(packets.len(), 41);
            e.reset().unwrap();
            packets
        };
        let data = once(&mut enc);
        assert_eq!(data, once(&mut enc));
        data
    };
    let normal = TemporalModel::Thresholds;
    let log = TemporalModel::Logarithmic;
    let crf = RateControl::Crf(32);
    assert_eq!(run(false, normal, crf), run(false, log, crf));
    assert_ne!(run(true, normal, crf), run(true, log, crf));
    for q in [0, 51] {
        run(true, log, RateControl::Crf(q));
    }
}

#[test]
fn temporal_aq_stops_at_control_boundaries_and_cuts() {
    use wmedia_h264_enc::tuning::TemporalModel;
    for model in [TemporalModel::Thresholds, TemporalModel::Logarithmic] {
        let mut pool = FramePool::new(size(), 2).unwrap();
        let frame = textured(&mut pool, 16);
        let bright = textured(&mut pool, 144);
        let first = |interval, force, drop_rate, future: Option<&Frame<Yuv420p>>| {
            let mut enc = adaptive(
                RateControl::Abr {
                    bitrate: 48000,
                    vbv_size: 48000,
                },
                interval,
            );
            enc.change(|c| c.mode = EncodingMode::Live).unwrap();
            enc.change(|c| c.tools.temporal_aq = true).unwrap();
            let mut policy = enc.config().search;
            policy.temporal_model = model;
            enc.change(|c| c.search = policy).unwrap();
            enc.send(frame.clone()).unwrap();
            if force {
                enc.request_idr();
            }
            if drop_rate {
                enc.set_bitrate(24000).unwrap();
            }
            if let Some(next) = future {
                for _ in 0..8 {
                    enc.send(next.clone()).unwrap();
                }
            }
            enc.finish().unwrap();
            let Output::Ready(packet) = enc.receive().unwrap() else {
                panic!()
            };
            packet.data
        };
        let lone = first(60, false, false, None);
        assert_ne!(lone, first(60, false, false, Some(&frame)));
        assert_eq!(lone, first(60, true, false, Some(&frame)));
        assert_eq!(lone, first(60, false, true, Some(&frame)));
        assert_eq!(lone, first(60, false, false, Some(&bright)));
        assert_eq!(lone, first(1, false, false, Some(&frame)));
    }
}

#[test]
fn temporal_aq_vbv_failure_keeps_the_batch_until_reset() {
    use wmedia_h264_enc::tuning::TemporalModel;
    for model in [TemporalModel::Thresholds, TemporalModel::Logarithmic] {
        let mut enc = adaptive(
            RateControl::Abr {
                bitrate: 2880,
                vbv_size: 48,
            },
            60,
        );
        enc.change(|c| c.mode = EncodingMode::Live).unwrap();
        enc.change(|c| c.tools.temporal_aq = true).unwrap();
        let mut policy = enc.config().search;
        policy.temporal_model = model;
        enc.change(|c| c.search = policy).unwrap();
        let mut pool = FramePool::new(size(), 1).unwrap();
        let frame = textured(&mut pool, 40);
        for _ in 0..11 {
            enc.send(frame.clone()).unwrap();
        }
        for _ in 0..2 {
            assert!(matches!(enc.receive(), Err(Error::BufferExceeded)));
            assert_eq!(enc.in_flight(), 11);
            assert_eq!(enc.last_qp(), None);
        }
        enc.reset().unwrap();
        assert_eq!(enc.in_flight(), 0);
    }
}

#[test]
fn spatial_probe_can_win_a_p_trial_with_the_regular_intra_search_pruned() {
    use wmedia_h264_enc::tuning::IntraProbe;
    let run = |enabled: bool| {
        let mut enc = H264Encoder::new(
            H264Config {
                profile: Profile::High,
                keyframe_interval: Some(60),
                tools: Tools {
                    mode_decision: true,
                    ..Default::default()
                },
                ..basic(RateControl::Cqp(28))
            },
            size(),
            time(),
            time(),
        )
        .unwrap();
        enc.change(|c| c.mode = EncodingMode::Live).unwrap();
        enc.change(|c| c.tools.rdo = true).unwrap();
        let mut policy = enc.config().search;
        policy.motion.intra_threshold = u16::MAX;
        let mut probe = IntraProbe::default();
        probe.change_percent = 0;
        probe.rdo = true;
        policy.motion.intra_probe = enabled.then_some(probe);
        enc.change(|c| c.search = policy).unwrap();
        let mut pool = FramePool::new(size(), 2).unwrap();
        // In the second picture the DC prediction equals the source,
        // even at the cropped bottom edge. Motion leaves a DC residual.
        enc.send(input(&mut pool, 0, 112)).unwrap();
        enc.send(input(&mut pool, 1, 128)).unwrap();
        enc.finish().unwrap();
        let lengths = [check(&mut enc, 0, true), check(&mut enc, 1, false)];
        #[cfg(feature = "residual-stats")]
        assert_eq!(enc.picture_stats().unwrap().intra > 0, enabled);
        lengths
    };
    let baseline = run(false);
    let compared = run(true);
    assert_eq!(baseline[0], compared[0]);
    assert!(compared[1] < baseline[1]);
}

#[test]
fn rdo_requires_buffered_high_mode_decision_and_survives_reset() {
    let create = |mode_decision| {
        H264Encoder::new(
            H264Config {
                profile: Profile::High,
                keyframe_interval: Some(60),
                tools: Tools {
                    mode_decision,
                    ..Default::default()
                },
                ..basic(RateControl::Cqp(29))
            },
            size(),
            time(),
            time(),
        )
        .unwrap()
    };
    let mut disabled = create(false);
    disabled.select(EncodingMode::Recording).unwrap();
    assert!(disabled.change(|c| c.tools.rdo = true).is_err());
    assert!(
        disabled
            .change(|c| c.tools.directional_intra = true)
            .is_err()
    );
    let mut enc = create(true);
    // High profile now permits RDO and directional intra in ZeroLatency too.
    assert!(enc.change(|c| c.tools.rdo = true).is_ok());
    assert!(enc.change(|c| c.tools.directional_intra = true).is_ok());
    enc.change(|c| {
        c.tools.rdo = false;
        c.tools.directional_intra = false;
    })
    .unwrap();
    let mut pool = FramePool::new(size(), 1).unwrap();
    let input = textured(&mut pool, 40);
    let run = |e: &mut H264Encoder| {
        e.send(input.clone()).unwrap();
        assert!(e.change(|c| c.tools.rdo ^= true).is_err());
        assert!(e.change(|c| c.tools.directional_intra ^= true).is_err());
        e.finish().unwrap();
        let Output::Ready(first) = e.receive().unwrap() else {
            panic!()
        };
        assert!(matches!(e.receive(), Ok(Output::End)));
        e.reset().unwrap();
        first.data
    };
    for mode in [EncodingMode::Live, EncodingMode::Recording] {
        enc.select(mode).unwrap();
        let control = run(&mut enc);
        enc.change(|c| c.tools.rdo = true).unwrap();
        let enabled = run(&mut enc);
        assert_eq!(enabled, run(&mut enc));
        enc.change(|c| c.tools.directional_intra = true).unwrap();
        let directions = run(&mut enc);
        assert_eq!(directions, run(&mut enc));
        let mut tuning = enc.config().search;
        assert!(!tuning.intra_trellis);
        tuning.intra_trellis = true;
        enc.change(|c| c.search = tuning).unwrap();
        let priced = run(&mut enc);
        assert_ne!(directions, priced);
        assert_eq!(priced, run(&mut enc));
        tuning.intra_trellis = false;
        enc.change(|c| c.search = tuning).unwrap();
        assert_eq!(directions, run(&mut enc));
        enc.select(mode).unwrap();
        assert_eq!(control, run(&mut enc));
    }
}

#[test]
fn inter4_search_is_bit_exact_and_limited_to_recording_rdo() {
    use wmedia_h264_enc::tuning::Inter4Rdo;
    let mut pool = FramePool::new(size(), 8).unwrap();
    let mut seed = 17_u32;
    let frames: Vec<_> = (0..8)
        .map(|_| {
            let mut frame = pool.try_acquire().unwrap();
            let (pixels, stride) = frame.plane_mut(0).unwrap();
            for (y, row) in pixels.chunks_mut(stride).enumerate() {
                for (x, v) in row.iter_mut().enumerate() {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    *v = 20 + ((x * 11 + y * 7 + x * y) % 160) as u8 + (seed >> 27) as u8;
                }
            }
            frame.freeze()
        })
        .collect();
    let encode = |mode, rdo, qp, search| {
        let mut enc = H264Encoder::new(
            H264Config {
                profile: Profile::High,
                keyframe_interval: Some(60),
                tools: Tools {
                    mode_decision: true,
                    ..Default::default()
                },
                ..basic(RateControl::Cqp(qp))
            },
            size(),
            time(),
            time(),
        )
        .unwrap();
        enc.change(|c| c.mode = mode).unwrap();
        enc.change(|c| c.tools.rdo = rdo).unwrap();
        let mut tuning = enc.config().search;
        assert_eq!(tuning.inter4_rdo, Inter4Rdo::Off);
        tuning.inter4_rdo = search;
        enc.change(|c| c.search = tuning).unwrap();
        for frame in &frames {
            enc.send(frame.clone()).unwrap();
        }
        enc.finish().unwrap();
        frames
            .iter()
            .map(|_| {
                let Output::Ready(packet) = enc.receive().unwrap() else {
                    panic!()
                };
                packet.data
            })
            .collect::<Vec<_>>()
    };
    for (mode, rdo, qp) in [
        (EncodingMode::Live, true, 27),
        (EncodingMode::Recording, false, 27),
        (EncodingMode::Recording, true, 11),
        (EncodingMode::Recording, true, 27),
    ] {
        let off = encode(mode, rdo, qp, Inter4Rdo::Off);
        let full = encode(mode, rdo, qp, Inter4Rdo::Full);
        assert_eq!(full, encode(mode, rdo, qp, Inter4Rdo::Incremental));
        assert_eq!(
            off != full,
            mode == EncodingMode::Recording && rdo && qp >= 12
        );
    }
}

#[test]
fn midpoint_discount_only_changes_live_abr_b_pictures() {
    let run = |mode, rate, enabled| {
        let mut enc = H264Encoder::new(
            H264Config {
                profile: Profile::High,
                keyframe_interval: Some(30),
                tools: Tools {
                    mode_decision: true,
                    ..Default::default()
                },
                ..basic(rate)
            },
            size(),
            time(),
            time(),
        )
        .unwrap();
        enc.change(|c| c.mode = mode).unwrap();
        enc.change(|c| c.tools.rdo = true).unwrap();
        enc.change(|c| c.b_frames = 1).unwrap();
        let mut policy = enc.config().search;
        policy.b_prediction.live_midpoint = enabled;
        enc.change(|c| c.search = policy).unwrap();
        let mut pool = FramePool::new(size(), 3).unwrap();
        for i in 0..3 {
            enc.send(input(&mut pool, i, 40 + 10 * i as u8)).unwrap();
        }
        enc.finish().unwrap();
        [0, 2, 1].map(|pts| {
            let Output::Ready(packet) = enc.receive().unwrap() else {
                panic!()
            };
            assert_eq!(packet.timing.pts, Some(pts));
            enc.last_qp().unwrap()
        })
    };
    let abr = RateControl::Abr {
        bitrate: 480000,
        vbv_size: 480000,
    };
    for (mode, rate) in [
        (EncodingMode::Live, abr),
        (EncodingMode::Recording, abr),
        (EncodingMode::Live, RateControl::Cqp(22)),
        (EncodingMode::Live, RateControl::Crf(22)),
    ] {
        let mut expected = run(mode, rate, false);
        if mode == EncodingMode::Live && matches!(rate, RateControl::Abr { .. }) {
            expected[2] -= 4;
        }
        assert_eq!(run(mode, rate, true), expected);
    }
}

#[test]
fn longer_b_groups_preserve_decode_slots_and_stop_before_controls() {
    let mut enc = H264Encoder::new(
        H264Config {
            profile: Profile::High,
            keyframe_interval: Some(30),
            ..basic(RateControl::Abr {
                bitrate: 480000,
                vbv_size: 480000,
            })
        },
        size(),
        time(),
        time(),
    )
    .unwrap();
    assert!(enc.change(|c| c.b_frames = 3).is_err());
    enc.change(|c| c.mode = EncodingMode::Recording).unwrap();
    enc.change(|c| c.b_frames = 3).unwrap();
    assert!(enc.change(|c| c.b_frames = 4).is_err());
    let mut pool = FramePool::new(size(), 16).unwrap();
    let pts = [0, 1, 3, 6, 10, 15, 21, 28, 36, 45, 55, 66, 78, 91, 105];
    for (i, t) in pts.into_iter().enumerate() {
        if i == 8 {
            enc.request_idr();
        }
        if i == 11 {
            enc.set_bitrate(420000).unwrap();
        }
        enc.send(input(&mut pool, t, 20 + 10 * (i % 4) as u8))
            .unwrap();
    }
    enc.finish().unwrap();
    assert!(enc.change(|c| c.b_frames = 0).is_err());
    for (i, k) in [0, 4, 1, 2, 3, 7, 5, 6, 8, 10, 9, 11, 14, 12, 13]
        .into_iter()
        .enumerate()
    {
        let Output::Ready(packet) = enc.receive().unwrap() else {
            panic!()
        };
        assert_eq!(packet.timing.pts, Some(pts[k]));
        assert_eq!(
            packet.timing.dts,
            Some(if i == 0 { -1 } else { pts[i - 1] })
        );
        assert_eq!(packet.flags.random_access, matches!(k, 0 | 8));
    }
    assert!(matches!(enc.receive(), Ok(Output::End)));
    enc.reset().unwrap();
    for i in 0..5 {
        enc.send(input(&mut pool, i, 40 + 10 * (i % 4) as u8))
            .unwrap();
    }
    enc.finish().unwrap();
    assert!(matches!(enc.receive(), Ok(Output::Ready(_))));
    let Output::Ready(anchor) = enc.receive().unwrap() else {
        panic!()
    };
    assert_eq!(anchor.timing.pts, Some(4));
    enc.reset().unwrap();
    assert_eq!(enc.in_flight(), 0);
    enc.change(|c| c.b_frames = 0).unwrap();
}

#[test]
fn sparse_groups_bridge_small_updates_and_respect_forced_boundaries() {
    let order = |sparse, update, forced| {
        let mut enc = H264Encoder::new(
            H264Config {
                profile: Profile::High,
                keyframe_interval: Some(30),
                tools: Tools {
                    subpixel: true,
                    mode_decision: true,
                    spatial_aq: true,
                    ..Default::default()
                },
                ..basic(RateControl::Crf(26))
            },
            size(),
            time(),
            time(),
        )
        .unwrap();
        enc.change(|c| c.mode = EncodingMode::Recording).unwrap();
        enc.change(|c| c.tools.rdo = true).unwrap();
        enc.change(|c| c.tools.temporal_aq = true).unwrap();
        enc.change(|c| c.b_frames = 3).unwrap();
        enc.change(|c| c.b_pyramid = true).unwrap();
        let mut tuning = enc.config().search;
        tuning.groups.full_span = true;
        tuning.groups.sparse_groups = sparse;
        enc.change(|c| c.search = tuning).unwrap();
        let mut pool = FramePool::new(size(), 5).unwrap();
        for i in 0..5 {
            if forced && i == 3 {
                enc.request_idr();
            }
            let mut f = pool.try_acquire().unwrap();
            let (data, stride) = f.plane_mut(0).unwrap();
            for y in 0..18 {
                for x in 0..32 {
                    // The only change covers one quarter of one macroblock.
                    let patch = update && (2..4).contains(&i) && x < 8 && y < 8;
                    data[y * stride + x] = if x % 8 < 4 { 60 } else { 120 } + 2 * u8::from(patch);
                }
            }
            f.plane_mut(1).unwrap().0.fill(128);
            f.plane_mut(2).unwrap().0.fill(128);
            let mut f = f.freeze();
            f.pts = Some(Timestamp {
                ticks: i,
                time_base: time(),
            });
            enc.send(f).unwrap();
        }
        enc.finish().unwrap();
        let mut order = Vec::new();
        for _ in 0..5 {
            let Output::Ready(packet) = enc.receive().unwrap() else {
                panic!()
            };
            let t = packet.timing.pts.unwrap();
            assert_eq!(packet.flags.random_access, t == 0 || forced && t == 3);
            order.push(t);
        }
        assert!(matches!(enc.receive().unwrap(), Output::End));
        order
    };
    assert_eq!(order(false, true, false), [0, 1, 2, 3, 4]);
    assert_eq!(order(true, false, false), [0, 1, 2, 3, 4]);
    assert_eq!(order(true, true, false), [0, 4, 2, 1, 3]);
    assert_eq!(order(true, true, true), [0, 2, 1, 3, 4]);
}

#[test]
fn small_motion_pairing_respects_mode_rate_control_and_rdo() {
    let next = |mode, rate, rdo, [initial, change]: [u8; 2]| {
        let mut enc = H264Encoder::new(
            H264Config {
                profile: Profile::High,
                keyframe_interval: Some(30),
                tools: Tools {
                    mode_decision: true,
                    ..Default::default()
                },
                ..basic(rate)
            },
            size(),
            time(),
            time(),
        )
        .unwrap();
        enc.change(|c| c.mode = mode).unwrap();
        enc.change(|c| c.tools.rdo = rdo).unwrap();
        enc.change(|c| c.b_frames = 1).unwrap();
        let mut pool = FramePool::new(size(), 3).unwrap();
        for (i, value) in [40, 40 + initial, 40 + initial + change]
            .into_iter()
            .enumerate()
        {
            enc.send(input(&mut pool, i as i64, value)).unwrap();
        }
        enc.finish().unwrap();
        let Output::Ready(first) = enc.receive().unwrap() else {
            panic!()
        };
        assert_eq!(first.timing.dts, Some(-1));
        let Output::Ready(p) = enc.receive().unwrap() else {
            panic!()
        };
        p.timing.pts.unwrap()
    };
    let abr = RateControl::Abr {
        bitrate: 480000,
        vbv_size: 480000,
    };
    assert_eq!(next(EncodingMode::Live, abr, true, [3, 3]), 1);
    assert_eq!(next(EncodingMode::Live, abr, true, [12, 3]), 2);
    assert_eq!(next(EncodingMode::Live, abr, false, [12, 3]), 1);
    assert_eq!(next(EncodingMode::Live, abr, true, [12, 1]), 1);
    assert_eq!(next(EncodingMode::Live, abr, false, [3, 3]), 1);
    assert_eq!(next(EncodingMode::Live, abr, true, [1, 1]), 1);
    let crf = RateControl::Crf(27);
    assert_eq!(next(EncodingMode::Recording, crf, true, [3, 3]), 2);
    assert_eq!(next(EncodingMode::Recording, crf, true, [1, 1]), 1);
    assert_eq!(next(EncodingMode::Recording, crf, false, [3, 3]), 1);
    assert_eq!(next(EncodingMode::Live, crf, true, [3, 3]), 1);
    assert_eq!(
        next(
            EncodingMode::Recording,
            RateControl::Abr {
                bitrate: 480000,
                vbv_size: 480000
            },
            true,
            [3, 3]
        ),
        1
    );
}

#[test]
fn repeated_pictures_keep_the_anchor_only_inside_a_confirmed_cadence() {
    for (enabled, cut) in [(true, false), (false, false), (true, true)] {
        let mut enc = H264Encoder::new(
            H264Config {
                profile: Profile::High,
                keyframe_interval: Some(60),
                tools: Tools {
                    mode_decision: true,
                    ..Default::default()
                },
                ..basic(RateControl::Crf(27))
            },
            size(),
            time(),
            time(),
        )
        .unwrap();
        enc.change(|c| c.mode = EncodingMode::Recording).unwrap();
        enc.change(|c| c.tools.rdo = true).unwrap();
        enc.change(|c| c.b_frames = 1).unwrap();
        let mut tuning = enc.config().search;
        if enabled {
            tuning.disposable_repeat = Some(Default::default());
        }
        enc.change(|c| c.search = tuning).unwrap();
        let mut pool = FramePool::new(size(), 6).unwrap();
        for (i, y) in [40, 40, 52, 52, 64, 64].into_iter().enumerate() {
            if i == 4 && cut {
                enc.request_idr();
            }
            enc.send(input(&mut pool, i as i64, y)).unwrap();
        }
        enc.finish().unwrap();
        for i in 0..6 {
            let Output::Ready(packet) = enc.receive().unwrap() else {
                panic!()
            };
            assert_eq!(packet.timing.pts, Some(i));
            assert_eq!(packet.flags.random_access, i == 0 || (cut && i == 4));
            let nals = wmedia_h264::nal::split_annex_b(&packet.data).unwrap();
            let disposable = i == 1 && enabled && !cut;
            assert_eq!(nals.last().unwrap()[0] & 0x60 == 0, disposable);
            if i == 1 {
                assert_eq!(enc.last_qp(), Some(if disposable { 34 } else { 25 }));
            }
        }
        assert!(matches!(enc.receive(), Ok(Output::End)));
    }
}

#[test]
fn recording_prices_moving_anchors_and_restarts_on_forced_idr() {
    let mut encoder = H264Encoder::new(
        H264Config {
            profile: Profile::High,
            keyframe_interval: Some(60),
            tools: Tools {
                mode_decision: true,
                ..Default::default()
            },
            ..basic(RateControl::Crf(27))
        },
        size(),
        time(),
        time(),
    )
    .unwrap();
    encoder
        .change(|c| c.mode = EncodingMode::Recording)
        .unwrap();
    encoder.change(|c| c.tools.rdo = true).unwrap();
    encoder.change(|c| c.b_frames = 1).unwrap();
    let mut pool = FramePool::new(size(), 8).unwrap();
    for (i, luma) in [40, 52, 64, 76, 88, 100, 103, 106].into_iter().enumerate() {
        if i == 5 {
            encoder.request_idr();
        }
        encoder.send(input(&mut pool, i as i64, luma)).unwrap();
    }
    encoder.finish().unwrap();
    // On a uniform plane CRF 27 gives P QP 25, IDR QP 23.
    for (pts, qp) in [
        (0, 18),
        (2, 29),
        (1, 34),
        (4, 24),
        (3, 34),
        (5, 23),
        (7, 25),
        (6, 34),
    ] {
        let Output::Ready(packet) = encoder.receive().unwrap() else {
            panic!()
        };
        assert_eq!(packet.timing.pts, Some(pts));
        assert_eq!(encoder.last_qp(), Some(qp));
    }
}

#[test]
fn refined_live_policy_only_changes_motion_scoring() {
    use wmedia_h264_enc::SearchTuning;
    let mut expected = SearchTuning::live_balanced();
    for policy in [SearchTuning::default(), expected] {
        assert!(!policy.motion.projected_refinement);
        assert!(!policy.motion.gradient_refinement);
        assert!(!policy.motion.dc_penalty);
    }
    expected.motion.projected_refinement = true;
    expected.motion.gradient_refinement = true;
    expected.motion.dc_penalty = true;
    assert_eq!(SearchTuning::live_refined(), expected);
    let mut e = open(EncodingMode::Live, RateControl::Crf(27));
    e.change(|c| c.search = SearchTuning::live_refined())
        .unwrap();
    assert_eq!(e.effective_motion_tuning(), expected.motion);
}

#[test]
fn tuning_is_atomic_and_does_not_publish_a_new_stream() {
    let mut names = Vec::new();
    let mut e = open(EncodingMode::Live, RateControl::Crf(27));
    let original = e.stream().clone();
    let mut t = e.config().search;
    assert_eq!(t, wmedia_h264_enc::SearchTuning::default());
    let mut balanced = wmedia_h264_enc::SearchTuning::live_balanced();
    balanced.abr.as_mut().unwrap().floor_drop = 52;
    assert!(e.change(|c| c.search = balanced).is_err());
    assert_eq!(e.config().search, t);
    let mut startup = wmedia_h264_enc::tuning::LiveStartup::default();
    startup.max_qp_delta = 52;
    t.live_startup = Some(startup);
    names.push(rejected(e.change(|c| c.search = t)));
    startup.max_qp_delta = 16;
    startup.min_change = 0;
    t.live_startup = Some(startup);
    names.push(rejected(e.change(|c| c.search = t)));
    t.live_startup = Some(Default::default());
    let mut repeat = wmedia_h264_enc::tuning::RepeatFeedback::default();
    repeat.repeat_qp = 52;
    t.repeat_feedback = Some(repeat);
    names.push(rejected(e.change(|c| c.search = t)));
    repeat.repeat_qp = 6;
    repeat.recovery_frames = 0;
    t.repeat_feedback = Some(repeat);
    names.push(rejected(e.change(|c| c.search = t)));
    t.repeat_feedback = Some(Default::default());
    let mut disposable = wmedia_h264_enc::tuning::DisposableRepeat::default();
    disposable.qp_delta = 52;
    t.disposable_repeat = Some(disposable);
    names.push(rejected(e.change(|c| c.search = t)));
    t.disposable_repeat = Some(Default::default());
    let mut skip = wmedia_h264_enc::tuning::VbvSkip::default();
    skip.credit_percent = 0;
    t.vbv_skip = Some(skip);
    names.push(rejected(e.change(|c| c.search = t)));
    skip.credit_percent = 25;
    skip.first_qp = 52;
    t.vbv_skip = Some(skip);
    names.push(rejected(e.change(|c| c.search = t)));
    t.vbv_skip = Some(Default::default());
    t.motion.p_vector_rate = 17;
    names.push(rejected(e.change(|c| c.search = t)));
    t.motion.p_vector_rate = 16;
    for (gain, limit) in [(0, 1), (17, 1), (8, 0), (8, 5)] {
        t.motion.partition_flow = Some(wmedia_h264_enc::tuning::PartitionFlow {
            gain,
            limit,
            threshold: 0,
        });
        names.push(rejected(e.change(|c| c.search = t)));
    }
    t.motion.partition_flow = Some(Default::default());
    for (rate, mse) in [(65, 256), (0, 256), (8, 0)] {
        t.motion.skip_rdo = Some(wmedia_h264_enc::tuning::SkipRdo { rate, mse });
        names.push(rejected(e.change(|c| c.search = t)));
    }
    t.motion.skip_rdo = Some(Default::default());
    t.motion.skip_rdo_min_qp = 52;
    names.push(rejected(e.change(|c| c.search = t)));
    t.motion.skip_rdo_min_qp = 51;
    t.motion.zero_mvd_min_qp = Some(36);
    names.push(rejected(e.change(|c| c.search = t))); // Not a High session.
    t.motion.zero_mvd_min_qp = None;
    t.contrast_aq = true;
    names.push(rejected(e.change(|c| c.search = t)));
    t.contrast_aq = false;
    t.motion.satd_refinement = Some(0);
    names.push(rejected(e.change(|c| c.search = t)));
    t.motion.satd_refinement = None;
    use wmedia_h264_enc::tuning::MotionSearch;
    for strategy in [
        MotionSearch::Independent,
        MotionSearch::Projected,
        MotionSearch::Hierarchical,
    ] {
        t.motion.strategy = strategy;
        names.push(rejected(e.change(|c| c.search = t)));
    }
    t.motion.strategy = MotionSearch::Local;
    t.motion.paired_rms = true;
    names.push(rejected(e.change(|c| c.search = t)));
    t.motion.paired_rms = false;
    t.intra_trellis = true;
    names.push(rejected(e.change(|c| c.search = t)));
    t.intra_trellis = false;
    t.structural_rdo = 17;
    names.push(rejected(e.change(|c| c.search = t)));
    t.structural_rdo = 16;
    use wmedia_h264_enc::tuning::PanLimit;
    t.groups.live_motion_run = std::num::NonZeroU8::new(11);
    names.push(rejected(e.change(|c| c.search = t)));
    t.groups.live_motion_run = std::num::NonZeroU8::new(10);
    t.groups.pan_limit = Some(PanLimit::PerStep { percent: 101 });
    names.push(rejected(e.change(|c| c.search = t)));
    t.groups.pan_limit = Some(PanLimit::AnchorPath {
        percent: 101,
        pixels: 24.try_into().unwrap(),
    });
    names.push(rejected(e.change(|c| c.search = t)));
    t.groups.pan_limit = Some(PanLimit::PerStep { percent: 100 });
    t.groups.step_limit = Some(wmedia_h264_enc::tuning::StepLimit {
        percent: 101,
        pixels: 24.try_into().unwrap(),
    });
    names.push(rejected(e.change(|c| c.search = t)));
    t.groups.step_limit.as_mut().unwrap().percent = 100;
    t.motion.vector_price_cap = 0;
    names.push(rejected(e.change(|c| c.search = t)));
    t.motion.vector_price_cap = 8;
    t.motion.inter4_price = 65;
    names.push(rejected(e.change(|c| c.search = t)));
    t.motion.inter4_price = 64;
    t.motion.simple_skip_discount = 52;
    names.push(rejected(e.change(|c| c.search = t)));
    t.motion.simple_skip_discount = 8;
    let mut abr = wmedia_h264_enc::tuning::AbrTuning::default();
    abr.step_percent = 0;
    t.abr = Some(abr);
    names.push(rejected(e.change(|c| c.search = t)));
    abr.step_percent = 6;
    abr.recovery_frames = 0;
    t.abr = Some(abr);
    names.push(rejected(e.change(|c| c.search = t)));
    t.abr = Some(Default::default());
    let mut coarse = wmedia_h264_enc::tuning::CoarseSearch::default();
    coarse.vector_price_cap = 0;
    t.motion.coarse = Some(coarse);
    names.push(rejected(e.change(|c| c.search = t)));
    t.motion.coarse = Some(Default::default());
    t.groups.b_cost_divisor = 0;
    names.push(rejected(e.change(|c| c.search = t)));
    t.groups.b_cost_divisor = 2;
    for (base, outer) in [(51, 1), (-51, -1), (52, -1), (1, -52)] {
        t.qp.disposable_b = base;
        t.qp.outer_b_delta = outer;
        names.push(rejected(e.change(|c| c.search = t)));
        assert_eq!(e.config().search, Default::default());
    }
    t.qp.disposable_b = 6;
    t.qp.outer_b_delta = 4;
    t.motion.live_iteration_floor = 0;
    names.push(rejected(e.change(|c| c.search = t)));
    t.motion = wmedia_h264_enc::SearchTuning::live_game().motion;
    t.dependency_thresholds = [1, 2, 2];
    names.push(rejected(e.change(|c| c.search = t)));
    t.dependency_thresholds = [1, 2, 3];
    assert_eq!(
        names,
        [
            "live_startup",
            "live_startup",
            "repeat_feedback",
            "repeat_feedback",
            "disposable_repeat.qp_delta",
            "vbv_skip",
            "vbv_skip",
            "motion.p_vector_rate",
            "motion.partition_flow",
            "motion.partition_flow",
            "motion.partition_flow",
            "motion.partition_flow",
            "motion.skip_rdo",
            "motion.skip_rdo",
            "motion.skip_rdo",
            "motion.skip_rdo_min_qp",
            "motion.zero_mvd_min_qp",
            "contrast_aq",
            "motion.satd_refinement and motion.strategy",
            "motion.satd_refinement and motion.strategy",
            "motion.satd_refinement and motion.strategy",
            "motion.satd_refinement and motion.strategy",
            "motion.paired_rms and motion.paired_search_min_qp",
            "intra_trellis",
            "structural_rdo",
            "groups.live_motion_run",
            "groups.pan_limit",
            "groups.pan_limit",
            "groups.step_limit",
            "motion.vector_price_cap",
            "motion.inter4_price",
            "motion.simple_skip_discount",
            "abr",
            "abr",
            "motion.coarse.vector_price_cap",
            "groups.b_cost_divisor",
            "qp",
            "qp",
            "qp",
            "qp",
            "motion.live_iteration_floor",
            "dependency_thresholds"
        ]
    );
    e.change(|c| c.search = t).unwrap();
    assert_eq!(e.effective_motion_tuning().zero_penalty, 3);
    assert!(std::sync::Arc::ptr_eq(&original, e.stream()));
    let mut pool = FramePool::new(size(), 1).unwrap();
    e.send(input(&mut pool, 0, 64)).unwrap();
    assert!(e.change(|c| c.search = Default::default()).is_err());
    e.reset().unwrap();
    assert_eq!(e.config().search, t);
    e.finish().unwrap();
    assert!(e.change(|c| c.search = Default::default()).is_err());
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn live_feedback_is_opt_in_and_mode_local() {
    use std::time::Duration;
    let mut e = H264Encoder::new(
        H264Config {
            keyframe_interval: Some(60),
            tools: Tools {
                mode_decision: true,
                ..Default::default()
            },
            ..basic(RateControl::Crf(27))
        },
        size(),
        time(),
        time(),
    )
    .unwrap();
    let target = Some(Duration::from_millis(12));
    assert!(e.change(|c| c.search_budget = target).is_err());
    e.select(EncodingMode::Live).unwrap();
    assert!(
        e.change(|c| c.search_budget = Some(Duration::ZERO))
            .is_err()
    );
    e.change(|c| c.search_budget = target).unwrap();
    let mut pool = FramePool::new(size(), 1).unwrap();
    e.send(input(&mut pool, 0, 80)).unwrap();
    assert!(e.change(|c| c.search_budget = None).is_err());
    e.reset().unwrap();
    assert_eq!(e.effective_motion_tuning(), e.config().search.motion);
    e.select(EncodingMode::Recording).unwrap();
    assert!(e.change(|c| c.search_budget = target).is_err());
}

#[test]
fn p_capacity_and_reordering_publish_independent_stream_snapshots() {
    use wmedia_h264_enc::PReferences;
    let mut e = H264Encoder::new(
        H264Config {
            profile: Profile::High,
            keyframe_interval: Some(60),
            tools: Tools {
                mode_decision: true,
                ..Default::default()
            },
            ..basic(RateControl::Crf(27))
        },
        size(),
        time(),
        time(),
    )
    .unwrap();
    e.select(EncodingMode::Recording).unwrap();
    let original = e.stream().clone();
    e.change(|c| c.p_references = PReferences::Two).unwrap();
    let dual = e.stream().clone();
    assert_ne!(original.codec.init_data, dual.codec.init_data);
    e.change(|c| c.tools.rdo = true).unwrap();
    assert!(std::sync::Arc::ptr_eq(&dual, e.stream()));
    e.change(|c| c.b_frames = 1).unwrap();
    let b = e.stream().clone();
    assert_ne!(b.codec.init_data, dual.codec.init_data);
    e.change(|c| c.p_references = PReferences::One).unwrap();
    assert!(std::sync::Arc::ptr_eq(&b, e.stream()));
    // Changing buffering with reordering still enabled must update the
    // weighted-prediction syntax in the PPS, even for a single reference.
    e.select(EncodingMode::Live).unwrap();
    assert_ne!(b.codec.init_data, e.stream().codec.init_data);
    e.select(EncodingMode::Recording).unwrap();
    assert_eq!(b.codec.init_data, e.stream().codec.init_data);
    e.change(|c| c.b_frames = 0).unwrap();
    assert_eq!(e.stream().codec.init_data, original.codec.init_data);
    e.change(|c| c.p_references = PReferences::Two).unwrap();
    let mut pool = FramePool::new(size(), 1).unwrap();
    e.send(input(&mut pool, 0, 64)).unwrap();
    assert!(e.change(|c| c.p_references = PReferences::Auto).is_err());
    e.reset().unwrap();
    assert_eq!(e.config().p_references, PReferences::Two);
    assert_eq!(e.stream().codec.init_data, dual.codec.init_data);
}

#[test]
fn reference_midpoint_retains_irregular_decode_slots_and_reset_policy() {
    let mut e = H264Encoder::new(
        H264Config {
            profile: Profile::High,
            keyframe_interval: Some(30),
            ..basic(RateControl::Cqp(25))
        },
        size(),
        time(),
        time(),
    )
    .unwrap();
    e.change(|c| c.mode = EncodingMode::Recording).unwrap();
    e.change(|c| c.b_frames = 2).unwrap();
    assert!(e.change(|c| c.b_pyramid = true).is_err());
    e.change(|c| c.b_frames = 3).unwrap();
    let flat = e.stream().clone();
    e.change(|c| c.b_pyramid = true).unwrap();
    let pyramid = e.stream().clone();
    assert_ne!(flat.codec.init_data, pyramid.codec.init_data);
    let mut pool = FramePool::new(size(), 10).unwrap();
    assert!(e.send(input(&mut pool, i64::MIN + 1, 20)).is_err());
    let pts = [5, 9, 10, 23, 33, 44, 45, 50, 63, 74];
    for (i, t) in pts.into_iter().enumerate() {
        if i == 8 {
            e.request_idr();
        }
        e.send(input(&mut pool, t, 20 + 10 * (i % 4) as u8))
            .unwrap();
    }
    assert!(e.change(|c| c.b_pyramid = false).is_err());
    e.finish().unwrap();
    for (i, k) in [0, 4, 2, 1, 3, 7, 5, 6, 8, 9].into_iter().enumerate() {
        let Output::Ready(packet) = e.receive().unwrap() else {
            panic!()
        };
        assert_eq!(packet.timing.pts, Some(pts[k]));
        assert_eq!(
            packet.timing.dts,
            Some(if i < 2 { 3 + i as i64 } else { pts[i - 2] })
        );
        assert!(std::sync::Arc::ptr_eq(&packet.stream, &pyramid));
        if matches!(k, 1..=3) {
            assert_eq!(packet.data[4] >> 5, u8::from(k == 2) * 2);
        }
    }
    assert_eq!(e.in_flight(), 0);
    e.reset().unwrap();
    assert!(e.config().b_pyramid);
    assert_eq!(rejected(e.change(|c| c.b_frames = 2)), "B pyramid");
    e.change(|c| (c.b_frames, c.b_pyramid) = (2, false))
        .unwrap();
    assert_eq!(e.stream().codec.init_data, flat.codec.init_data);
}

#[test]
fn adaptive_pairs_keep_both_decode_slots_at_idr_and_drain() {
    for (adaptive, tree, strength) in [
        (false, true, 0),
        (true, false, 0),
        (true, true, 0),
        (true, true, 16),
    ] {
        let mut e = H264Encoder::new(
            H264Config {
                profile: Profile::High,
                keyframe_interval: Some(30),
                tools: Tools {
                    spatial_aq: true,
                    ..Default::default()
                },
                ..basic(RateControl::Crf(25))
            },
            size(),
            time(),
            time(),
        )
        .unwrap();
        e.change(|c| c.mode = EncodingMode::Recording).unwrap();
        e.change(|c| c.b_frames = 3).unwrap();
        e.change(|c| c.b_pyramid = true).unwrap();
        e.change(|c| c.tools.temporal_aq = tree).unwrap();
        let mut tuning = e.config().search;
        tuning.groups.full_span = true;
        tuning.groups.adaptive_pyramid = adaptive;
        tuning.b_dependency_strength = strength;
        e.change(|c| c.search = tuning).unwrap();
        let mut pool = FramePool::new(size(), 8).unwrap();
        for i in 0..8 {
            if i == 4 {
                e.request_idr();
            }
            e.send(input(&mut pool, i, 20 + 10 * (i % 4) as u8))
                .unwrap();
        }
        e.finish().unwrap();
        let reference = adaptive && tree;
        let order = if reference {
            [0, 3, 2, 1]
        } else {
            [0, 3, 1, 2]
        };
        for slot in 0..8 {
            let Output::Ready(p) = e.receive().unwrap() else {
                panic!()
            };
            let k = order[slot % 4];
            assert_eq!(p.timing.pts, Some(k + (slot / 4 * 4) as i64));
            assert_eq!(p.timing.dts, Some(slot as i64 - 2));
            if matches!(k, 1 | 2) {
                assert_eq!(p.data[4] >> 5, 2 * u8::from(reference && k == 2));
            }
        }
        assert!(matches!(e.receive(), Ok(Output::End)));
    }
}

#[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
#[test]
fn recording_accepts_the_same_reduced_history_with_and_without_preparation() {
    let workers = std::sync::Arc::new(
        rayon_core::ThreadPoolBuilder::new()
            .num_threads(4)
            .build()
            .unwrap(),
    );
    let size = Video {
        width: 96.try_into().unwrap(),
        height: 66.try_into().unwrap(),
    };
    let run = |prepare: bool, overlap: bool, pictures: u8| {
        let mut config = H264Config::preset(EncodingMode::Recording, RateControl::Crf(29));
        config.keyframe_interval = Some(42);
        config.slices = 3;
        config.threads.pool = Some(workers.clone());
        config.threads.pictures = Some(pictures);
        config.parallel_lookahead = overlap;
        let mut enc = H264Encoder::new(config, size, time(), time()).unwrap();
        let mut analyzer = enc.input_analyzer().unwrap();
        let depth = EncodingMode::Recording.lookahead();
        let mut pool = FramePool::<Yuv420p>::new(size, depth + 2).unwrap();
        let mut output = Vec::new();
        for i in 0..104 + depth {
            if i < 104 {
                if i == 51 {
                    enc.request_idr();
                }
                let mut frame = pool.try_acquire().unwrap();
                let (pixels, stride) = frame.plane_mut(0).unwrap();
                // Alternate exact repeats and irregular updates to a
                // textured region. Keep the rest of the picture stable.
                let phase = (i / 2 * 11) % 37;
                for (y, row) in pixels.chunks_mut(stride).enumerate() {
                    for (x, px) in row.iter_mut().take(96).enumerate() {
                        let shift = if x < 64 { phase } else { 0 };
                        *px = (32 + ((x + shift) * 19 + y * 31 + x * y) % 192) as u8;
                    }
                }
                let mut f = frame.freeze();
                f.pts = Some(Timestamp {
                    ticks: i as i64,
                    time_base: time(),
                });
                if prepare && i != 24 {
                    if i == 33 {
                        drop(analyzer.prepare(f.clone()));
                    }
                    enc.send_prepared(analyzer.prepare(f)).unwrap();
                } else {
                    enc.send(f).unwrap();
                }
            } else {
                enc.finish().unwrap();
            }
            if let Output::Ready(packet) = enc.receive().unwrap() {
                output.push((packet.timing.pts, packet.timing.dts, packet.data.to_vec()));
            }
        }
        assert_eq!(output.len(), 104);
        assert!(matches!(enc.receive(), Ok(Output::End)));
        output
    };
    let serial = run(false, false, 0);
    assert_eq!(serial, run(false, true, 0));
    assert_eq!(serial, run(true, true, 0));
    assert_eq!(run(true, false, 4), run(false, false, 4));
}

#[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
#[test]
fn overlapped_temporal_analysis_preserves_order_and_bytes() {
    let workers = std::sync::Arc::new(
        rayon_core::ThreadPoolBuilder::new()
            .num_threads(2)
            .build()
            .unwrap(),
    );
    for (mode, distance, pyramid) in [
        (EncodingMode::Recording, 1, false),
        (EncodingMode::Recording, 3, false),
        (EncodingMode::Recording, 3, true),
        (EncodingMode::Live, 1, false),
        (EncodingMode::Live, 3, false),
        (EncodingMode::Live, 3, true),
    ] {
        let run = |parallel: bool, model, prepare: bool| {
            let mut enc = H264Encoder::new(
                H264Config {
                    profile: Profile::High,
                    keyframe_interval: Some(70),
                    slices: 2,
                    tools: Tools {
                        spatial_aq: true,
                        mode_decision: true,
                        subpixel: true,
                        ..Default::default()
                    },
                    ..basic(if mode == EncodingMode::Recording {
                        RateControl::Crf(24)
                    } else {
                        RateControl::Abr {
                            bitrate: 260000,
                            vbv_size: 260000,
                        }
                    })
                },
                size(),
                time(),
                time(),
            )
            .unwrap();
            enc.change(|c| c.mode = mode).unwrap();
            enc.change(|c| c.tools.rdo = true).unwrap();
            enc.change(|c| c.tools.temporal_aq = true).unwrap();
            enc.change(|c| c.b_frames = distance).unwrap();
            enc.change(|c| c.b_pyramid = pyramid).unwrap();
            let mut policy = enc.config().search;
            policy.temporal_model = model;
            policy.groups.full_span = model == TemporalModel::Visibility;
            policy.groups.anchor_tenths = [10, 11, 12, 12];
            policy.b_dependency_strength = 16;
            if pyramid {
                policy.inter4_trellis = true;
                let original = enc.config().search;
                assert!(enc.change(|c| c.search = policy).is_err());
                assert_eq!(enc.config().search, original);
            }
            policy.local_trellis = true;
            assert!(enc.change(|c| c.search = policy).is_err());
            policy.inter8_rate = 16;
            policy.intra_trellis = true;
            policy.structural_rdo = 16;
            policy.motion.skip_rdo = Some(Default::default());
            policy.motion.skip_rdo_min_qp = 20;
            policy.motion.zero_mvd_min_qp = Some(52);
            assert!(enc.change(|c| c.search = policy).is_err());
            policy.motion.zero_mvd_min_qp = Some(20);
            policy.motion.paired_search_min_qp = Some(52);
            assert!(enc.change(|c| c.search = policy).is_err());
            policy.motion.paired_search_min_qp = Some(20);
            policy.motion.paired_rms = true;
            policy.motion.satd_refinement = Some(0);
            policy.motion.older_threshold = Some(64);
            policy.motion.older_reference_bits = 1;
            policy.contrast_aq = true;
            policy.live_transitions = true;
            policy.live_still_misses = Some(40);
            enc.change(|c| c.tools.directional_intra = true).unwrap();
            policy.intra_satd = true;
            policy.motion.partition_flow = Some(Default::default());
            policy.motion.temporal_neighbors = true;
            assert!(enc.change(|c| c.search = policy).is_err());
            policy.motion.temporal_seed = true;
            #[cfg(feature = "residual-stats")]
            assert_eq!(enc.residual_bits_q8(), None);
            policy.motion.subpartition_cost = Some(3);
            policy.b_prediction.partition_cost = Some(8);
            policy.b_prediction.live_midpoint = true;
            policy.b_prediction.deblock = true;
            policy.b_prediction.temporal_8x8 = true;
            assert!(enc.change(|c| c.search = policy).is_err());
            policy.b_prediction.temporal_direct_min_qp = Some(52);
            assert!(enc.change(|c| c.search = policy).is_err());
            policy.b_prediction.temporal_direct_min_qp = Some(30);
            policy.b_prediction.temporal_min_coverage = Some(101);
            assert!(enc.change(|c| c.search = policy).is_err());
            policy.b_prediction.temporal_min_coverage = Some(35);
            policy.b_prediction.spatial_probe_percent = Some(0);
            assert!(enc.change(|c| c.search = policy).is_err());
            policy.b_prediction.spatial_probe_percent = Some(90);
            for (neighbours, max_qp, max_percent) in
                [(0, 36, 60), (5, 36, 60), (2, 52, 60), (2, 36, 0)]
            {
                let mut invalid = policy;
                invalid.motion.intra_clusters = Some(wmedia_h264_enc::tuning::IntraClusters {
                    neighbours,
                    max_qp,
                    max_percent,
                });
                assert!(enc.change(|c| c.search = invalid).is_err());
            }
            enc.change(|c| c.search = policy).unwrap();
            enc.change(|c| c.threads.pool = Some(workers.clone()))
                .unwrap();
            enc.change(|c| c.parallel_lookahead = parallel).unwrap();
            enc.change(|c| c.parallel_b_frames = parallel).unwrap();
            let mut analyzer = enc.input_analyzer();
            assert_eq!(analyzer.is_some(), distance == 1 || policy.groups.full_span);
            let depth = mode.lookahead();
            let mut pool = FramePool::new(size(), depth + 1).unwrap();
            let mut output = Vec::new();
            for i in 0..108 + depth {
                if i < 108 {
                    if i == 61 {
                        enc.request_idr();
                    }
                    if mode == EncodingMode::Live && i == 43 {
                        enc.set_bitrate(160000).unwrap();
                    }
                    let mut f = pool.try_acquire().unwrap();
                    let (y, stride) = f.plane_mut(0).unwrap();
                    for (j, row) in y.chunks_mut(stride).enumerate() {
                        for (k, px) in row.iter_mut().enumerate() {
                            *px = ((k * 13 + j * 3 + i * 11) % 192 + 32) as u8;
                        }
                    }
                    let mut f = f.freeze();
                    f.pts = Some(Timestamp {
                        ticks: i as i64,
                        time_base: time(),
                    });
                    if prepare && i != 21 {
                        let producer = analyzer.as_mut().unwrap();
                        // Interrupt the sequence twice. The ordinary send at
                        // 21 and a discarded preparation must both recover.
                        if i == 35 {
                            drop(producer.prepare(f.clone()));
                        }
                        enc.send_prepared(producer.prepare(f)).unwrap();
                    } else {
                        enc.send(f).unwrap();
                    }
                } else {
                    enc.finish().unwrap();
                }
                if i == 53 {
                    enc.change(|c| c.threads.pool = None).unwrap();
                }
                if i == 59 {
                    enc.change(|c| c.threads.pool = Some(workers.clone()))
                        .unwrap();
                }
                if let Output::Ready(p) = enc.receive().unwrap() {
                    let pixels = enc
                        .reconstruction()
                        .unwrap()
                        .iter()
                        .flat_map(|plane| plane.data.iter().copied())
                        .collect::<Vec<_>>();
                    output.push((
                        p.timing.pts,
                        p.timing.dts,
                        p.data.to_vec(),
                        pixels,
                        #[cfg(feature = "residual-stats")]
                        {
                            let costs = enc.residual_bits_q8().unwrap();
                            assert!(costs.iter().sum::<u64>() <= (p.data.len() as u64) * 2048);
                            let stats = enc.picture_stats().unwrap();
                            assert_eq!(costs, stats.residual_q8);
                            assert_eq!(
                                stats.blocks,
                                size().width.get().div_ceil(16) * size().height.get().div_ceil(16)
                            );
                            assert!(stats.skips + stats.intra <= stats.blocks);
                            assert!(stats.improvements <= stats.searches);
                            assert!(stats.searches <= stats.blocks);
                            if stats.bidirectional {
                                assert_eq!(stats.intra, 0);
                            }
                            (costs, stats)
                        },
                    ));
                }
            }
            assert!(matches!(enc.receive().unwrap(), Output::End));
            assert_eq!(output.len(), 108);
            #[cfg(feature = "residual-stats")]
            {
                assert!(output.iter().any(|p| p.4.0[0] > 0));
                enc.reset().unwrap();
                assert_eq!(enc.residual_bits_q8(), None);
            }
            output
        };
        use wmedia_h264_enc::tuning::TemporalModel;
        for model in [
            TemporalModel::Thresholds,
            TemporalModel::Logarithmic,
            TemporalModel::Visibility,
        ] {
            let serial = run(false, model, false);
            assert_eq!(serial, run(true, model, false));
            if distance == 1 || model == TemporalModel::Visibility {
                assert_eq!(serial, run(true, model, true));
            }
        }
    }
}

#[test]
fn scroll_search_checks_profile_and_policy_before_changing_state() {
    use wmedia_h264_enc::tuning::ScrollSearch;
    let rate = RateControl::Crf(27);
    let mut baseline = open(EncodingMode::Live, rate);
    let mut encoder = H264Encoder::new(
        H264Config {
            profile: Profile::High,
            keyframe_interval: Some(60),
            ..basic(rate)
        },
        size(),
        time(),
        time(),
    )
    .unwrap();
    let mut t = encoder.config().search;
    let mut scroll = ScrollSearch::default();
    t.motion.scroll = Some(scroll);
    assert!(baseline.change(|c| c.search = t).is_err());
    for (distance, cost) in [(48, 67), (257, 67), (97, 0), (97, 101)] {
        scroll.distance = distance;
        scroll.max_cost_percent = cost;
        t.motion.scroll = Some(scroll);
        assert!(encoder.change(|c| c.search = t).is_err());
        assert_eq!(encoder.config().search, Default::default());
    }
    for (iterations, divisor, discount) in [(0, 1, 1), (17, 1, 1), (1, 0, 1), (1, 1, 52)] {
        let mut scroll = ScrollSearch::default();
        scroll.diamond_iterations = iterations;
        scroll.early_exit_divisor = divisor;
        scroll.skip_qp_discount = discount;
        t.motion.scroll = Some(scroll);
        assert!(encoder.change(|c| c.search = t).is_err());
        assert_eq!(encoder.config().search, Default::default());
    }
    t.motion.scroll = Some(Default::default());
    encoder.change(|c| c.search = t).unwrap();
    assert_eq!(encoder.config().search, t);
}

#[test]
fn live_idr_budget_is_opt_in_and_scoped_to_abr_with_live_rdo() {
    let create = |rate| {
        H264Encoder::new(
            H264Config {
                profile: Profile::High,
                keyframe_interval: Some(60),
                tools: Tools {
                    mode_decision: true,
                    ..Default::default()
                },
                ..basic(rate)
            },
            size(),
            time(),
            time(),
        )
        .unwrap()
    };
    let mut enc = create(RateControl::Abr {
        bitrate: 60_000,
        vbv_size: 60_000,
    });
    let mut tune = enc.config().search;
    assert!(!tune.live_idr_budget);
    assert!(!tune.live_idr_recheck);
    tune.live_idr_recheck = true;
    assert!(enc.change(|c| c.search = tune).is_err());
    tune.live_idr_recheck = false;
    tune.live_idr_budget = true;
    assert!(enc.change(|c| c.search = tune).is_err());
    enc.select(EncodingMode::Live).unwrap();
    assert!(enc.change(|c| c.search = tune).is_err());
    assert!(!enc.config().search.live_idr_budget);
    enc.change(|c| c.tools.rdo = true).unwrap();
    let mut fixed = create(RateControl::Crf(27));
    fixed.select(EncodingMode::Live).unwrap();
    fixed.change(|c| c.tools.rdo = true).unwrap();
    assert!(fixed.change(|c| c.search = tune).is_err());
    let mut pool = FramePool::new(size(), 2).unwrap();
    let mut ramp = pool.try_acquire().unwrap();
    let (data, stride) = ramp.plane_mut(0).unwrap();
    for row in data.chunks_mut(stride) {
        for (i, v) in row.iter_mut().enumerate() {
            *v = i as u8;
        }
    }
    let mut frame = ramp.freeze();
    frame.pts = Some(Timestamp {
        ticks: 0,
        time_base: time(),
    });
    let run = |e: &mut H264Encoder| {
        e.send(frame.clone()).unwrap();
        assert!(e.change(|c| c.search.live_idr_budget ^= true).is_err());
        e.finish().unwrap();
        let bytes = check(e, 0, true);
        let qp = e.last_qp().unwrap();
        e.reset().unwrap();
        (qp, bytes)
    };
    let base = run(&mut enc);
    enc.change(|c| c.search = tune).unwrap();
    let live = run(&mut enc);
    assert_eq!(live.0 + 3, base.0);
    assert_eq!(run(&mut enc), live);
    // Four similar successors can share a more expensive refresh.
    // A queued bitrate step or forced IDR ends that run. Use the same
    // incoming frame five times, with separate presentation timestamps.
    let repeated = |e: &mut H264Encoder, boundary: u8| {
        for i in 0..5 {
            if i == 4 {
                match boundary {
                    1 => e.set_bitrate(50_000).unwrap(),
                    2 => e.request_idr(),
                    _ => {}
                }
            }
            let mut next = frame.clone();
            next.pts.as_mut().unwrap().ticks = i;
            e.send(next).unwrap();
        }
        e.finish().unwrap();
        check(e, 0, true);
        let qp = e.last_qp().unwrap();
        e.reset().unwrap();
        e.set_bitrate(60_000).unwrap();
        qp
    };
    assert_eq!(repeated(&mut enc, 0) + 7, base.0);
    assert_eq!(repeated(&mut enc, 1), live.0);
    assert_eq!(repeated(&mut enc, 2), live.0);
    assert_eq!(
        rejected(enc.select(EncodingMode::Recording)),
        "live_idr_budget"
    );
    enc.change(|c| {
        c.mode = EncodingMode::Recording;
        c.search = Default::default();
    })
    .unwrap();
    assert!(enc.change(|c| c.search = tune).is_err());
    assert_eq!(run(&mut enc), base);
}

#[test]
fn live_startup_seeds_feedback_once_and_respects_queued_boundaries() {
    let rate = RateControl::Abr {
        bitrate: 60_000,
        vbv_size: 60_000,
    };
    let mut encoder = H264Encoder::new(
        H264Config {
            profile: Profile::High,
            keyframe_interval: Some(60),
            tools: Tools {
                mode_decision: true,
                ..Default::default()
            },
            ..basic(rate)
        },
        size(),
        time(),
        time(),
    )
    .unwrap();
    encoder.select(EncodingMode::Live).unwrap();
    encoder.change(|c| c.tools.rdo = true).unwrap();
    let mut pool = FramePool::new(size(), 11).unwrap();
    let mut run = |e: &mut H264Encoder, boundary: usize| {
        for i in 0..11 {
            if i == boundary {
                e.set_bitrate(50_000).unwrap();
            }
            e.send(input(&mut pool, i as i64, if i % 2 == 0 { 40 } else { 56 }))
                .unwrap();
        }
        e.finish().unwrap();
        check(e, 0, true);
        let first = e.last_qp().unwrap();
        check(e, 1, false);
        let second = e.last_qp().unwrap();
        e.reset().unwrap();
        e.set_bitrate(60_000).unwrap();
        (first, second)
    };
    let baseline = run(&mut encoder, 11);
    let mut tuning = encoder.config().search;
    tuning.live_startup = Some(Default::default());
    encoder.change(|c| c.search = tuning).unwrap();
    let full = run(&mut encoder, 11);
    assert_eq!(full.0, baseline.0 + 16);
    assert!(full.1 > baseline.1);
    assert_eq!(run(&mut encoder, 2), baseline);
    assert_eq!(run(&mut encoder, 5).0, baseline.0 + 5);
    assert_eq!(run(&mut encoder, 11), full);
    encoder.select(EncodingMode::Recording).unwrap();
    encoder.change(|c| c.tools.rdo = true).unwrap();
    assert_eq!(run(&mut encoder, 11), baseline);
}

#[test]
fn live_transition_credit_keeps_an_affordable_motion_burst_at_its_normal_qp() {
    let mut encoder = H264Encoder::new(
        H264Config {
            profile: Profile::High,
            keyframe_interval: Some(60),
            tools: Tools {
                mode_decision: true,
                ..Default::default()
            },
            ..basic(RateControl::Abr {
                bitrate: 60_000,
                vbv_size: 60_000,
            })
        },
        size(),
        time(),
        time(),
    )
    .unwrap();
    encoder.change(|c| c.mode = EncodingMode::Live).unwrap();
    encoder.change(|c| c.tools.rdo = true).unwrap();
    let mut tuning = encoder.config().search;
    tuning.live_transition_credit = true;
    assert!(encoder.change(|c| c.search = tuning).is_err());
    let mut pool = FramePool::new(size(), 3).unwrap();
    let mut run = |transitions, credit| {
        tuning.live_transitions = transitions;
        tuning.live_transition_credit = credit;
        encoder.change(|c| c.search = tuning).unwrap();
        // Exactly 32 on both steps enters the motion gate without a cut.
        for i in 0..3 {
            encoder
                .send(input(&mut pool, i, 32 + 32 * i as u8))
                .unwrap();
        }
        encoder.finish().unwrap();
        check(&mut encoder, 0, true);
        check(&mut encoder, 1, false);
        let qp = encoder.last_qp().unwrap();
        check(&mut encoder, 2, false);
        encoder.reset().unwrap();
        qp
    };
    let baseline = run(false, false);
    assert!(run(true, false) > baseline);
    assert_eq!(run(true, true), baseline);
}

#[test]
fn recording_cuts_before_reordering_even_when_the_histogram_is_unchanged() {
    let encode = |cut: i64, max_b, force: bool, flash: bool| {
        let mut enc = H264Encoder::new(
            H264Config {
                profile: Profile::High,
                keyframe_interval: Some(96),
                tools: Tools {
                    mode_decision: true,
                    spatial_aq: true,
                    ..Default::default()
                },
                ..basic(RateControl::Crf(27))
            },
            size(),
            time(),
            time(),
        )
        .unwrap();
        enc.change(|c| c.mode = EncodingMode::Recording).unwrap();
        enc.change(|c| c.tools.rdo = true).unwrap();
        enc.change(|c| c.tools.temporal_aq = true).unwrap();
        enc.change(|c| c.b_frames = max_b).unwrap();
        let mut pool = FramePool::new(size(), 14).unwrap();
        for t in 0..14 {
            if force && t == cut {
                enc.request_idr();
            }
            let mut frame = pool.try_acquire().unwrap();
            let (data, stride) = frame.plane_mut(0).unwrap();
            let new = t == cut || (!flash && t > cut);
            for (y, row) in data.chunks_mut(stride).take(18).enumerate() {
                for (x, pixel) in row[..32].iter_mut().enumerate() {
                    let dark = if new { y < 9 } else { x < 16 };
                    *pixel = if dark { 48 } else { 192 } + (t % 2) as u8 * 12;
                }
            }
            let mut frame = frame.freeze();
            frame.pts = Some(Timestamp {
                ticks: t,
                time_base: time(),
            });
            enc.send(frame).unwrap();
        }
        enc.finish().unwrap();
        let mut packets = Vec::new();
        while let Output::Ready(p) = enc.receive().unwrap() {
            assert_eq!(p.timing.dts, Some(packets.len() as i64 - 1));
            if p.flags.random_access {
                assert_eq!(p.timing.pts, Some(packets.len() as i64));
            }
            packets.push((p.timing.pts.unwrap(), p.flags.random_access, p.data));
        }
        assert_eq!(packets.len(), 14);
        packets
    };
    for max_b in [1, 3] {
        for cut in 4..=7 {
            let packets = encode(cut, max_b, false, false);
            assert!(packets[cut as usize].1, "cut={cut}, max_b={max_b}");
            // Reordering, temporal AQ and motion search must all see the
            // same boundary as an explicit random access request.
            assert_eq!(packets, encode(cut, max_b, true, false));
        }
        for (cut, flash) in [(5, true), (13, false)] {
            let packets = encode(cut, max_b, false, flash);
            assert!(packets[1..].iter().all(|p| !p.1));
        }
    }
}

#[test]
fn live_confirms_dim_edits_before_choosing_a_b_group() {
    let abr = RateControl::Abr {
        bitrate: 480_000,
        vbv_size: 480_000,
    };
    let encode = |rate, rdo, enabled, max_b, cut, force, step, flash: bool| {
        let mut enc = H264Encoder::new(
            H264Config {
                profile: Profile::High,
                keyframe_interval: Some(60),
                tools: Tools {
                    mode_decision: true,
                    spatial_aq: true,
                    ..Default::default()
                },
                ..basic(rate)
            },
            size(),
            time(),
            time(),
        )
        .unwrap();
        enc.change(|c| c.mode = EncodingMode::Live).unwrap();
        enc.change(|c| c.tools.rdo = rdo).unwrap();
        enc.change(|c| c.tools.temporal_aq = true).unwrap();
        enc.change(|c| c.b_frames = max_b).unwrap();
        let mut policy = enc.config().search;
        policy.live_transitions = enabled;
        policy.live_idr_budget = rdo && matches!(rate, RateControl::Abr { .. });
        policy.groups.motion_floor = 0;
        policy.groups.pair_qp = [51, 51];
        enc.change(|c| c.search = policy).unwrap();

        let mut pool = FramePool::new(size(), 10).unwrap();
        for n in 0..10 {
            if force == Some(n) {
                enc.request_idr();
            }
            if step == Some(n) {
                enc.set_bitrate(240_000).unwrap();
            }
            let mut frame = pool.try_acquire().unwrap();
            let (pixels, stride) = frame.plane_mut(0).unwrap();
            // Both shots use the same luma levels. Switching the split
            // from vertical to horizontal has a mean absolute change near 20.
            let new = n == cut || (!flash && n > cut);
            for (y, row) in pixels.chunks_mut(stride).take(18).enumerate() {
                for (x, pixel) in row[..32].iter_mut().enumerate() {
                    let dark = if new { y < 9 } else { x < 16 };
                    *pixel = if dark { 40 } else { 80 } + (n % 2) as u8 * 4;
                }
            }
            let mut frame = frame.freeze();
            frame.pts = Some(Timestamp {
                ticks: n,
                time_base: time(),
            });
            enc.send(frame).unwrap();
        }
        assert!(matches!(enc.receive().unwrap(), Output::NeedInput));
        enc.finish().unwrap();
        let mut packets = Vec::new();
        while let Output::Ready(p) = enc.receive().unwrap() {
            let index = packets.len() as i64;
            assert_eq!(p.timing.dts, Some(index - i64::from(max_b > 0)));
            if p.flags.random_access {
                assert_eq!(p.timing.pts, Some(index));
            }
            packets.push((p.timing.pts.unwrap(), p.flags.random_access, p.data));
        }
        assert_eq!(packets.len(), 10);
        packets
    };
    for max_b in [0, 1, 3] {
        for cut in [4, 5, 6] {
            let actual = encode(abr, true, true, max_b, cut, None, None, false);
            assert!(actual[cut as usize].1, "cut={cut}, max_b={max_b}");
            assert_eq!(
                actual,
                encode(abr, true, true, max_b, cut, Some(cut), None, false)
            );
        }
    }
    for packets in [
        encode(abr, true, false, 1, 4, None, None, false),
        encode(abr, false, true, 1, 4, None, None, false),
        encode(RateControl::Crf(27), true, true, 1, 4, None, None, false),
        encode(abr, true, true, 1, 4, None, Some(4), false),
        encode(abr, true, true, 1, 4, None, Some(5), false),
        encode(abr, true, true, 1, 4, None, None, true),
        encode(abr, true, true, 1, 9, None, None, false),
    ] {
        assert!(packets[1..].iter().all(|p| !p.1));
    }
    let requested = encode(abr, true, true, 1, 4, Some(5), None, false);
    assert!(!requested[4].1 && requested[5].1);
}

#[test]
fn live_layout_change_stops_reordering_and_requires_a_stable_successor() {
    let run = |enabled, returns: bool, rate_step| {
        let mut enc = H264Encoder::new(
            H264Config {
                profile: Profile::High,
                keyframe_interval: Some(60),
                tools: Tools {
                    mode_decision: true,
                    ..Default::default()
                },
                ..basic(RateControl::Abr {
                    bitrate: 480_000,
                    vbv_size: 480_000,
                })
            },
            size(),
            time(),
            time(),
        )
        .unwrap();
        enc.change(|c| c.mode = EncodingMode::Live).unwrap();
        enc.change(|c| c.tools.rdo = true).unwrap();
        enc.change(|c| c.b_frames = 1).unwrap();
        let mut policy = enc.config().search;
        policy.live_transitions = enabled;
        policy.groups.motion_floor = 0;
        policy.groups.live_motion_run = std::num::NonZeroU8::new(1);
        policy.groups.pair_qp = [51, 51];
        enc.change(|c| c.search = policy).unwrap();
        let mut pool = FramePool::new(size(), 4).unwrap();
        for n in 0..4 {
            if rate_step && n == 3 {
                enc.set_bitrate(240_000).unwrap();
            }
            let mut frame = pool.try_acquire().unwrap();
            let (y, stride) = frame.plane_mut(0).unwrap();
            let swapped = n == 2 || (n == 3 && !returns);
            for row in y.chunks_mut(stride).take(18) {
                for (x, v) in row.iter_mut().take(32).enumerate() {
                    *v = if (x < 16) ^ swapped { 32 } else { 192 };
                    if n > 0 {
                        *v += 6;
                    }
                }
            }
            let mut frame = frame.freeze();
            frame.pts = Some(Timestamp {
                ticks: n,
                time_base: time(),
            });
            enc.send(frame).unwrap();
        }
        enc.finish().unwrap();
        let mut out = Vec::new();
        while let Output::Ready(packet) = enc.receive().unwrap() {
            out.push((packet.timing.pts.unwrap(), packet.flags.random_access));
        }
        out
    };
    assert_eq!(
        run(false, false, false),
        [(0, true), (2, false), (1, false), (3, false)]
    );
    assert_eq!(
        run(true, false, false),
        [(0, true), (1, false), (2, true), (3, false)]
    );
    for (returns, step) in [(true, false), (false, true)] {
        assert_eq!(
            run(true, returns, step),
            [(0, true), (1, false), (2, false), (3, false)]
        );
    }
}

#[test]
fn a_requested_idr_closes_the_gop_in_every_preset() {
    let count = 90;
    for (mode, held) in [
        (EncodingMode::ZeroLatency, 0),
        (EncodingMode::Live, 10),
        (EncodingMode::Recording, 40),
    ] {
        // Every place within a group of B pictures, also twice in a row.
        for asked in [vec![17], vec![18], vec![19], vec![20], vec![30, 31]] {
            let case = format!("{mode:?} {asked:?}");
            let rate = RateControl::Abr {
                bitrate: 400_000,
                vbv_size: 400_000,
            };
            let mut config = H264Config::preset(mode, rate);
            config.keyframe_interval = Some(600);
            let mut e = H264Encoder::new(config, size(), time(), time()).unwrap();
            let mut pool = FramePool::new(size(), 64).unwrap();
            let mut packets = Vec::new();
            let mut last = 0;
            for n in 0..count {
                if asked.contains(&n) {
                    e.request_idr();
                }
                e.send(input(&mut pool, n, 60 + n as u8)).unwrap();
                while let Output::Ready(p) = e.receive().unwrap() {
                    let at = p.timing.pts.unwrap();
                    if asked.contains(&at) {
                        assert!(n - at <= held, "{case}: {} later", n - at);
                        last = n - at;
                    }
                    packets.push((at, p.timing.dts, p.flags.random_access));
                }
            }
            e.finish().unwrap();
            while let Output::Ready(p) = e.receive().unwrap() {
                packets.push((p.timing.pts.unwrap(), p.timing.dts, p.flags.random_access));
            }
            // The next queued pictures decide, so the wait is always the same.
            assert_eq!(last, held, "{case}");
            assert_eq!(packets.len() as i64, count);
            assert!(packets.is_sorted_by(|a, b| a.1 < b.1));
            let keys: Vec<_> = packets.iter().filter(|p| p.2).map(|p| p.0).collect();
            assert_eq!(keys, [&[0], &asked[..]].concat(), "{case}");
            for &key in &asked {
                let place = packets.iter().position(|p| p.0 == key).unwrap();
                assert!(packets[..place].iter().all(|p| p.0 < key), "{case}");
                assert!(packets[place..].iter().all(|p| p.0 >= key), "{case}");
            }
        }
    }
}
