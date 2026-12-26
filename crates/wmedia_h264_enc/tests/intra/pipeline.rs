//! Check buffered frame ownership, control ordering and independent decoding.
use super::{Change, basic, compare_decode, rejected, size};
use rayon_core::{ThreadPool, ThreadPoolBuilder};
use std::sync::Arc;
use wmedia_core::{
    Encoder, Frame, FramePool, Output, Session, SubmitError, TimeBase, Timestamp, Yuv420p,
};
use wmedia_h264_enc::{
    EncodingMode, Error, H264Config, H264Encoder, PReferences, Profile, RateControl, Tools,
    tuning::{BChallengers, IntraClusters, MotionSearch, TemporalModel},
};

const W: u32 = 82;
const H: u32 = 54;
const N: usize = 78;
const RATE: u32 = 180_000;

fn threads(n: usize) -> Arc<ThreadPool> {
    Arc::new(ThreadPoolBuilder::new().num_threads(n).build().unwrap())
}
fn base() -> TimeBase {
    TimeBase::new(1, 30).unwrap()
}
fn abr() -> RateControl {
    RateControl::Abr {
        bitrate: RATE,
        vbv_size: RATE / 3,
    }
}
fn open(rate: RateControl, slices: u8) -> H264Encoder {
    let mut e = H264Encoder::new(
        H264Config {
            profile: Profile::High,
            keyframe_interval: Some(53),
            slices,
            tools: Tools {
                subpixel: true,
                mode_decision: true,
                spatial_aq: true,
                ..Default::default()
            },
            ..basic(rate)
        },
        size(W, H),
        base(),
        base(),
    )
    .unwrap();
    e.change(|c| {
        c.mode = if matches!(rate, RateControl::Abr { .. }) {
            EncodingMode::Live
        } else {
            EncodingMode::Recording
        }
    })
    .unwrap();
    e.change(|c| c.tools.rdo = true).unwrap();
    e.change(|c| c.tools.temporal_aq = !matches!(rate, RateControl::Cqp(_)))
        .unwrap();
    e.change(|c| c.b_frames = 3).unwrap();
    e.change(|c| c.p_references = PReferences::Two).unwrap();
    e.change(|c| c.b_pyramid = true).unwrap();
    let mut tuning = e.config().search;
    tuning.groups.full_span = true;
    tuning.groups.motion_floor = 0;
    tuning.groups.pair_qp = [45, 48];
    tuning.b_prediction.intra8x8 = true;
    tuning.b_prediction.partition_cost = Some(8);
    tuning.b_prediction.temporal_direct_min_qp = Some(0);
    tuning.b_prediction.temporal_8x8 = true;
    tuning.b_prediction.spatial_probe_percent = Some(90);
    tuning.b_prediction.deblock = true;
    tuning.merge_skipped_slices = true;
    e.change(|c| c.search = tuning).unwrap();
    e
}

fn frame(pool: &mut FramePool<Yuv420p>, n: usize) -> Frame<Yuv420p> {
    exposed_frame(pool, n, 0)
}

fn exposed_frame(pool: &mut FramePool<Yuv420p>, n: usize, lift: u8) -> Frame<Yuv420p> {
    let mut f = pool
        .try_acquire()
        .expect("published input must be released");
    let t = if (23..32).contains(&n) { 22 } else { n };
    for k in 0..3 {
        let (data, stride) = f.plane_mut(k).unwrap();
        let shift = usize::from(k != 0);
        for y in 0..(H as usize >> shift) {
            for x in 0..(W as usize >> shift) {
                let p = (x + t) % 40;
                let v = (p * 5 + y * 3 + ((x / 8 + y / 8) % 3) * 17) % 144;
                data[y * stride + x] = if k == 0 {
                    42 + v as u8 + lift
                } else {
                    100 + (v % 53) as u8
                };
            }
        }
    }
    let mut f = f.freeze();
    f.pts = Some(Timestamp {
        ticks: pts(n),
        time_base: base(),
    });
    f
}

fn pts(n: usize) -> i64 {
    (n * 3 + n / 5) as i64
}

#[derive(PartialEq, Eq)]
struct ResultSet {
    packets: Vec<(i64, i64, bool, u8, Vec<u8>)>,
    frames: Vec<Vec<u8>>,
}

fn run(e: &mut H264Encoder, rate: RateControl) -> ResultSet {
    run_with_source(e, rate, |i| i)
}

fn run_with_source(
    e: &mut H264Encoder,
    rate: RateControl,
    source: impl Fn(usize) -> usize,
) -> ResultSet {
    run_with_frames(e, rate, |pool, i| frame(pool, source(i)))
}

