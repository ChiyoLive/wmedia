//! Live control and submission invariants.
use wmedia_core::{Encoder, FramePool, Output, Session, SubmitError, TimeBase, Video};
use wmedia_h264_enc::{CodingTools, Entropy, Error, H264Encoder, RateControl};

fn size() -> Video {
    Video {
        width: 64.try_into().unwrap(),
        height: 48.try_into().unwrap(),
    }
}
fn live(mode: RateControl) -> H264Encoder {
    let tb = TimeBase::new(1, 30).unwrap();
    H264Encoder::live(size(), tb, tb, 4, mode).unwrap()
}
fn drain(enc: &mut H264Encoder) -> (bool, usize) {
    let Output::Ready(p) = enc.receive().unwrap() else {
        panic!()
    };
    (p.flags.random_access, p.data.len())
}

#[cfg(feature = "residual-stats")]
#[test]
fn single_slice_mode_decision_skips_before_full_motion_search() {
    let time = TimeBase::new(1, 30).unwrap();
    let mut pool = FramePool::new(size(), 1).unwrap();
    let mut frame = pool.try_acquire().unwrap();
    for plane in 0..3 {
        frame.plane_mut(plane).unwrap().0.fill(128);
    }
    let frame = frame.freeze();
    for entropy in [Entropy::Cavlc, Entropy::Cabac] {
        for mode_decision in [false, true] {
            let mut enc = H264Encoder::with_tools(
                size(),
                time,
                time,
                60,
                RateControl::Cqp(26),
                CodingTools {
                    entropy,
                    mode_decision,
                    ..Default::default()
                },
            )
            .unwrap();
            for _ in 0..2 {
                enc.send(frame.clone()).unwrap();
                drain(&mut enc);
            }
            let p = enc.picture_stats().unwrap();
            assert_eq!(p.skips, p.blocks);
            assert_eq!(p.searches, if mode_decision { 0 } else { p.blocks });
        }
    }
}

#[cfg(feature = "residual-stats")]
#[test]
fn diagnostics_follow_the_committed_cavlc_picture() {
    let time = TimeBase::new(1, 30).unwrap();
    let mut enc = H264Encoder::with_slices(
        size(),
        time,
        time,
        60,
        RateControl::Cqp(26),
        CodingTools {
            mode_decision: true,
            subpixel: true,
            ..Default::default()
        },
        2.try_into().unwrap(),
    )
    .unwrap();
    let mut pool = FramePool::new(size(), 1).unwrap();
    let mut frame = pool.try_acquire().unwrap();
    for i in 0..3 {
        let (data, stride) = frame.plane_mut(i).unwrap();
        for (y, row) in data.chunks_mut(stride).enumerate() {
            for (x, value) in row.iter_mut().enumerate() {
                *value = ((x * 5 + y * 11) % 128 + 64) as u8;
            }
        }
    }
    let frame = frame.freeze();
    assert!(enc.picture_stats().is_none());
    enc.send(frame.clone()).unwrap();
    let (_, bytes) = drain(&mut enc);
    let s = enc.picture_stats().unwrap();
    assert_eq!((s.blocks, s.intra, s.skips, s.searches), (12, 12, 0, 0));
    assert_eq!((s.initial_qp, s.retries), (26, 0));
    assert!(s.residual_q8[0] > 0 && s.residual_q8[3] > 0);
    assert_eq!(s.residual_q8[1..3], [0, 0]);
    assert!(s.residual_q8.iter().sum::<u64>() <= bytes as u64 * 2048);
    assert!(enc.residual_bits_q8().is_none());
    enc.send(frame).unwrap();
    drain(&mut enc);
    let p = enc.picture_stats().unwrap();
    assert_eq!(p.blocks, 12);
    assert!(p.skips > 0 && p.skips + p.intra <= p.blocks);
    assert!(p.improvements <= p.searches && p.refinements <= p.searches);
    enc.reset().unwrap();
    assert!(enc.picture_stats().is_none());
}

