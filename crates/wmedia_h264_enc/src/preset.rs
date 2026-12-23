//! Frozen default settings for each [EncodingMode], published as `mac-dev4`.
//! `crates/wmedia_bench/presets/mac-dev4.json` holds the same values.
use super::{CodingTools, EncodingMode, Entropy, Error, H264Encoder, RateControl, TimeBase, Video};
use crate::tuning::{
    AbrResponse, AbrTuning, BChallengers, IntraClusters, IntraProbe, LiveStartup, MotionSearch,
    MovingSkip, PanLimit, PartitionProbe, QuietSearch, RepeatFeedback, SkipRdo, StepLimit,
    TemporalModel, Tuning, VbvSkip,
};
use std::num::NonZeroU8;

impl Tuning {
    /// The frozen policy for this mode, the same on every platform.
    /// [H264Encoder::preset] also selects the coding tools it relies on.
    /// Change individual fields and pass the result to
    /// [H264Encoder::set_tuning].
    pub fn preset(mode: EncodingMode) -> Self {
        match mode {
            EncodingMode::ZeroLatency => zero(),
            EncodingMode::Live => live(),
            EncodingMode::Recording => recording(),
        }
    }
}

fn probe(rdo: bool) -> Option<IntraProbe> {
    Some(IntraProbe {
        change_percent: 0,
        rdo,
        ..Default::default()
    })
}

fn zero() -> Tuning {
    let mut t = Tuning {
        balance_slices: true,
        merge_skipped_slices: true,
        abr: Some(AbrTuning {
            response: AbrResponse::Overshoot,
            ..Default::default()
        }),
        vbv_skip: Some(VbvSkip {
            reserve_idr: true,
            max_rmse: 128,
            ..Default::default()
        }),
        ..Default::default()
    };
    let m = &mut t.motion;
    m.intra_probe = probe(false);
    m.sparse_hints = true;
    m.early_exit_divisor = 12;
    m.quiet = Some(QuietSearch {
        min_exact: 64,
        ..Default::default()
    });
    m.cavlc_intra16 = Some(2);
    m.coarse = Some(Default::default());
    m.simple_skip_discount = 12;
    m.vector_price_cap = 8;
    m.inter4_price = 16;
    m.moving_skip = Some(MovingSkip {
        luma: 80,
        peak: 6,
        energy: 145,
        chroma: 64,
    });
    m.partition_neighbors = true;
    m.partition_probe = Some(PartitionProbe {
        threshold: 160,
        floor: 96,
        contrast: 2,
    });
    m.partition_threshold = 80;
    m.projected_refinement = true;
    m.p_vector_rate = 10;
    m.residual_skip = true;
    t
}

// Settings shared by the two modes with lookahead and B pictures.
fn buffered() -> Tuning {
    let mut t = Tuning {
        merge_skipped_slices: true,
        intra_satd: true,
        intra_trellis: true,
        temporal_model: TemporalModel::Visibility,
        ..Default::default()
    };
    t.qp.reference_b = 2;
    let g = &mut t.groups;
    g.motion_floor = 0;
    g.adaptive_pyramid = true;
    g.full_span = true;
    g.sparse_groups = true;
    g.step_limit = Some(StepLimit {
        percent: 6,
        pixels: 24.try_into().unwrap(),
    });
    g.pan_limit = Some(PanLimit::AnchorPath {
        percent: 12,
        pixels: 48.try_into().unwrap(),
    });
    let b = &mut t.b_prediction;
    b.intra8x8 = true;
    b.deblock = true;
    b.partition_cost = Some(8);
    b.spatial_probe_percent = Some(100);
    let m = &mut t.motion;
    m.intra_probe = probe(true);
    m.sparse_hints = true;
    m.early_exit_divisor = 16;
    m.paired_rms = true;
    m.temporal_seed = true;
    m.temporal_neighbors = true;
    m.zero_mvd_min_qp = Some(36);
    t
}