fn run_with_frames(
    e: &mut H264Encoder,
    rate: RateControl,
    generate: impl Fn(&mut FramePool<Yuv420p>, usize) -> Frame<Yuv420p>,
) -> ResultSet {
    let ahead = e.config().mode.lookahead();
    let delay = 1 + usize::from(e.config().b_pyramid);
    let mut sources = FramePool::new(size(W, H), ahead + 1).unwrap();
    let mut packets = Vec::new();
    let mut frames = vec![Vec::new(); N];
    let capacity = match rate {
        RateControl::Abr { vbv_size, .. } => u64::from(vbv_size),
        _ => 0,
    };
    let mut credit = capacity;
    let abr = matches!(rate, RateControl::Abr { .. });
    let mut reordered = 0;
    for i in 0..N + ahead {
        if i < N {
            if i == 12 || i == 63 {
                e.request_idr();
            }
            if abr && i == 35 {
                e.set_bitrate(RATE / 2).unwrap();
            }
            if abr && i == 52 {
                e.set_bitrate(RATE).unwrap();
            }
            let mut input = generate(&mut sources, i);
            input.pts = Some(Timestamp {
                ticks: pts(i),
                time_base: base(),
            });
            e.send(input).unwrap();
            assert_eq!(e.in_flight(), (i + 1).min(ahead + 1));
        } else if i == N {
            e.finish().unwrap();
        }
        if i < ahead {
            assert!(matches!(e.receive(), Ok(Output::NeedInput)));
            assert!(e.reconstruction().is_none());
            continue;
        }
        let Output::Ready(p) = e.receive().unwrap() else {
            panic!()
        };
        let next = packets.len();
        let dts = p.timing.dts.unwrap();
        assert_eq!(
            dts,
            if next < delay {
                next as i64 - delay as i64
            } else {
                pts(next - delay)
            }
        );
        let t = (0..N).find(|&k| pts(k) == p.timing.pts.unwrap()).unwrap();
        assert_eq!(e.in_flight(), (i + 1).min(N) - next - 1);
        if t != next {
            reordered += 1;
        }
        if matches!(t, 0 | 12 | 63) {
            assert!(p.flags.random_access);
        }
        if abr {
            let step = |x: usize| {
                if x < 35 {
                    0
                } else if x < 52 {
                    1
                } else {
                    2
                }
            };
            assert_eq!(step(t), step(next));
            let budget = if step(t) == 1 { RATE / 2 } else { RATE };
            credit = credit
                .checked_sub(p.data.len() as u64 * 8)
                .expect("packet exceeds VBV");
            credit = (credit + u64::from(budget / 30)).min(capacity);
        }
        assert!(frames[t].is_empty());
        for (k, plane) in e.reconstruction().unwrap().iter().enumerate() {
            let w = W as usize >> usize::from(k != 0);
            for row in plane.data.chunks_exact(plane.stride) {
                frames[t].extend_from_slice(&row[..w]);
            }
        }
        assert_eq!(frames[t].len(), (W * H * 3 / 2) as usize);
        packets.push((
            pts(t),
            dts,
            p.flags.random_access,
            e.last_qp().unwrap(),
            p.data.to_vec(),
        ));
        if i < N {
            assert!(matches!(e.receive(), Ok(Output::NeedInput)));
        }
    }
    assert!(matches!(e.receive(), Ok(Output::End)));
    assert!(reordered > 8);
    ResultSet { packets, frames }
}

#[test]
fn depth_one_matches_serial_and_deeper_queues_are_schedule_independent() {
    for rate in [RateControl::Crf(29), abr()] {
        let serial = run(&mut open(rate, 2), rate);
        let mut a = open(rate, 2);
        a.change(|c| c.threads.pool = Some(threads(3))).unwrap();
        a.change(|c| c.threads.pictures = Some(1)).unwrap();
        assert!(run(&mut a, rate) == serial);
        a.reset().unwrap();
        a.change(|c| c.threads.pictures = Some(6)).unwrap();
        let expected = run(&mut a, rate);
        a.reset().unwrap();
        assert!(run(&mut a, rate) == expected);
        let one = threads(1);
        let mut b = open(rate, 2);
        b.change(|c| c.threads.pool = Some(one.clone())).unwrap();
        b.change(|c| c.threads.pictures = Some(6)).unwrap();
        // Wait from a pool thread, with no other worker available.
        one.install(|| assert!(run(&mut b, rate) == expected));
    }
}

// Flat Recording uses weighted P headers and can retain four anchors.
// Keep repeated frames, changes of exposure, two forced IDRs and a partial
// bottom band in the same queue to exercise history publication and drain.
fn flat_recording(depth: u8, workers: usize, strategy: MotionSearch) -> ResultSet {
    let rate = RateControl::Crf(28);
    let mut e = open(rate, 4);
    e.change(|c| c.b_pyramid = false).unwrap();
    e.change(|c| c.p_references = PReferences::Auto).unwrap();
    let mut t = e.config().search;
    t.groups.full_span = strategy == MotionSearch::Hierarchical;
    t.groups.sparse_groups = t.groups.full_span;
    t.groups.motion_groups = true;
    if t.groups.full_span {
        use wmedia_h264_enc::tuning::{PanLimit, StepLimit};
        t.groups.step_limit = Some(StepLimit {
            percent: 6,
            pixels: 24.try_into().unwrap(),
        });
        t.groups.pan_limit = Some(PanLimit::AnchorPath {
            percent: 12,
            pixels: 48.try_into().unwrap(),
        });
        t.motion.thorough_anchors = true;
        t.b_prediction.inter_trellis = true;
    }
    t.motion.older_threshold = Some(64);
    t.motion.strategy = strategy;
    t.temporal_model = TemporalModel::Visibility;
    t.game_detail = true;
    t.qp.disposable_b = 8;
    t.inter8_rate = 19;
    t.inter4_trellis = true;
    t.local_trellis = true;
    t.disposable_repeat = Some(Default::default());
    e.change(|c| c.search = t).unwrap();
    if workers > 0 {
        e.change(|c| c.threads.pool = Some(threads(workers)))
            .unwrap();
        e.change(|c| c.threads.pictures = Some(depth)).unwrap();
    }
    run_with_frames(&mut e, rate, |pool, i| {
        let lift = match i {
            32..=43 => (i - 32) as u8 * 4,
            44..=55 => (55 - i) as u8 * 4,
            _ => 0,
        };
        exposed_frame(pool, i, lift)
    })
}