#[test]
fn idr_survives_backpressure_and_restarts_gop() {
    let mut enc = live(RateControl::Cqp(27));
    let mut pool = FramePool::new(size(), 1).unwrap();
    let frame = pool.try_acquire().unwrap().freeze();
    enc.send(frame.clone()).unwrap();
    let (key, bytes) = drain(&mut enc);
    assert!(key);
    enc.send(frame.clone()).unwrap();
    enc.request_idr();
    let Err(SubmitError::Full(retry)) = enc.send(frame.clone()) else {
        panic!()
    };
    let (key, p) = drain(&mut enc);
    assert!(!key && p < bytes);
    enc.send(retry).unwrap();
    assert!(drain(&mut enc).0);
    for expected in [false, false, false, true, false] {
        enc.send(frame.clone()).unwrap();
        assert_eq!(drain(&mut enc).0, expected);
    }
    enc.reset().unwrap();
    enc.send(frame).unwrap();
    assert!(drain(&mut enc).0);
}

#[test]
fn change_rate_without_reopening_or_rewriting_queued_packet() {
    let mut enc = live(RateControl::Cbr {
        bitrate: 240_000,
        vbv_buffer: 240_000,
    });
    let mut pool = FramePool::new(size(), 1).unwrap();
    let frame = pool.try_acquire().unwrap().freeze();
    enc.send(frame.clone()).unwrap();
    enc.set_bitrate(120_000).unwrap();
    assert!(enc.set_bitrate(0).is_err());
    assert_eq!(drain(&mut enc), (true, 1000));
    for i in 1..=60 {
        enc.send(frame.clone()).unwrap();
        assert_eq!(drain(&mut enc), (i % 4 == 0, 500));
    }
    let mut limited = live(RateControl::Cbr {
        bitrate: 1440,
        vbv_buffer: 48,
    });
    let Err(SubmitError::Failed(_, Error::BufferExceeded)) = limited.send(frame) else {
        panic!()
    };
    assert!(limited.reconstruction().is_none());
    assert!(matches!(limited.receive(), Ok(Output::NeedInput)));
}

#[test]
fn crf_adjusts_for_detail() {
    let mut enc = live(RateControl::Crf(28));
    assert!(enc.set_bitrate(1).is_err());
    let mut pool = FramePool::new(size(), 1).unwrap();
    enc.send(pool.try_acquire().unwrap().freeze()).unwrap();
    let flat = enc.last_qp();
    drain(&mut enc);
    let mut noisy = pool.try_acquire().unwrap();
    for row in noisy.plane_mut(0).unwrap().0.as_chunks_mut::<2>().0 {
        row[1] = 255;
    }
    enc.request_idr();
    enc.send(noisy.freeze()).unwrap();
    assert!(enc.last_qp() > flat);
}

#[test]
fn failed_reencode_keeps_last_reference_and_pending_request() {
    check_failure(CodingTools::default());
    check_failure(CodingTools {
        entropy: Entropy::Cabac,
        subpixel: true,
        mode_decision: true,
        variance_aq: true,
    });
}

fn check_failure(tools: CodingTools) {
    let tb = TimeBase::new(1, 30).unwrap();
    let mode = RateControl::Cbr {
        bitrate: 48000,
        vbv_buffer: 1600,
    };
    let enc = H264Encoder::with_tools(size(), tb, tb, 4, mode, tools).unwrap();
    reject_and_retry(enc);
    if tools.entropy == Entropy::Cabac {
        reject_and_retry(
            H264Encoder::high(size(), tb, tb, 4, mode, tools, 2.try_into().unwrap()).unwrap(),
        );
    }
}

fn reject_and_retry(mut enc: H264Encoder) {
    let mut pool = FramePool::new(size(), 1).unwrap();
    let flat = pool.try_acquire().unwrap().freeze();
    enc.send(flat).unwrap();
    drain(&mut enc);
    let before = enc.reconstruction().unwrap()[0].data.to_vec();
    let mut noisy = pool.try_acquire().unwrap();
    let mut rng = 42u32;
    for i in 0..3 {
        for v in noisy.plane_mut(i).unwrap().0 {
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            *v = (rng >> 24) as u8;
        }
    }
    enc.request_idr();
    assert!(matches!(
        enc.send(noisy.freeze()),
        Err(SubmitError::Failed(_, Error::BufferExceeded))
    ));
    assert_eq!(enc.reconstruction().unwrap()[0].data, before);
    let mut retry = pool.try_acquire().unwrap();
    for i in 0..3 {
        retry.plane_mut(i).unwrap().0.fill(0);
    }
    enc.send(retry.freeze()).unwrap();
    assert!(drain(&mut enc).0);
}

