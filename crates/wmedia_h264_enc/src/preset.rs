//! Frozen default settings for each [EncodingMode], published as `mac-dev4`.
//! `crates/wmedia_bench/presets/video/enc/h264/mac-dev4.json` holds the same values.
use crate::tuning::{
    AbrResponse, AbrTuning, BChallengers, IntraClusters, IntraProbe, LiveStartup, MotionSearch,
    MovingSkip, PanLimit, PartitionProbe, QuietSearch, RepeatFeedback, SearchTuning, SkipRdo,
    StepLimit, TemporalModel, VbvSkip,
};
use crate::{EncodingMode, Error, H264Config, Profile, RateControl, Tools, error::invalid};
use std::num::NonZeroU8;

impl SearchTuning {
    /// The frozen policy for this mode, the same on every platform.
    /// [H264Config::preset] also selects the coding tools it relies on.
    pub fn preset(mode: EncodingMode) -> Self {
        Self::preset_with_profile(mode, Profile::High).expect("High preset")
    }

    /// The frozen policy for `mode` and `profile`.
    /// `ZeroLatency` supports [Profile::High] (Constrained High) and
    /// [Profile::Baseline] (Constrained Baseline). `Live` and `Recording`
    /// require [Profile::High].
    pub fn preset_with_profile(mode: EncodingMode, profile: Profile) -> Result<Self, Error> {
        match (mode, profile) {
            (EncodingMode::ZeroLatency, Profile::High) => Ok(zero()),
            (EncodingMode::ZeroLatency, Profile::Baseline) => Ok(zero_baseline()),
            (EncodingMode::Live, Profile::High) => Ok(live()),
            (EncodingMode::Recording, Profile::High) => Ok(recording()),
            _ => Err(invalid(
                "profile",
                "ZeroLatency accepts High or Baseline; Live and Recording require High",
            )),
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

fn zero() -> SearchTuning {
    let mut t = SearchTuning {
        balance_slices: true,
        merge_skipped_slices: true,
        abr: Some(AbrTuning {
            response: AbrResponse::Overshoot,
            ..Default::default()
        }),
        vbv_skip: Some(VbvSkip {
            reserve_idr: false,
            max_rmse: 128,
            ..Default::default()
        }),
        intra_satd: true,
        inter8_rate: 16,
        local_trellis: true,
        inter4_trellis: true,
        structural_rdo: 0,
        ..Default::default()
    };
    let m = &mut t.motion;
    m.intra_probe = probe(true);
    m.sparse_hints = true;
    m.early_exit_divisor = 12;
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

fn zero_baseline() -> SearchTuning {
    let mut t = SearchTuning {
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
fn buffered() -> SearchTuning {
    let mut t = SearchTuning {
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

fn live() -> SearchTuning {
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

fn recording() -> SearchTuning {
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

impl H264Config {
    /// The frozen defaults for `mode`: coding tools, B pictures and
    /// [SearchTuning::preset]. ZeroLatency writes Constrained High (`640cXX`)
    /// with zero reorder frames and immediate output; use
    /// [Self::preset_with_profile] with [Profile::Baseline] for Constrained
    /// Baseline WebRTC compatibility. Live and Recording write High with up to
    /// three B pictures, so packets arrive in decode order with DTS below PTS.
    ///
    /// The defaults use one slice on the calling thread. To get the measured
    /// speed, set [Self::slices] and give [Self::threads] a pool with one
    /// thread per slice. Live then schedules up to five pictures at once and
    /// Recording twelve, where the other settings allow it.
    pub fn preset(mode: EncodingMode, rate: RateControl) -> Self {
        Self::preset_with_profile(mode, Profile::High, rate).expect("High preset")
    }

    /// The frozen defaults for `mode` and `profile`.
    /// `ZeroLatency` accepts [Profile::High] (Constrained High `640cXX`, no
    /// B pictures) and [Profile::Baseline] (Constrained Baseline, CAVLC).
    /// `Live` and `Recording` require [Profile::High].
    pub fn preset_with_profile(
        mode: EncodingMode,
        profile: Profile,
        rate: RateControl,
    ) -> Result<Self, Error> {
        let search = SearchTuning::preset_with_profile(mode, profile)?;
        let high = profile == Profile::High;
        let buffered = mode != EncodingMode::ZeroLatency;
        Ok(Self {
            mode,
            profile,
            tools: Tools {
                subpixel: true,
                mode_decision: true,
                directional_intra: true,
                rdo: high,
                spatial_aq: buffered,
                temporal_aq: buffered && !matches!(rate, RateControl::Cqp(_)),
                deblocking: true,
            },
            b_frames: if buffered { 3 } else { 0 },
            b_pyramid: buffered,
            search,
            ..Self::basic(rate)
        })
    }
}