#[test]
fn weighted_flat_groups_preserve_history_across_frame_and_slice_workers() {
    for strategy in [
        MotionSearch::Local,
        MotionSearch::Hierarchical,
        MotionSearch::Thorough,
    ] {
        let serial = flat_recording(0, 0, strategy);
        assert!(flat_recording(1, 4, strategy) == serial);
        assert!(flat_recording(5, 1, strategy) == flat_recording(5, 4, strategy));
    }
}

#[test]
#[ignore = "requires external ffmpeg"]
fn weighted_flat_groups_match_decoder_after_pipeline_drain() {
    for strategy in [
        MotionSearch::Local,
        MotionSearch::Hierarchical,
        MotionSearch::Thorough,
    ] {
        let result = flat_recording(5, 4, strategy);
        compare_decode(
            result.packets.into_iter().flat_map(|p| p.4).collect(),
            &result.frames.concat(),
            W as usize,
            H as usize,
            &[0],
            N,
        );
    }
}

// Luma is flat in both pictures. Only the chroma offsets distinguish
// the two pairs of fully skipped P bands.
fn skipped_exposure(depth: u8) -> (Vec<u8>, Vec<u8>) {
    let mut e = open(RateControl::Crf(27), 4);
    e.change(|c| c.b_pyramid = false).unwrap();
    e.change(|c| c.threads.pool = Some(threads(4))).unwrap();
    e.change(|c| c.threads.pictures = Some(depth)).unwrap();
    let mut pool = FramePool::new(size(W, H), 2).unwrap();
    for n in 0..2 {
        let mut f = pool.try_acquire().unwrap();
        for p in 0..3 {
            let (data, stride) = f.plane_mut(p).unwrap();
            data.fill(128);
            if n == 1 && p == 1 {
                data[..16 * stride].fill(136);
                data[16 * stride..].fill(144);
            }
        }
        let mut f = f.freeze();
        f.pts = Some(Timestamp {
            ticks: pts(n),
            time_base: base(),
        });
        e.send(f).unwrap();
    }
    e.finish().unwrap();
    let mut stream = Vec::new();
    let mut frames = Vec::new();
    for n in 0..2 {
        let Output::Ready(packet) = e.receive().unwrap() else {
            panic!()
        };
        if n == 1 {
            let starts: Vec<_> = super::split_annex_b(&packet.data)
                .unwrap()
                .into_iter()
                .filter(|u| u[0] & 31 == 1)
                .map(|u| {
                    super::BitReader::new(&super::unescape(&u[1..]).unwrap())
                        .ue()
                        .unwrap()
                })
                .collect();
            assert_eq!(starts, [0, 2 * W.div_ceil(16)]);
        }
        stream.extend_from_slice(&packet.data);
        for (plane, width) in e.reconstruction().unwrap().iter().zip([W, W / 2, W / 2]) {
            for row in plane.data.chunks_exact(plane.stride) {
                frames.extend_from_slice(&row[..width as usize]);
            }
        }
    }
    assert!(matches!(e.receive(), Ok(Output::End)));
    (stream, frames)
}

#[test]
fn skipped_slices_merge_only_under_matching_chroma_weights() {
    assert!(skipped_exposure(0) == skipped_exposure(5));
}

#[test]
#[ignore = "requires external ffmpeg"]
fn weighted_skip_runs_match_decoder() {
    let (stream, frames) = skipped_exposure(5);
    compare_decode(stream, &frames, W as usize, H as usize, &[0], 2);
}

#[test]
fn measured_refresh_replaces_references_before_output() {
    // A short reservoir makes the first IDR expensive but still legal.
    // Exercise a forced refresh and bitrate steps with descendants queued.
    let rate = RateControl::Abr {
        bitrate: RATE,
        vbv_size: 40_000,
    };
    let encode = |depth, workers, enabled| {
        let mut e = open(rate, 2);
        let mut tune = e.config().search;
        tune.live_idr_budget = true;
        tune.live_idr_recheck = enabled;
        e.change(|c| c.search = tune).unwrap();
        e.change(|c| c.threads.pool = Some(threads(workers)))
            .unwrap();
        e.change(|c| c.threads.pictures = Some(depth)).unwrap();
        run(&mut e, rate)
    };
    let base = encode(0, 1, false);
    let measured = encode(0, 1, true);
    assert!(base.packets[0].3 < measured.packets[0].3);
    assert!(base.packets[0].4.len() > measured.packets[0].4.len());
    assert!(measured == encode(1, 2, true));
    let queued = encode(5, 1, true);
    assert!(queued.packets[0] == measured.packets[0]);
    assert!(queued == encode(5, 4, true));
}