#[test]
fn fractional_rate_tracks_total_budget() {
    let interval = TimeBase::new(1001, 30000).unwrap();
    let mut enc = H264Encoder::live(
        size(),
        interval,
        interval,
        60,
        RateControl::Cbr {
            bitrate: 100_001,
            vbv_buffer: 100_001,
        },
    )
    .unwrap();
    let mut pool = FramePool::new(size(), 1).unwrap();
    let frame = pool.try_acquire().unwrap().freeze();
    let mut bits = 0u64;
    for t in 1..=120 {
        enc.send(frame.clone()).unwrap();
        bits += drain(&mut enc).1 as u64 * 8;
        let target = t * 100_001 * 1001 / 30000;
        assert!(bits.abs_diff(target) < 8);
    }
}

#[test]
fn simultaneous_idr_and_rate_cut_survive_backpressure() {
    let mut pool = FramePool::new(size(), 1).unwrap();
    let mut image = pool.try_acquire().unwrap();
    let (luma, stride) = image.plane_mut(0).unwrap();
    for (y, row) in luma.chunks_exact_mut(stride).enumerate() {
        for (x, v) in row.iter_mut().enumerate() {
            *v = ((x * 13) ^ (y * 73)) as u8;
        }
    }
    let frame = image.freeze();
    let run = |cut: bool| {
        let mut enc = live(RateControl::Cbr {
            bitrate: 120_000,
            vbv_buffer: 120_000,
        });
        enc.send(frame.clone()).unwrap();
        enc.request_idr();
        if cut {
            enc.set_bitrate(90_000).unwrap();
            enc.set_bitrate(60_000).unwrap();
            assert!(enc.set_bitrate(0).is_err());
        }
        let Err(SubmitError::Full(f)) = enc.send(frame.clone()) else {
            panic!()
        };
        let first = drain(&mut enc);
        enc.send(f).unwrap();
        let (key, n) = drain(&mut enc);
        assert!(key);
        (first, enc.last_qp().unwrap(), n)
    };
    let control = run(false);
    let cut = run(true);
    assert_eq!(control.0, cut.0);
    assert!(
        cut.1 > control.1 && cut.2 < control.2,
        "{control:?} vs {cut:?}"
    );
}

#[test]
fn skips_preserve_headroom_for_a_cut_and_vbv_retries() {
    check_cut(CodingTools::default());
    check_cut(CodingTools {
        entropy: Entropy::Cabac,
        subpixel: true,
        mode_decision: true,
        variance_aq: true,
    });
}

fn check_cut(tools: CodingTools) {
    let tb = TimeBase::new(1, 30).unwrap();
    let mut enc = H264Encoder::with_tools(
        size(),
        tb,
        tb,
        90,
        RateControl::Cbr {
            bitrate: 60_000,
            vbv_buffer: 12_000,
        },
        tools,
    )
    .unwrap();
    let mut pool = FramePool::new(size(), 1).unwrap();
    let mut flat = pool.try_acquire().unwrap();
    for i in 0..3 {
        flat.plane_mut(i).unwrap().0.fill(128);
    }
    let flat = flat.freeze();
    for _ in 0..40 {
        enc.send(flat.clone()).unwrap();
        assert_eq!(drain(&mut enc).1, 250);
    }
    let prior = enc.last_qp().unwrap();
    assert!(prior >= 20);
    drop(flat);
    let mut detail = pool.try_acquire().unwrap();
    let mut rng = 123u32;
    for p in detail.plane_mut(0).unwrap().0 {
        rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
        *p = (rng >> 24) as u8;
    }
    for i in [1, 2] {
        detail.plane_mut(i).unwrap().0.fill(128);
    }
    let detail = detail.freeze();
    let mut credit = 12_000;
    for t in 0..20 {
        enc.send(detail.clone()).unwrap();
        let (idr, n) = drain(&mut enc);
        assert!(!idr);
        if t == 0 {
            assert!(enc.last_qp().unwrap() > prior);
        }
        assert!(n * 8 <= credit);
        credit = (credit - n * 8 + 2_000).min(12_000);
    }
}