fn live() -> Tuning {
    let mut t = buffered();
    t.contrast_aq = true;
    t.live_idr_budget = true;
    t.live_idr_recheck = true;
    t.live_transitions = true;
    t.live_transition_credit = true;
    t.live_still_misses = Some(40);
    t.live_startup = Some(LiveStartup {
        residual: true,
        ..Default::default()
    });
    t.repeat_feedback = Some(RepeatFeedback {
        disposable: true,
        ..Default::default()
    });
    t.vbv_skip = Some(Default::default());
    t.qp.disposable_b = 4;
    t.groups.pair_qp = [32, 51];
    t.groups.live_motion_run = NonZeroU8::new(1);
    t.b_prediction.live_midpoint = true;
    t.b_prediction.challengers = BChallengers::Intra;
    let m = &mut t.motion;
    m.strategy = MotionSearch::Coupled;
    m.intra_clusters = Some(IntraClusters::default());
    m.scroll = Some(Default::default());
    m.paired_search_min_qp = Some(32);
    m.skip_rdo = Some(SkipRdo { rate: 8, mse: 256 });
    m.skip_rdo_min_qp = 36;
    t
}

fn recording() -> Tuning {
    let mut t = buffered();
    t.disposable_repeat = Some(Default::default());
    t.inter8_rate = 16;
    t.inter4_trellis = true;
    t.local_trellis = true;
    t.qp.disposable_b = 5;
    t.b_prediction.inter_trellis = true;
    t.b_prediction.challengers = BChallengers::All;
    let m = &mut t.motion;
    m.strategy = MotionSearch::Thorough;
    m.older_threshold = Some(64);
    m.older_reference_bits = 1;
    m.skip_rdo = Some(SkipRdo { rate: 16, mse: 256 });
    m.skip_rdo_min_qp = 20;
    t
}

impl H264Encoder {
    /// Open a session with the frozen defaults for `mode`: coding tools,
    /// B pictures and [Tuning::preset]. ZeroLatency writes Constrained
    /// Baseline. Live and Recording write High with up to three B pictures,
    /// so packets arrive in decode order with DTS below PTS.
    ///
    /// The setters still work until the first frame. Pass
    /// [EncodingMode::recommended_keyframe_interval] unless the application
    /// has its own limit. With several slices, install the workers through
    /// `set_preset_pool` to get the measured speed.
    pub fn preset(
        mode: EncodingMode,
        size: Video,
        interval: TimeBase,
        time_base: TimeBase,
        keyframe_interval: u32,
        rate: RateControl,
        slices: NonZeroU8,
    ) -> Result<Self, Error> {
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
        let create = if buffered {
            Self::high
        } else {
            Self::with_slices
        };
        let mut encoder = create(
            size,
            interval,
            time_base,
            keyframe_interval,
            rate,
            tools,
            slices,
        )?;
        encoder.set_encoding_mode(mode)?;
        encoder.set_directional_intra(true)?;
        if buffered {
            encoder.set_rdo(true)?;
            encoder.set_mb_tree(!encoder.rate.fixed_qp())?;
            encoder.set_max_b_frames(3)?;
            encoder.set_b_pyramid(true)?;
        }
        encoder.set_tuning(Tuning::preset(mode))?;
        Ok(encoder)
    }

    /// Run the slices on an application-owned pool and schedule several
    /// pictures at once, up to five for Live and twelve for Recording. Use
    /// one thread per slice. Call after [Self::preset] and any changes to it.
    ///
    /// The pipeline can change the bitstream, but the number of threads
    /// does not. ZeroLatency, single-slice sessions and settings rejected by
    /// [Self::set_frame_pipeline], such as CBR, keep one picture at a time.
    #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
    pub fn set_preset_pool(
        &mut self,
        pool: std::sync::Arc<rayon_core::ThreadPool>,
    ) -> Result<(), Error> {
        if self.finished || self.in_flight() != 0 || self.last_qp.is_some() {
            return Err(Error::Range);
        }
        self.set_slice_pool(Some(pool));
        let depth = match self.encoding_mode() {
            EncodingMode::ZeroLatency => 0,
            EncodingMode::Live => 5,
            EncodingMode::Recording => 12,
        };
        let supported = self.bands.len() > 1 && self.can_pipeline(depth);
        self.set_frame_pipeline(if supported { depth } else { 0 })
    }
}