#[test]
fn two_b_references_match_serial_and_parallel_submission() {
    let rate = RateControl::Crf(30);
    let create = || {
        let mut e = open(rate, 2);
        let mut tuning = e.config().search;
        tuning.groups.adaptive_pyramid = true;
        e.change(|c| c.search = tuning).unwrap();
        e
    };
    let mut serial = create();
    let expected = run(&mut serial, rate);
    let mut paired = create();
    paired
        .change(|c| c.threads.pool = Some(threads(3)))
        .unwrap();
    paired.change(|c| c.parallel_b_frames = true).unwrap();
    assert!(run(&mut paired, rate) == expected);
    let mut scheduled = create();
    scheduled
        .change(|c| c.threads.pool = Some(threads(4)))
        .unwrap();
    scheduled.change(|c| c.threads.pictures = Some(1)).unwrap();
    assert!(run(&mut scheduled, rate) == expected);
    scheduled.reset().unwrap();
    scheduled.change(|c| c.threads.pictures = Some(8)).unwrap();
    let first = run(&mut scheduled, rate);
    scheduled.reset().unwrap();
    scheduled
        .change(|c| c.threads.pool = Some(threads(1)))
        .unwrap();
    assert!(run(&mut scheduled, rate) == first);
}

#[test]
fn four_bands_keep_the_same_motion_across_partial_reference_publication() {
    for rate in [abr(), RateControl::Crf(32)] {
        let encode = |depth, workers| {
            let mut e = open(rate, 4);
            e.change(|c| c.threads.pool = Some(threads(workers)))
                .unwrap();
            e.change(|c| c.threads.pictures = Some(depth)).unwrap();
            run(&mut e, rate)
        };
        assert!(encode(0, 1) == encode(1, 4));
        assert!(encode(6, 1) == encode(6, 4));
    }
}

#[test]
fn independent_lists_do_not_depend_on_band_or_frame_scheduling() {
    let rate = RateControl::Crf(27);
    let mut results = Vec::new();
    for strategy in [
        MotionSearch::Local,
        MotionSearch::Independent,
        MotionSearch::Projected,
        MotionSearch::Hierarchical,
        MotionSearch::Coupled,
        MotionSearch::Thorough,
    ] {
        let encode = |depth, workers| {
            let mut enc = open(rate, 1);
            let mut t = enc.config().search;
            t.motion.strategy = strategy;
            enc.change(|c| c.search = t).unwrap();
            if workers > 0 {
                enc.change(|c| c.threads.pool = Some(threads(workers)))
                    .unwrap();
                enc.change(|c| c.threads.pictures = Some(depth)).unwrap();
            }
            run(&mut enc, rate)
        };
        let serial = encode(0, 0);
        assert!(encode(1, 3) == serial);
        assert!(encode(8, 1) == encode(8, 4));
        assert!(results.iter().all(|previous| previous != &serial));
        results.push(serial);
    }
}

#[test]
fn b_coefficient_search_requires_pricing_and_is_independent_of_scheduling() {
    let rate = RateControl::Crf(30);
    let encode = |enabled, workers| {
        let mut enc = open(rate, 2);
        let mut t = enc.config().search;
        if enabled {
            t.b_prediction.inter_trellis = true;
            assert_eq!(
                rejected(enc.change(|c| c.search = t)),
                "inter4_trellis, local_trellis and b_prediction.inter_trellis"
            );
        }
        t.inter8_rate = 16;
        t.inter4_trellis = true;
        t.local_trellis = true;
        t.motion.strategy = MotionSearch::Hierarchical;
        enc.change(|c| c.search = t).unwrap();
        if workers > 0 {
            enc.change(|c| c.threads.pool = Some(threads(workers)))
                .unwrap();
            enc.change(|c| c.threads.pictures = Some(8)).unwrap();
        }
        run(&mut enc, rate)
    };
    let serial = encode(true, 0);
    assert!(serial != encode(false, 0));
    for n in [1, 4] {
        assert!(serial == encode(true, n));
    }
}

#[test]
fn visibility_weights_follow_display_order_across_rate_changes_and_draining() {
    let rate = RateControl::Crf(27);
    let encode = |rate, model, workers| {
        let mut enc = open(rate, 2);
        let mut t = enc.config().search;
        t.temporal_model = model;
        enc.change(|c| c.search = t).unwrap();
        if workers > 0 {
            enc.change(|c| c.threads.pool = Some(threads(workers)))
                .unwrap();
            enc.change(|c| c.threads.pictures = Some(8)).unwrap();
        }
        run(&mut enc, rate)
    };
    let serial = encode(rate, TemporalModel::Visibility, 0);
    assert!(serial != encode(rate, TemporalModel::Logarithmic, 0));
    for workers in [1, 4] {
        assert!(serial == encode(rate, TemporalModel::Visibility, workers));
    }
    // ABR uses the same outstanding cost estimates at a given depth.
    assert!(
        encode(abr(), TemporalModel::Visibility, 1) == encode(abr(), TemporalModel::Visibility, 4)
    );
}