#[test]
fn main_profile_and_packet_conversion_survive_reset() {
    use wmedia_h264::avc::AvcConfig;

    let tb = TimeBase::new(1, 30).unwrap();
    let tools = CodingTools {
        entropy: Entropy::Cabac,
        ..CodingTools::default()
    };
    let mut enc = H264Encoder::with_tools(size(), tb, tb, 60, RateControl::Cqp(28), tools).unwrap();
    let config = AvcConfig::new(&enc.stream().codec.init_data).unwrap();
    assert_eq!(config.record()[1], 77);
    assert_eq!(config.info().size, size());
    let mut pool = FramePool::new(size(), 1).unwrap();
    let mut idr = None;
    for _ in 0..2 {
        enc.reset().unwrap();
        for i in 0..3 {
            enc.send(pool.try_acquire().unwrap().freeze()).unwrap();
            let Output::Ready(p) = enc.receive().unwrap() else {
                panic!()
            };
            assert_eq!(p.flags.random_access, i == 0);
            assert!(!config.sample(&p.data, i == 0).unwrap().is_empty());
            if i == 0 {
                assert_eq!(idr.get_or_insert_with(|| p.data.clone()), &p.data);
            }
        }
    }
}

#[test]
fn high_slice_addresses_and_limits() {
    let tb = TimeBase::new(1, 60).unwrap();
    let high = |n: u8, tools| {
        H264Encoder::high(
            size(),
            tb,
            tb,
            60,
            RateControl::Cqp(28),
            tools,
            n.try_into().unwrap(),
        )
    };
    let tools = CodingTools {
        entropy: Entropy::Cabac,
        ..CodingTools::default()
    };
    assert!(high(4, tools).is_err());
    assert!(high(1, CodingTools::default()).is_err());
    let mut enc = high(3, tools).unwrap();
    let mut pool = FramePool::new(size(), 1).unwrap();
    for idr in [true, false] {
        enc.send(pool.try_acquire().unwrap().freeze()).unwrap();
        let Output::Ready(p) = enc.receive().unwrap() else {
            panic!()
        };
        let units = wmedia_h264::nal::split_annex_b(&p.data).unwrap();
        let first = units
            .iter()
            .filter(|n| n[0] & 31 == if idr { 5 } else { 1 })
            .map(|n| {
                let raw = wmedia_h264::nal::unescape(&n[1..]).unwrap();
                wmedia_h264::bits::BitReader::new(&raw).ue().unwrap()
            })
            .collect::<Vec<_>>();
        assert_eq!(first, [0, 4, 8]);
    }
}

#[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
#[test]
fn pool_can_change_between_frames_without_changing_packets() {
    use std::sync::Arc;
    let workers = Arc::new(
        rayon_core::ThreadPoolBuilder::new()
            .num_threads(2)
            .build()
            .unwrap(),
    );
    let tb = TimeBase::new(1, 30).unwrap();
    let tools = CodingTools {
        entropy: Entropy::Cabac,
        subpixel: true,
        mode_decision: true,
        variance_aq: true,
    };
    let open = || {
        H264Encoder::high(
            size(),
            tb,
            tb,
            20,
            RateControl::Cbr {
                bitrate: 240000,
                vbv_buffer: 32000,
            },
            tools,
            3.try_into().unwrap(),
        )
        .unwrap()
    };
    let (mut a, mut b) = (open(), open());
    let mut source = FramePool::new(size(), 1).unwrap();
    for i in 0..25 {
        let mut frame = source.try_acquire().unwrap();
        for (j, p) in frame.plane_mut(0).unwrap().0.iter_mut().enumerate() {
            *p = (j * 31 + i * 11) as u8;
        }
        let frame = frame.freeze();
        b.set_slice_pool((i % 3 != 0).then(|| workers.clone()));
        let encode = |enc: &mut H264Encoder| {
            if i == 11 {
                enc.request_idr();
                enc.set_bitrate(120000).unwrap();
            }
            enc.send(frame.clone()).unwrap();
            let Output::Ready(p) = enc.receive().unwrap() else {
                panic!()
            };
            p.data
        };
        assert_eq!(encode(&mut a), encode(&mut b));
        assert_eq!(
            a.reconstruction().unwrap()[0].data,
            b.reconstruction().unwrap()[0].data
        );
    }
}

