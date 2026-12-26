//! Live control and submission invariants.
use wmedia_core::{Encoder, FramePool, Output, Session, SubmitError, TimeBase, Video};
use wmedia_h264_enc::{EncodingMode, Error, H264Config, H264Encoder, Profile, RateControl, Tools};

mod common;
use common::{Change, basic, rejected};

fn size() -> Video {
    Video {
        width: 64.try_into().unwrap(),
        height: 48.try_into().unwrap(),
    }
}
fn live(mode: RateControl) -> H264Encoder {
    let tb = TimeBase::new(1, 30).unwrap();
    H264Encoder::new(
        H264Config {
            keyframe_interval: Some(4),
            ..basic(mode)
        },
        size(),
        tb,
        tb,
    )
    .unwrap()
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
    for profile in [Profile::Baseline, Profile::Main] {
        for mode_decision in [false, true] {
            let mut enc = H264Encoder::new(
                H264Config {
                    profile,
                    keyframe_interval: Some(60),
                    tools: Tools {
                        mode_decision,
                        ..Default::default()
                    },
                    ..basic(RateControl::Cqp(26))
                },
                size(),
                time,
                time,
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
    let mut enc = H264Encoder::new(
        H264Config {
            keyframe_interval: Some(60),
            slices: 2,
            tools: Tools {
                mode_decision: true,
                subpixel: true,
                ..Default::default()
            },
            ..basic(RateControl::Cqp(26))
        },
        size(),
        time,
        time,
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
        vbv_size: 240_000,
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
        vbv_size: 48,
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
    check_failure(Profile::Baseline, Tools::default());
    check_failure(
        Profile::Main,
        Tools {
            subpixel: true,
            mode_decision: true,
            spatial_aq: true,
            ..Default::default()
        },
    );
}

fn check_failure(profile: Profile, tools: Tools) {
    let tb = TimeBase::new(1, 30).unwrap();
    let mode = RateControl::Cbr {
        bitrate: 48000,
        vbv_size: 1600,
    };
    let enc = H264Encoder::new(
        H264Config {
            profile,
            keyframe_interval: Some(4),
            tools,
            ..basic(mode)
        },
        size(),
        tb,
        tb,
    )
    .unwrap();
    reject_and_retry(enc);
    if profile == Profile::Main {
        reject_and_retry(
            H264Encoder::new(
                H264Config {
                    profile: Profile::High,
                    keyframe_interval: Some(4),
                    slices: 2,
                    tools,
                    ..basic(mode)
                },
                size(),
                tb,
                tb,
            )
            .unwrap(),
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
    let mut enc = H264Encoder::new(
        H264Config {
            keyframe_interval: Some(60),
            ..basic(RateControl::Cbr {
                bitrate: 100_001,
                vbv_size: 100_001,
            })
        },
        size(),
        interval,
        interval,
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
fn fractional_cbr_fills_a_one_frame_buffer_to_the_last_whole_byte() {
    let interval = TimeBase::new(1001, 60_000).unwrap();
    // At 4 Mbit/s the refill is 66,733 1/3 bits. Rounding the packet
    // up to 8,342 bytes would cost two bits more than a full buffer.
    let rate = RateControl::Cbr {
        bitrate: 4_000_000,
        vbv_size: 66_734,
    };
    let mut enc = H264Encoder::new(basic(rate), size(), interval, interval).unwrap();
    let mut pool = FramePool::new(size(), 1).unwrap();
    let frame = pool.try_acquire().unwrap().freeze();
    for _ in 0..6 {
        enc.send(frame.clone()).unwrap();
        let Output::Ready(p) = enc.receive().unwrap() else {
            panic!()
        };
        assert_eq!(p.data.len(), 8_341);
        let filler = wmedia_h264::nal::annex_b_units(&p.data).last().unwrap();
        assert!(matches!(filler, [0x0c, body @ .., 0x80] if body.iter().all(|&b| b == 0xff)));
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
            vbv_size: 120_000,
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
    check_cut(Profile::Baseline, Tools::default());
    check_cut(
        Profile::Main,
        Tools {
            subpixel: true,
            mode_decision: true,
            spatial_aq: true,
            ..Default::default()
        },
    );
}

fn check_cut(profile: Profile, tools: Tools) {
    let tb = TimeBase::new(1, 30).unwrap();
    let mut enc = H264Encoder::new(
        H264Config {
            profile,
            keyframe_interval: Some(90),
            tools,
            ..basic(RateControl::Cbr {
                bitrate: 60_000,
                vbv_size: 12_000,
            })
        },
        size(),
        tb,
        tb,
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
    let tools = Tools::default();
    let mut enc = H264Encoder::new(
        H264Config {
            profile: Profile::Main,
            keyframe_interval: Some(60),
            tools,
            ..basic(RateControl::Cqp(28))
        },
        size(),
        tb,
        tb,
    )
    .unwrap();
    let config = AvcConfig::new(&enc.stream().codec.init_data).unwrap();
    assert_eq!(config.record()[1], 77);
    assert_eq!(config.sps().size(), Some(size()));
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
    let high = |n: u8| {
        H264Encoder::new(
            H264Config {
                profile: Profile::High,
                keyframe_interval: Some(60),
                slices: n,
                ..basic(RateControl::Cqp(28))
            },
            size(),
            tb,
            tb,
        )
    };
    assert!(high(0).is_err());
    assert!(high(4).is_err());
    let mut enc = high(3).unwrap();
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
    let tools = Tools {
        subpixel: true,
        mode_decision: true,
        spatial_aq: true,
        ..Default::default()
    };
    let open = || {
        H264Encoder::new(
            H264Config {
                profile: Profile::High,
                keyframe_interval: Some(20),
                slices: 3,
                tools,
                ..basic(RateControl::Cbr {
                    bitrate: 240000,
                    vbv_size: 32000,
                })
            },
            size(),
            tb,
            tb,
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
        b.change(|c| c.threads.pool = (i % 3 != 0).then(|| workers.clone()))
            .unwrap();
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

#[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
#[test]
fn pooled_pan_survives_retries_and_moving_slice_boundaries() {
    use wmedia_h264::{
        bits::BitReader,
        nal::{split_annex_b, unescape},
    };

    let size = Video {
        width: 254.try_into().unwrap(),
        height: 254.try_into().unwrap(),
    };
    let tb = TimeBase::new(1, 30).unwrap();
    let run = |pool, reject| {
        let mut config = H264Config {
            profile: Profile::High,
            slices: 2,
            ..basic(RateControl::Abr {
                bitrate: 300_000,
                vbv_size: 12_000,
            })
        };
        config.search.balance_slices = true;
        config.threads.pool = pool;
        let mut enc = H264Encoder::new(config, size, tb, tb).unwrap();
        let mut input = FramePool::new(size, 1).unwrap();
        let mut packets = Vec::new();
        for i in 0..4 {
            if reject && i == 1 {
                let mut noise = input.try_acquire().unwrap();
                let mut rng = 42u32;
                for v in noise.plane_mut(0).unwrap().0 {
                    rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                    *v = (rng >> 24) as u8;
                }
                assert!(matches!(
                    enc.send(noise.freeze()),
                    Err(SubmitError::Failed(_, Error::BufferExceeded))
                ));
            }
            if i == 2 {
                enc.request_idr();
            }
            // Pan the textured half, then move it across the slice boundary.
            let mut frame = input.try_acquire().unwrap();
            let (data, stride) = frame.plane_mut(0).unwrap();
            for (y, row) in data.chunks_mut(stride).enumerate() {
                for (x, v) in row.iter_mut().enumerate() {
                    let q = (x + 64 * (i % 2)) / 4;
                    *v = if (y < 128) == (i >= 2) {
                        ((q * 31 + y / 4 * 17 + q / 7 * 53) % 192 + x % 4 * 16) as u8
                    } else {
                        128
                    };
                }
            }
            enc.send(frame.freeze()).unwrap();
            let Output::Ready(p) = enc.receive().unwrap() else {
                panic!()
            };
            #[cfg(feature = "residual-stats")]
            if i == 0 {
                assert!(enc.picture_stats().unwrap().retries > 0);
            }
            packets.push(p.data);
        }
        packets
    };
    let expected = run(None, false);
    let boundary = |packet: &[u8]| {
        let second = split_annex_b(packet)
            .unwrap()
            .into_iter()
            .filter(|unit| matches!(unit[0] & 31, 1 | 5))
            .nth(1)
            .unwrap();
        BitReader::new(&unescape(&second[1..]).unwrap())
            .ue()
            .unwrap()
    };
    assert_ne!(boundary(&expected[0]), boundary(&expected[2]));
    let pool = std::sync::Arc::new(
        rayon_core::ThreadPoolBuilder::new()
            .num_threads(2)
            .build()
            .unwrap(),
    );
    std::thread::scope(|scope| {
        let pooled = scope.spawn(|| run(Some(pool.clone()), true));
        let nested = pool.install(|| run(Some(pool.clone()), false));
        assert!(nested == expected);
        assert!(pooled.join().unwrap() == expected);
    });
}

#[test]
fn abr_respects_credit_without_padding_and_restarts_deterministically() {
    let mut enc = live(RateControl::Abr {
        bitrate: 240_000,
        vbv_size: 240_000,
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
        vbv_size: 48,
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
        vbv_size: 120_000,
    };
    for (mode, profile, mode_decision, valid) in [
        (abr, Profile::Baseline, true, true),
        (abr, Profile::Baseline, false, false),
        (abr, Profile::Main, true, false),
        (RateControl::Cqp(30), Profile::Baseline, true, false),
        (
            RateControl::Cbr {
                bitrate: 120_000,
                vbv_size: 120_000,
            },
            Profile::Baseline,
            true,
            false,
        ),
    ] {
        let tools = Tools {
            mode_decision,
            ..Default::default()
        };
        let mut enc = H264Encoder::new(
            H264Config {
                profile,
                keyframe_interval: Some(10),
                tools,
                ..basic(mode)
            },
            size(),
            time,
            time,
        )
        .unwrap();
        let mut policy = wmedia_h264_enc::tuning::VbvSkip::default();
        policy.reserve_idr = true;
        let mut tuning = enc.config().search;
        tuning.vbv_skip = Some(policy);
        assert_eq!(enc.change(|c| c.search = tuning).is_ok(), valid);
        let accepted = enc.config().search;
        policy.after_overflow = true;
        tuning.vbv_skip = Some(policy);
        assert_eq!(
            rejected(enc.change(|c| c.search = tuning)),
            "vbv_skip.reserve_idr"
        );
        assert_eq!(enc.config().search, accepted);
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
        vbv_size: 2400,
    };
    let mut enc = H264Encoder::new(
        H264Config {
            keyframe_interval: Some(5),
            slices: 2,
            tools: Tools {
                mode_decision: true,
                ..Default::default()
            },
            ..basic(rate)
        },
        size,
        time,
        time,
    )
    .unwrap();
    let mut policy = wmedia_h264_enc::tuning::VbvSkip::default();
    policy.reserve_idr = true;
    policy.max_rmse = 16;
    let mut tuning = enc.config().search;
    tuning.vbv_skip = Some(policy);
    enc.change(|c| c.search = tuning).unwrap();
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
    let mut enc = H264Encoder::new(
        H264Config {
            keyframe_interval: Some(30),
            ..basic(RateControl::Abr {
                bitrate: 160_000,
                vbv_size: 160_000,
            })
        },
        size,
        base,
        base,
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

    for mode in [EncodingMode::ZeroLatency, EncodingMode::Live] {
        let mut enc = live(RateControl::Cbr {
            bitrate: 240_000,
            vbv_size: 240_000,
        });
        enc.change(|c| c.mode = mode).unwrap();
        let stream = enc.stream().clone();
        assert_eq!(
            AvcConfig::new(&stream.codec.init_data).unwrap().sps().level,
            12
        );
        enc.set_bitrate(384_000).unwrap();
        assert_eq!(rejected(enc.set_bitrate(384_001)), "bitrate");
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
    let size = Video {
        width: 320.try_into().unwrap(),
        height: 240.try_into().unwrap(),
    };
    let time = TimeBase::new(1, 10).unwrap();
    let rate = RateControl::Abr {
        bitrate: 200_000,
        vbv_size: 200_000,
    };
    let mut enc = H264Encoder::new(
        H264Config {
            profile: Profile::High,
            keyframe_interval: Some(20),
            ..basic(rate)
        },
        size,
        time,
        time,
    )
    .unwrap();
    let level = |enc: &H264Encoder| {
        AvcConfig::new(&enc.stream().codec.init_data)
            .unwrap()
            .sps()
            .level
    };
    enc.change(|c| c.mode = EncodingMode::Recording).unwrap();
    enc.change(|c| c.b_frames = 3).unwrap();
    assert_eq!(level(&enc), 11);
    assert_eq!(rejected(enc.set_bitrate(240_001)), "bitrate");
    enc.change(|c| c.b_pyramid = true).unwrap(); // 4 × 300 MBs exceed the 900 MB DPB of 1.1
    assert_eq!(level(&enc), 12);
    enc.set_bitrate(480_000).unwrap();
    enc.reset().unwrap(); // discards a change that no picture has used
    assert_eq!(enc.config().rate, rate);
    enc.set_bitrate(480_000).unwrap();
    enc.change(|c| c.b_pyramid = false).unwrap();
    assert_eq!(level(&enc), 12);
    enc.change(|c| (c.b_frames, c.rate) = (0, rate)).unwrap();
    assert_eq!(level(&enc), 11);
}