#[test]
fn reset_and_drop_release_unpublished_sources_and_clear_the_dpb() {
    let mut e = open(abr(), 1);
    assert_eq!(
        rejected(e.change(|c| c.threads.pictures = Some(4))),
        "pictures at once"
    );
    e.change(|c| c.threads.pool = Some(threads(2))).unwrap();
    assert_eq!(
        rejected(e.change(|c| c.threads.pictures = Some(11))),
        "pictures at once"
    );
    e.change(|c| c.threads.pictures = Some(6)).unwrap();
    let mut pool = FramePool::new(size(W, H), 12).unwrap();
    for clear in [true, false] {
        for i in 0..=10 {
            e.send(frame(&mut pool, i)).unwrap();
        }
        assert_eq!(
            rejected(e.change(|c| c.threads.pictures = Some(0))),
            "pictures at once"
        );
        assert!(matches!(
            e.send(frame(&mut pool, 11)),
            Err(SubmitError::Full(_))
        ));
        assert!(matches!(e.receive(), Ok(Output::Ready(_))));
        e.send(frame(&mut pool, 11)).unwrap();
        assert!(matches!(e.receive(), Ok(Output::Ready(_))));
        assert_eq!(e.in_flight(), 10);
        if clear {
            e.reset().unwrap();
            assert_eq!(e.in_flight(), 0);
            assert_eq!(e.last_qp(), None);
            assert!(e.reconstruction().is_none());
        }
    }
    drop(e);
    let _frames: Vec<_> = (0..12).map(|n| frame(&mut pool, n)).collect();
}

#[test]
fn a_speculative_qp_51_picture_can_retry_with_committed_credit() {
    let video = size(160, 96);
    let run = |amplitude: u32, max_rmse| -> Result<usize, Error> {
        let rate = RateControl::Abr {
            bitrate: 40_000,
            vbv_size: 40_000,
        };
        let mut config = H264Config::preset(EncodingMode::Live, rate);
        config.max_bitrate = Some(wmedia_h264_enc::Vbv {
            bitrate: 40_000,
            buffer_bits: 16_000,
        });
        config.slices = 4;
        config.threads.pool = Some(threads(2));
        config.threads.pictures = Some(5);
        config.search.vbv_skip.as_mut().unwrap().max_rmse = max_rmse;
        let mut enc = H264Encoder::new(config, video, base(), base())?;
        let mut pool = FramePool::new(video, 12).unwrap();
        let mut tiles = [96u8; 240];
        let mut rng = 42u32;
        let (mut count, mut credit, mut fraction) = (0, 16_000, 0);
        #[cfg(feature = "residual-stats")]
        let mut retried = false;
        for i in 0..=30 {
            if i == 30 {
                enc.finish()?;
            } else {
                // After six stills, changing 8x8 tiles spend the peak
                // budget faster than the pipeline initially predicts.
                if i >= 6 {
                    for tile in &mut tiles {
                        rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                        *tile = 32 + (((rng >> 24) * amplitude) >> 8) as u8;
                    }
                }
                let mut f = pool.try_acquire().unwrap();
                let (luma, stride) = f.plane_mut(0).unwrap();
                for (y, row) in luma.chunks_mut(stride).take(96).enumerate() {
                    for (x, sample) in row[..160].iter_mut().enumerate() {
                        *sample = tiles[y / 8 * 20 + x / 8];
                    }
                }
                for k in [1, 2] {
                    f.plane_mut(k).unwrap().0.fill(128);
                }
                let mut f = f.freeze();
                f.pts = Some(Timestamp {
                    ticks: i,
                    time_base: base(),
                });
                enc.send(f).unwrap();
            }
            while let Output::Ready(packet) = enc.receive()? {
                let bits = packet.data.len() * 8;
                assert!(bits <= credit);
                #[cfg(feature = "residual-stats")]
                {
                    let stats = enc.picture_stats().unwrap();
                    retried |= stats.initial_qp == 51 && stats.retries == 1 && stats.skips > 0;
                }
                fraction += 40_000;
                credit = (credit - bits + fraction / 30).min(16_000);
                fraction %= 30;
                count += 1;
            }
        }
        #[cfg(feature = "residual-stats")]
        assert!(retried);
        Ok(count)
    };
    assert_eq!(run(128, 96).unwrap(), 30);
    assert!(matches!(run(128, 32), Err(Error::BufferExceeded)));
    // Milder changes permit more B groups. With low peak credit a
    // further group used to leave too little for its last B picture.
    assert_eq!(run(94, 96).unwrap(), 30);
}