#[test]
fn abr_respects_credit_without_padding_and_restarts_deterministically() {
    let mut enc = live(RateControl::Abr {
        bitrate: 240_000,
        vbv_buffer: 240_000,
    });
    let mut pool = FramePool::new(size(), 1).unwrap();
    let frame = pool.try_acquire().unwrap().freeze();
    enc.send(frame.clone()).unwrap();
    let first = drain(&mut enc);
    assert!(first.0 && first.1 < 1000);
    enc.set_bitrate(120_000).unwrap();
    assert!(enc.set_bitrate(0).is_err());
    for _ in 0..10 {
        enc.send(frame.clone()).unwrap();
        assert!(drain(&mut enc).1 < 500);
    }
    enc.set_bitrate(240_000).unwrap();
    enc.reset().unwrap();
    enc.send(frame.clone()).unwrap();
    assert_eq!(drain(&mut enc), first);
    let mut limited = live(RateControl::Abr {
        bitrate: 1440,
        vbv_buffer: 48,
    });
    assert!(matches!(
        limited.send(frame),
        Err(SubmitError::Failed(_, Error::BufferExceeded))
    ));
    assert!(limited.reconstruction().is_none());
}

#[test]
fn idr_reserve_requires_immediate_cavlc_abr_mode_decisions() {
    let time = TimeBase::new(1, 30).unwrap();
    let abr = RateControl::Abr {
        bitrate: 120_000,
        vbv_buffer: 120_000,
    };
    for (mode, entropy, mode_decision, valid) in [
        (abr, Entropy::Cavlc, true, true),
        (abr, Entropy::Cavlc, false, false),
        (abr, Entropy::Cabac, true, false),
        (RateControl::Cqp(30), Entropy::Cavlc, true, false),
        (
            RateControl::Cbr {
                bitrate: 120_000,
                vbv_buffer: 120_000,
            },
            Entropy::Cavlc,
            true,
            false,
        ),
    ] {
        let tools = CodingTools {
            entropy,
            mode_decision,
            ..Default::default()
        };
        let mut enc = H264Encoder::with_tools(size(), time, time, 10, mode, tools).unwrap();
        let mut policy = wmedia_h264_enc::tuning::VbvSkip::default();
        policy.reserve_idr = true;
        let mut tuning = enc.tuning();
        tuning.vbv_skip = Some(policy);
        assert_eq!(enc.set_tuning(tuning).is_ok(), valid);
        let accepted = enc.tuning();
        policy.after_overflow = true;
        tuning.vbv_skip = Some(policy);
        assert_eq!(enc.set_tuning(tuning), Err(Error::Range));
        assert_eq!(enc.tuning(), accepted);
    }
}

#[test]
fn rejected_motion_does_not_change_abr_or_the_next_refresh() {
    let size = Video {
        width: 66.try_into().unwrap(),
        height: 50.try_into().unwrap(),
    };
    let time = TimeBase::new(1, 30).unwrap();
    let rate = RateControl::Abr {
        bitrate: 18_000,
        vbv_buffer: 2400,
    };
    let mut enc = H264Encoder::with_slices(
        size,
        time,
        time,
        5,
        rate,
        CodingTools {
            mode_decision: true,
            ..Default::default()
        },
        2.try_into().unwrap(),
    )
    .unwrap();
    let mut policy = wmedia_h264_enc::tuning::VbvSkip::default();
    policy.reserve_idr = true;
    policy.max_rmse = 16;
    let mut tuning = enc.tuning();
    tuning.vbv_skip = Some(policy);
    enc.set_tuning(tuning).unwrap();
    let mut pool = FramePool::new(size, 1).unwrap();
    let mut run = |reject| {
        enc.reset().unwrap();
        let mut packets = Vec::new();
        let mut credit = 2400;
        for (n, luma) in [80, 80, 80, 112, 112, 112, 112, 160]
            .into_iter()
            .enumerate()
        {
            if reject && n == 3 {
                let mut noise = pool.try_acquire().unwrap();
                let mut rng = 42u32;
                for i in 0..3 {
                    for sample in noise.plane_mut(i).unwrap().0 {
                        rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                        *sample = (rng >> 24) as u8;
                    }
                }
                assert!(matches!(
                    enc.send(noise.freeze()),
                    Err(SubmitError::Failed(_, Error::BufferExceeded))
                ));
                assert_eq!(enc.in_flight(), 0);
            }
            let mut frame = pool.try_acquire().unwrap();
            let (plane, stride) = frame.plane_mut(0).unwrap();
            for row in plane.chunks_mut(stride) {
                for (x, pixel) in row.iter_mut().enumerate() {
                    *pixel = luma + (x % 16) as u8 * 3;
                }
            }
            for i in 1..3 {
                frame.plane_mut(i).unwrap().0.fill(128);
            }
            let mut frame = frame.freeze();
            frame.pts = Some(wmedia_core::Timestamp {
                ticks: n as i64,
                time_base: time,
            });
            enc.send(frame).unwrap();
            let Output::Ready(p) = enc.receive().unwrap() else {
                panic!()
            };
            assert_eq!(p.timing.pts, Some(n as i64));
            assert_eq!(p.timing.dts, p.timing.pts);
            assert_eq!(p.flags.random_access, n % 5 == 0);
            let bits = p.data.len() * 8;
            assert!(bits <= credit);
            credit = (credit - bits + 600).min(2400);
            packets.push((enc.last_qp().unwrap(), p.data));
        }
        packets
    };
    let baseline = run(false);
    assert!(baseline[3].0 > baseline[2].0);
    assert_eq!(run(true), baseline);
}

