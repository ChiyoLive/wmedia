//! Encoder presets via the public API. Keep the benchmark out of the binary.
use wmedia::core::{TimeBase, Video};
use wmedia::h264_enc::{
    CodingTools, EncodingMode, Entropy, H264Encoder, RateControl, Tuning,
    tuning::{
        AbrResponse, AbrTuning, BChallengers, IntraClusters, IntraProbe, MotionSearch,
        MotionTuning, MovingSkip, PanLimit, PartitionProbe, QuietSearch, ScrollSearch, SkipRdo,
        StepLimit, TemporalModel, VbvSkip,
    },
};

// Measured on Apple M1. Windows x64 and WebAssembly keep the policy that
// was tuned there. See crates/wmedia_bench/presets/mac-dev4.json.
pub(crate) const APPLE: bool = cfg!(all(target_os = "macos", target_arch = "aarch64"));

fn apple(mode: EncodingMode) -> Tuning {
    let mut t = shared(mode);
    t.merge_skipped_slices = true;
    let m = &mut t.motion;
    m.sparse_hints = true;
    if mode == EncodingMode::ZeroLatency {
        m.fast_search_max_qp = None;
        m.partition_neighbors = true;
        m.early_exit_divisor = 12;
        m.partition_threshold = 80;
        m.inter4_price = 16;
        m.partition_probe = Some(PartitionProbe {
            threshold: 160,
            floor: 96,
            contrast: 2,
        });
        return t;
    }
    m.satd_refinement = None;
    t.balance_slices = false;
    t.intra_trellis = true;
    t.temporal_model = TemporalModel::Visibility;
    t.b_prediction.temporal_direct_min_qp = None;
    t.b_prediction.spatial_probe_percent = Some(100);
    t.qp.reference_b = 2;
    t.groups.adaptive_pyramid = true;
    t.groups.full_span = true;
    t.groups.motion_groups = false;
    t.groups.sparse_groups = true;
    t.groups.step_limit = Some(StepLimit {
        percent: 6,
        pixels: 24.try_into().unwrap(),
    });
    t.groups.pan_limit = Some(PanLimit::AnchorPath {
        percent: 12,
        pixels: 48.try_into().unwrap(),
    });
    if mode == EncodingMode::Live {
        m.strategy = MotionSearch::Coupled;
        m.intra_clusters = Some(IntraClusters::default());
        t.b_prediction.challengers = BChallengers::Intra;
        t.live_idr_recheck = true;
        t.live_startup.as_mut().unwrap().residual = true;
        t.repeat_feedback.as_mut().unwrap().disposable = true;
        t.groups.pair_qp = [32, 51];
        t.qp.disposable_b = 4;
    } else {
        m.strategy = MotionSearch::Thorough;
        m.thorough_anchors = false;
        m.scroll = None;
        m.skip_qp_discount = MotionTuning::default().skip_qp_discount;
        m.skip_rdo_min_qp = 20;
        m.skip_rdo = Some(SkipRdo { rate: 16, mse: 256 });
        t.b_prediction.challengers = BChallengers::All;
        t.inter8_rate = 16;
        t.qp.disposable_b = 5;
    }
    t
}

fn tuning(mode: EncodingMode) -> Tuning {
    if APPLE { apple(mode) } else { shared(mode) }
}