#[test]
fn a_disposable_live_b_can_retry_at_qp_51_with_both_lists() {
    let video = size(160, 96);
    let rate = RateControl::Abr {
        bitrate: 25_000,
        vbv_size: 24_000,
    };
    for pictures in [0, 2] {
        for (custom, extra_chroma_step) in [(false, 0), (true, 0), (false, 4)] {
            let mut config = H264Config::preset(EncodingMode::Live, rate);
            config.threads.pool = Some(threads(2));
            config.threads.pictures = Some(pictures);
            if custom {
                // This setting has no effect without a timing target, but
                // still marks a motion policy chosen by the caller.
                config.search.motion.live_iteration_floor = 1;
            }
            let mut e = H264Encoder::new(config, video, base(), base()).unwrap();
            let mut pool = FramePool::new(video, 9).unwrap();
            // A moving checkerboard in all three planes leaves a costly
            // chroma residual on the last disposable B at the highest QP.
            let mut checkerboard = |i: usize| {
                let mut f = pool.try_acquire().unwrap();
                for k in 0..3 {
                    let (data, stride) = f.plane_mut(k).unwrap();
                    let shift = usize::from(k != 0);
                    // Moving just the chroma farther on the last B makes
                    // even the independent search fail to fit.
                    let offset = if i == 7 && k != 0 {
                        i + extra_chroma_step
                    } else {
                        i
                    };
                    for (y, row) in data.chunks_mut(stride).take(96 >> shift).enumerate() {
                        for (x, sample) in row[..160 >> shift].iter_mut().enumerate() {
                            *sample = if ((x + offset) / 8 + y / 8) % 2 == 0 {
                                32
                            } else {
                                224
                            };
                        }
                    }
                }
                let mut f = f.freeze();
                f.pts = Some(Timestamp {
                    ticks: i as i64,
                    time_base: base(),
                });
                f
            };
            for i in 0..9 {
                e.send(checkerboard(i)).unwrap();
            }
            e.finish().unwrap();
            let mut credit = 24_000;
            for i in 0..9 {
                if (custom || extra_chroma_step != 0) && i == 8 {
                    let qp = e.last_qp();
                    for _ in 0..3 {
                        assert!(matches!(e.receive(), Err(Error::BufferExceeded)));
                        assert_eq!(e.in_flight(), 1);
                        assert_eq!(e.last_qp(), qp);
                    }
                    e.reset().unwrap();
                    assert_eq!(e.in_flight(), 0);
                    assert!(e.last_qp().is_none());
                    e.send(checkerboard(0)).unwrap();
                    e.finish().unwrap();
                    let Output::Ready(packet) = e.receive().unwrap() else {
                        panic!()
                    };
                    assert!(packet.flags.random_access);
                    assert!(matches!(e.receive(), Ok(Output::End)));
                    break;
                }
                let Output::Ready(packet) = e.receive().unwrap() else {
                    panic!()
                };
                let bits = packet.data.len() * 8;
                assert!(bits <= credit);
                let refill = (i + 1) * 25_000 / 30 - i * 25_000 / 30;
                credit = (credit - bits + refill).min(24_000);
                if i == 8 {
                    assert_eq!(packet.timing.pts, Some(7));
                    assert_eq!(e.last_qp(), Some(51));
                    #[cfg(feature = "residual-stats")]
                    {
                        let stats = e.picture_stats().unwrap();
                        assert!(stats.bidirectional && !stats.reference);
                        assert_eq!((stats.initial_qp, stats.retries), (51, 1));
                        assert!(stats.coded > 0);
                    }
                    assert!(matches!(e.receive(), Ok(Output::End)));
                }
            }
        }
    }
}

#[test]
fn failed_head_stays_queued_until_reset() {
    let mut e = open(
        RateControl::Abr {
            bitrate: 3000,
            vbv_size: 100,
        },
        1,
    );
    e.change(|c| c.threads.pool = Some(threads(2))).unwrap();
    e.change(|c| c.threads.pictures = Some(3)).unwrap();
    let mut pool = FramePool::new(size(W, H), 2).unwrap();
    e.send(frame(&mut pool, 0)).unwrap();
    e.send(frame(&mut pool, 1)).unwrap();
    e.finish().unwrap();
    for _ in 0..2 {
        assert!(matches!(e.receive(), Err(Error::BufferExceeded)));
        assert_eq!(e.in_flight(), 2);
        assert!(e.last_qp().is_none());
        assert!(e.reconstruction().is_none());
    }
    e.reset().unwrap();
    assert_eq!(e.in_flight(), 0);
    let _sources = [frame(&mut pool, 0), frame(&mut pool, 1)];
}