#[test]
fn abr_limits_surplus_on_nearly_static_input() {
    let size = Video {
        width: 320.try_into().unwrap(),
        height: 240.try_into().unwrap(),
    };
    let base = TimeBase::new(1, 60).unwrap();
    let mut enc = H264Encoder::live(
        size,
        base,
        base,
        30,
        RateControl::Abr {
            bitrate: 160_000,
            vbv_buffer: 160_000,
        },
    )
    .unwrap();
    let mut pool = FramePool::new(size, 1).unwrap();
    let mut initial = 0;
    for i in 0..64 {
        let mut frame = pool.try_acquire().unwrap();
        frame.plane_mut(0).unwrap().0[0..16].fill(if i % 2 == 0 { 255 } else { 0 });
        enc.send(frame.freeze()).unwrap();
        drain(&mut enc);
        let qp = enc.last_qp().unwrap();
        if i == 0 {
            initial = qp;
        }
        assert!(qp + 2 >= initial);
    }
}

#[test]
fn level_limits_apply_to_immediate_and_queued_bitrate_changes() {
    use wmedia_h264::avc::AvcConfig;
    use wmedia_h264_enc::EncodingMode;

    for mode in [EncodingMode::ZeroLatency, EncodingMode::Live] {
        let mut enc = live(RateControl::Cbr {
            bitrate: 240_000,
            vbv_buffer: 240_000,
        });
        enc.set_encoding_mode(mode).unwrap();
        let stream = enc.stream().clone();
        assert_eq!(
            AvcConfig::new(&stream.codec.init_data)
                .unwrap()
                .info()
                .level_idc,
            12
        );
        enc.set_bitrate(384_000).unwrap();
        assert_eq!(enc.set_bitrate(384_001), Err(Error::Range));
        let mut pool = FramePool::new(size(), 1).unwrap();
        enc.send(pool.try_acquire().unwrap().freeze()).unwrap();
        enc.finish().unwrap();
        assert_eq!(drain(&mut enc), (true, 1600));
        assert_eq!(enc.stream(), &stream);
    }
}

#[test]
fn layout_changes_cover_dpb_and_pending_vbv_requests() {
    use wmedia_h264::avc::AvcConfig;
    use wmedia_h264_enc::EncodingMode;
    let size = Video {
        width: 320.try_into().unwrap(),
        height: 240.try_into().unwrap(),
    };
    let time = TimeBase::new(1, 10).unwrap();
    let mut enc = H264Encoder::high(
        size,
        time,
        time,
        20,
        RateControl::Abr {
            bitrate: 200_000,
            vbv_buffer: 200_000,
        },
        CodingTools {
            entropy: Entropy::Cabac,
            ..Default::default()
        },
        1.try_into().unwrap(),
    )
    .unwrap();
    let level = |enc: &H264Encoder| {
        AvcConfig::new(&enc.stream().codec.init_data)
            .unwrap()
            .info()
            .level_idc
    };
    enc.set_encoding_mode(EncodingMode::Recording).unwrap();
    enc.set_max_b_frames(3).unwrap();
    assert_eq!(level(&enc), 11);
    assert_eq!(enc.set_bitrate(240_001), Err(Error::Range));
    enc.set_b_pyramid(true).unwrap(); // 4 × 300 MBs exceed the 900 MB DPB of 1.1
    assert_eq!(level(&enc), 12);
    enc.set_bitrate(480_000).unwrap();
    enc.set_b_pyramid(false).unwrap();
    assert_eq!(level(&enc), 12);
    enc.reset().unwrap(); // discard the queued raise
    enc.set_b_frames(false).unwrap();
    assert_eq!(level(&enc), 11);
}