fn shared(mode: EncodingMode) -> Tuning {
    let buffered = mode != EncodingMode::ZeroLatency;
    let mut t = Tuning::default();
    t.balance_slices = mode != EncodingMode::Recording;
    let mut probe = IntraProbe::default();
    probe.change_percent = 0;
    probe.rdo = buffered;
    let m = &mut t.motion;
    m.intra_probe = Some(probe);
    m.early_exit_divisor = 16;
    if !buffered {
        let mut abr = AbrTuning::default();
        abr.response = AbrResponse::Overshoot;
        t.abr = Some(abr);
        let mut skip = VbvSkip::default();
        skip.reserve_idr = true;
        skip.max_rmse = 128;
        t.vbv_skip = Some(skip);
        let mut quiet = QuietSearch::default();
        quiet.min_exact = 64;
        m.quiet = Some(quiet);
        m.cavlc_intra16 = Some(2);
        m.coarse = Some(Default::default());
        m.fast_search_max_qp = Some(27);
        m.simple_skip_discount = 12;
        m.vector_price_cap = 8;
        m.inter4_price = 19;
        m.moving_skip = Some(MovingSkip {
            luma: 80,
            peak: 6,
            energy: 145,
            chroma: 64,
        });
        m.partition_probe = Some(PartitionProbe {
            threshold: 16,
            floor: 6,
            contrast: 2,
        });
        m.partition_threshold = 24;
        m.projected_refinement = true;
        m.p_vector_rate = 10;
        m.residual_skip = true;
        return t;
    }
    t.intra_satd = true;
    t.temporal_model = TemporalModel::Logarithmic;
    t.groups.motion_floor = 0;
    t.b_prediction.intra8x8 = true;
    t.b_prediction.deblock = true;
    t.b_prediction.partition_cost = Some(8);
    m.paired_rms = true;
    m.satd_refinement = Some(0);
    m.temporal_seed = true;
    m.temporal_neighbors = true;
    m.zero_mvd_min_qp = Some(36);
    if mode == EncodingMode::Live {
        t.contrast_aq = true;
        t.live_idr_budget = true;
        t.live_transitions = true;
        t.live_transition_credit = true;
        t.live_still_misses = Some(40);
        t.live_startup = Some(Default::default());
        t.repeat_feedback = Some(Default::default());
        t.vbv_skip = Some(Default::default());
        t.groups.pair_qp = [32, 44];
        t.groups.live_motion_run = std::num::NonZeroU8::new(1);
        t.b_prediction.live_midpoint = true;
        t.b_prediction.temporal_direct_min_qp = Some(0);
        m.scroll = Some(Default::default());
        m.paired_search_min_qp = Some(32);
        m.skip_rdo = Some(SkipRdo { rate: 8, mse: 256 });
        m.skip_rdo_min_qp = 36;
    } else {
        t.disposable_repeat = Some(Default::default());
        // Keep long groups for sustained motion. For reliable adjacent
        // predictions or disrupted motion, tighten the anchor path instead.
        t.groups.full_span = true;
        t.groups.motion_groups = true;
        t.groups.sparse_groups = true;
        t.groups.step_limit = Some(StepLimit {
            percent: 6,
            pixels: 24.try_into().unwrap(),
        });
        t.groups.pan_limit = Some(PanLimit::AnchorPath {
            percent: 12,
            pixels: 48.try_into().unwrap(),
        });
        t.merge_skipped_slices = true;
        m.strategy = MotionSearch::Hierarchical;
        m.thorough_anchors = true;
        t.b_prediction.inter_trellis = true;
        t.b_prediction.spatial_probe_percent = Some(90);
        // Recording chooses the direct mode from the anchor field per band.
        t.b_prediction.temporal_direct_min_qp = Some(0);
        // Reusable anchors deserve a closer comparison with skip. Disposable
        // pictures carry no prediction error into the next group.
        t.qp.disposable_b = 6;
        m.older_threshold = Some(64);
        m.older_reference_bits = 1;
        m.skip_qp_discount = 12;
        // Reserve extra reference rows on a detected scroll. Retain
        // Recording's diamond, skip and early-exit settings on those rows.
        let mut scroll = ScrollSearch::default();
        scroll.diamond_iterations = m.diamond_iterations;
        scroll.early_exit_divisor = m.early_exit_divisor;
        scroll.skip_qp_discount = m.skip_qp_discount;
        m.scroll = Some(scroll);
        m.skip_rdo = Some(SkipRdo::default());
        m.skip_rdo_min_qp = 16;
        t.inter8_rate = 19;
        t.inter4_trellis = true;
        t.local_trellis = true;
    }
    t
}

pub(crate) struct Session {
    pub encoder: H264Encoder,
    #[cfg(not(target_arch = "wasm32"))]
    pub pool: Option<std::sync::Arc<rayon_core::ThreadPool>>,
}

pub(crate) fn open(
    size: Video,
    interval: TimeBase,
    mode: EncodingMode,
    rate: RateControl,
    keyint: u32,
    args: &super::Args,
) -> super::Result<Session> {
    let buffered = mode != EncodingMode::ZeroLatency;
    let tools = CodingTools {
        entropy: if buffered {
            Entropy::Cabac
        } else {
            Entropy::Cavlc
        },
        subpixel: true,
        mode_decision: true,
        variance_aq: buffered,
    };
    let slices = size
        .height
        .get()
        .div_ceil(16)
        .min(if cfg!(target_arch = "wasm32") {
            1
        } else {
            u32::from(args.slices)
        }) as u8;
    let create = if buffered {
        H264Encoder::high
    } else {
        H264Encoder::with_slices
    };
    let mut enc = create(
        size,
        interval,
        interval,
        keyint,
        rate,
        tools,
        slices.try_into()?,
    )?;
    #[cfg(not(target_arch = "wasm32"))]
    let pool = if slices > 1 {
        let builder = rayon_core::ThreadPoolBuilder::new().num_threads(usize::from(slices));
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        let builder = if !args.system_scheduling
            && let Some(mask) = super::hybrid::worker_mask(slices)
        {
            eprintln!("Windows CPU: {slices} slice workers, affinity {mask:#x}");
            builder.start_handler(move |_| super::hybrid::apply(mask))
        } else {
            builder
        };
        let pool = std::sync::Arc::new(builder.build()?);
        enc.set_slice_pool(Some(pool.clone()));
        Some(pool)
    } else {
        None
    };
    enc.set_encoding_mode(mode)?;
    enc.set_directional_intra(true)?;
    if buffered {
        enc.set_rdo(true)?;
        enc.set_mb_tree(true)?;
        enc.set_max_b_frames(if APPLE || mode == EncodingMode::Recording {
            3
        } else {
            1
        })?;
        enc.set_b_pyramid(APPLE)?;
    }
    let mut policy = tuning(mode);
    if args.game_detail() {
        // Preserve persistent detail and favor larger B partitions.
        policy.game_detail = true;
        policy.b_prediction.partition_cost = Some(14);
    }
    enc.set_tuning(policy)?;
    #[cfg(not(target_arch = "wasm32"))]
    if slices > 1 {
        match mode {
            EncodingMode::Recording if APPLE => enc.set_frame_pipeline(12)?,
            EncodingMode::Live if APPLE => enc.set_frame_pipeline(5)?,
            // Keep one extra picture in flight beyond a four-picture
            // group. The pool and the total lookahead stay bounded.
            EncodingMode::Recording => enc.set_frame_pipeline(5)?,
            EncodingMode::Live => enc.set_parallel_lookahead(true)?,
            EncodingMode::ZeroLatency => {}
        }
    }
    Ok(Session {
        encoder: enc,
        #[cfg(not(target_arch = "wasm32"))]
        pool,
    })
}