#[test]
#[ignore = "requires external ffmpeg"]
fn pipelined_picture_order_and_reconstruction() {
    for (rate, slices, depth, strategy) in [
        (RateControl::Crf(26), 1, 12, MotionSearch::Local),
        (RateControl::Crf(35), 3, 8, MotionSearch::Local),
        (abr(), 3, 5, MotionSearch::Local),
        (RateControl::Crf(33), 3, 8, MotionSearch::Thorough),
        (RateControl::Crf(31), 1, 8, MotionSearch::Hierarchical),
        (RateControl::Crf(25), 3, 8, MotionSearch::Hierarchical),
        (RateControl::Crf(28), 2, 8, MotionSearch::Hierarchical),
        (abr(), 2, 5, MotionSearch::Independent),
        (abr(), 2, 5, MotionSearch::Coupled),
        (abr(), 2, 5, MotionSearch::Projected),
        (RateControl::Crf(30), 1, 6, MotionSearch::Projected),
    ] {
        let mut e = open(rate, slices);
        let mut tuning = e.config().search;
        tuning.motion.strategy = strategy;
        if rate == RateControl::Crf(25) {
            tuning.inter8_rate = 16;
            tuning.inter4_trellis = true;
            tuning.local_trellis = true;
            tuning.b_prediction.inter_trellis = true;
        }
        tuning.groups.adaptive_pyramid =
            matches!(strategy, MotionSearch::Thorough | MotionSearch::Coupled);
        tuning.groups.sparse_groups = strategy == MotionSearch::Projected;
        if strategy == MotionSearch::Hierarchical && slices > 1 {
            tuning.temporal_model = TemporalModel::Visibility;
        }
        e.change(|c| c.search = tuning).unwrap();
        e.change(|c| c.threads.pool = Some(threads(4))).unwrap();
        e.change(|c| c.threads.pictures = Some(depth)).unwrap();
        let encoded = run(&mut e, rate);
        let stream = encoded.packets.into_iter().flat_map(|p| p.4).collect();
        compare_decode(
            stream,
            &encoded.frames.concat(),
            W as usize,
            H as usize,
            &[0],
            N,
        );
    }
}

// Smooth patches appear for one picture over a moving texture. Neither
// anchor predicts them, so B blocks compare every kind of alternative.
fn patched_frame(pool: &mut FramePool<Yuv420p>, n: usize) -> Frame<Yuv420p> {
    let mut f = pool
        .try_acquire()
        .expect("published input must be released");
    for k in 0..3 {
        let (data, stride) = f.plane_mut(k).unwrap();
        let side = 16 >> usize::from(k != 0);
        for (y, row) in data.chunks_mut(stride).enumerate() {
            for (x, v) in row.iter_mut().enumerate() {
                let (bx, by) = (x / side, y / side);
                let seed = (bx * 7 + by * 13 + n * 11) % 9;
                *v = match seed {
                    0 | 1 => 60 + n * 37 % 120 + x % side,
                    2 => 80 + n * 53 % 90 + 2 * (y % side),
                    3 => (x * 73 + y * 151 + n * 199) % 251,
                    _ => 50 + ((x + n) * 5 + y * 3) % 140,
                } as u8;
            }
        }
    }
    let mut f = f.freeze();
    f.pts = Some(Timestamp {
        ticks: pts(n),
        time_base: base(),
    });
    f
}

#[test]
#[ignore = "requires external ffmpeg"]
fn every_b_challenger_matches_an_independent_decoder() {
    for (rate, strategy) in [
        (RateControl::Crf(18), MotionSearch::Thorough),
        (RateControl::Crf(27), MotionSearch::Thorough),
        (RateControl::Crf(38), MotionSearch::Hierarchical),
        (abr(), MotionSearch::Coupled),
    ] {
        let encode = |challengers, clusters| {
            let mut e = open(rate, 2);
            let mut tuning = e.config().search;
            tuning.motion.strategy = strategy;
            tuning.motion.intra_clusters = clusters;
            tuning.temporal_model = TemporalModel::Visibility;
            tuning.b_prediction.challengers = challengers;
            // Temporal Direct leaves no room for the inferred candidate.
            tuning.b_prediction.temporal_8x8 = false;
            tuning.b_prediction.temporal_direct_min_qp = None;
            e.change(|c| c.search = tuning).unwrap();
            e.change(|c| c.threads.pool = Some(threads(2))).unwrap();
            e.change(|c| c.threads.pictures = Some(5)).unwrap();
            run_with_frames(&mut e, rate, patched_frame)
        };
        let one = encode(BChallengers::One, None);
        for (challengers, clusters) in [
            (BChallengers::Intra, None),
            (BChallengers::Intra, Some(IntraClusters::default())),
            (BChallengers::All, None),
        ] {
            let encoded = encode(challengers, clusters);
            assert!(encoded != one, "{rate:?} {challengers:?}");
            let stream = encoded.packets.into_iter().flat_map(|p| p.4).collect();
            compare_decode(
                stream,
                &encoded.frames.concat(),
                W as usize,
                H as usize,
                &[0],
                N,
            );
        }
    }
}

// A tight bucket makes a reference picture exceed the available
// credit. Check both the bit budget and every dependent reconstruction.
#[test]
#[ignore = "requires external ffmpeg"]
fn vbv_replay_reconstructs_children_from_the_accepted_reference() {
    let rate = RateControl::Abr {
        bitrate: 60_000,
        vbv_size: 9000,
    };
    let mut e = open(rate, 1);
    e.change(|c| c.threads.pool = Some(threads(3))).unwrap();
    e.change(|c| c.threads.pictures = Some(5)).unwrap();
    let mut pool = FramePool::new(size(W, H), 11).unwrap();
    let mut credit = 9000;
    let mut stream = Vec::new();
    let mut frames = vec![Vec::new(); 54];
    #[cfg(feature = "residual-stats")]
    let mut retried = false;
    for n in 0..64 {
        if n < 54 {
            e.send(frame(&mut pool, n)).unwrap();
        } else {
            e.finish().unwrap();
        }
        let Output::Ready(packet) = e.receive().unwrap() else {
            assert!(n < 10);
            continue;
        };
        let bits = packet.data.len() * 8;
        assert!(bits <= credit);
        credit = (credit - bits + 2000).min(9000);
        let t = (0..54)
            .find(|&i| packet.timing.pts == Some(pts(i)))
            .unwrap();
        #[cfg(feature = "residual-stats")]
        {
            let stats = e.picture_stats().unwrap();
            retried |= stats.retries > 0 && stats.reference && !packet.flags.random_access;
        }
        stream.extend_from_slice(&packet.data);
        for (k, p) in e.reconstruction().unwrap().iter().enumerate() {
            let w = W as usize >> usize::from(k != 0);
            for row in p.data.chunks_exact(p.stride) {
                frames[t].extend_from_slice(&row[..w]);
            }
        }
    }
    assert_eq!(e.in_flight(), 0);
    #[cfg(feature = "residual-stats")]
    assert!(retried);
    compare_decode(stream, &frames.concat(), W as usize, H as usize, &[0], 54);
}

#[test]
fn a_rejected_clock_does_not_pin_the_queue_or_pool() {
    let workers = threads(2);
    let mut e = open(abr(), 2);
    e.change(|c| c.threads.pool = Some(workers.clone()))
        .unwrap();
    e.change(|c| c.threads.pictures = Some(4)).unwrap();
    let mut pool = FramePool::new(size(W, H), 1).unwrap();
    let mut bad = frame(&mut pool, 0);
    bad.pts = None;
    assert!(matches!(
        e.send(bad),
        Err(SubmitError::Failed(_, Error::Timestamp))
    ));
    assert_eq!(e.in_flight(), 0);
    e.change(|c| c.threads.pictures = Some(0)).unwrap();
    e.change(|c| c.threads.pool = None).unwrap();
    assert_eq!(Arc::strong_count(&workers), 1);
    e.send(frame(&mut pool, 0)).unwrap();
    e.finish().unwrap();
    assert!(matches!(e.receive(), Ok(Output::Ready(_))));
}

#[test]
fn two_sessions_can_share_a_saturated_pool() {
    let workers = threads(2);
    let run_one = |pool| {
        let mut e = open(RateControl::Crf(29), 3);
        e.change(|c| c.threads.pool = Some(pool)).unwrap();
        e.change(|c| c.threads.pictures = Some(8)).unwrap();
        run(&mut e, RateControl::Crf(29))
    };
    let serial_bands = run_one(threads(1));
    let shared = || run_one(workers.clone());
    let (a, b) = workers.install(|| rayon_core::join(shared, shared));
    assert!(a == serial_bands && b == serial_bands);
}

#[test]
fn an_explicit_schedule_needs_a_pool_and_reordering() {
    let mut e = open(abr(), 2);
    let serial = |c: &mut H264Config| (c.b_frames, c.b_pyramid) = (0, false);
    e.change(|c| c.threads.pool = Some(threads(2))).unwrap();
    e.change(|c| c.threads.pictures = Some(4)).unwrap();
    assert_eq!(rejected(e.change(serial)), "pictures at once");
    assert_eq!(
        rejected(e.change(|c| c.threads.pool = None)),
        "pictures at once"
    );
    // Without a number, the encoder schedules what the settings allow.
    e.change(|c| c.threads.pictures = None).unwrap();
    e.change(serial).unwrap();
    let mut pool = FramePool::new(size(W, H), 1).unwrap();
    e.send(frame(&mut pool, 0)).unwrap();
    e.finish().unwrap();
    assert!(matches!(e.receive(), Ok(Output::Ready(_))));
    assert!(matches!(e.receive(), Ok(Output::End)));
}

#[test]
#[ignore = "requires ffmpeg"]
fn repeated_live_inputs_can_leave_the_reference_chain_across_bitrate_steps() {
    let encode = |workers| {
        let mut e = open(abr(), 2);
        let mut tuning = e.config().search;
        let mut cadence = wmedia_h264_enc::tuning::RepeatFeedback::default();
        cadence.disposable = true;
        tuning.repeat_feedback = Some(cadence);
        tuning.groups.sparse_groups = true;
        e.change(|c| c.search = tuning).unwrap();
        e.change(|c| c.threads.pool = Some(threads(workers)))
            .unwrap();
        e.change(|c| c.threads.pictures = Some(5)).unwrap();
        run_with_source(&mut e, abr(), |i| {
            if (14..44).contains(&i) { i / 2 * 4 } else { i }
        })
    };
    let encoded = encode(4);
    assert!(encoded == encode(1));
    for i in [17, 19, 21] {
        let (pts_i, _, _, _, data) = &encoded.packets[i];
        assert_eq!(*pts_i, pts(i));
        assert!(data.windows(4).any(|p| p == [0, 0, 1, 1]));
    }
    compare_decode(
        encoded.packets.into_iter().flat_map(|p| p.4).collect(),
        &encoded.frames.concat(),
        W as usize,
        H as usize,
        &[0],
        N,
    );
}
