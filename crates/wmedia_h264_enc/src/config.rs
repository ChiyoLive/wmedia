//! Settings of one session and what they require of each other.
use crate::{
    CodingTools, EncodingMode, Entropy, Error, PReferences, RateControl, SearchTuning, Vbv,
    error::invalid, headers::Layout, tuning::MotionSearch,
};
use std::time::Duration;
use wmedia_core::{ColorTags, Rounding, Threads, TimeBase, Video};
use wmedia_h264::ParameterSets;

/// H.264 profile. It also selects the entropy coding.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum Profile {
    /// Constrained Baseline with CAVLC.
    #[default]
    Baseline,
    /// Main with CABAC.
    Main,
    /// High with CABAC. With mode decision, luma uses 4×4 or 8×8 transforms.
    High,
}

/// Coding tools. The defaults are the simplest ones.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Tools {
    /// Refine the integer search at half- and quarter-luma resolution.
    pub subpixel: bool,
    /// Use rate-weighted motion search, early skip and SATD mode decisions.
    pub mode_decision: bool,
    /// Search six more directions in Intra4x4 blocks, and Intra8x8 with
    /// High. Needs mode decision, and either Baseline or High with lookahead.
    pub directional_intra: bool,
    /// Compare shortlisted I and P modes by reconstructed samples and CABAC
    /// cost. Needs mode decision and High with lookahead.
    pub rdo: bool,
    /// Redistribute the slice QP by local luma variance, up to three steps.
    pub spatial_aq: bool,
    /// Give blocks that later pictures depend on a lower QP. Needs
    /// lookahead, spatial AQ and a rate control other than constant QP.
    pub temporal_aq: bool,
    /// Loop filter.
    pub deblocking: bool,
}

impl Default for Tools {
    fn default() -> Self {
        Self {
            subpixel: false,
            mode_decision: false,
            directional_intra: false,
            rdo: false,
            spatial_aq: false,
            temporal_aq: false,
            deblocking: true,
        }
    }
}

/// Settings of one encoder. Start from [Self::preset], change what the
/// application needs and pass the result to
/// [H264Encoder::new](crate::H264Encoder::new).
#[derive(Clone, Debug, PartialEq)]
pub struct H264Config {
    /// Delay and purpose of the stream.
    pub mode: EncodingMode,
    /// Profile.
    pub profile: Profile,
    /// Pictures from one IDR picture to the next. `None` selects
    /// [EncodingMode::recommended_keyframe_interval].
    pub keyframe_interval: Option<u32>,
    /// Bitrate or quality.
    pub rate: RateControl,
    /// Let [RateControl::Abr] exceed its target for a while, but never this
    /// limit. Without one, the target also bounds every burst beyond the VBV
    /// size. To benefit from a limit, choose a VBV size of several seconds
    /// and a limit of about one second at the higher rate. It must hold one
    /// picture and also selects the level.
    pub max_bitrate: Option<Vbv>,
    /// Slices per picture, from 1 to 16 and at most one per row of blocks.
    /// Each one is a unit of parallel work. WebAssembly supports one.
    /// [SearchTuning::merge_skipped_slices] can transmit fewer.
    pub slices: u8,
    /// Colour description of the input. The samples are not converted.
    /// `None` leaves the interpretation to the player.
    pub color: Option<ColorTags>,
    /// Coding tools.
    pub tools: Tools,
    /// Largest number of consecutive B pictures, up to three. Needs High
    /// with lookahead and strictly increasing input times. Packets then
    /// arrive in decode order, and the first decode time lies before the
    /// first presentation time.
    pub b_frames: u8,
    /// Use the middle of three B pictures as a reference, and with adaptive
    /// pyramids and temporal AQ one of two. Needs a limit of three.
    pub b_pyramid: bool,
    /// Anchors searched by P pictures.
    pub p_references: PReferences,
    /// Search effort and decisions.
    pub search: SearchTuning,
    /// Soft limit for the time spent on each Live picture, including
    /// retries. The output then depends on the speed of the computer. Not
    /// available on WebAssembly.
    pub search_budget: Option<Duration>,
    /// Threads. The number of pictures scheduled at once can change the
    /// bitstream. The number of threads never does. A deeper schedule leaves
    /// fewer future pictures for decisions.
    pub threads: Threads,
    /// Analyse the newest input for temporal AQ while an earlier picture is
    /// coded. Has an effect with a pool that schedules no pictures at once.
    pub parallel_lookahead: bool,
    /// Prepare B pictures while their anchor is coded, and code two
    /// independent ones together. Has an effect with a pool that schedules
    /// no pictures at once. A changed QP discards the work done ahead.
    pub parallel_b_frames: bool,
}

/// What the settings mean for one picture format.
pub(crate) struct Resolved {
    pub keyframe_interval: u32,
    pub sets: ParameterSets,
    pub weighted_p: bool,
    /// Pictures scheduled at once, or zero.
    #[cfg_attr(
        not(all(feature = "rayon", not(target_arch = "wasm32"))),
        expect(dead_code)
    )]
    pub pictures: u8,
}

fn require(rules: &[(bool, &'static str, &'static str)]) -> Result<(), Error> {
    match rules.iter().find(|rule| !rule.0) {
        Some(&(_, setting, reason)) => Err(invalid(setting, reason)),
        None => Ok(()),
    }
}

const QP: &str = "must be from 0 to 51";
const PERCENT: &str = "must be from 1 to 100";
const ROUNDS: &str = "must be from 1 to 16";
const POSITIVE: &str = "must not be zero";
const HIGH_SEARCH: &str = "needs High, subpixel search and mode decision";

impl H264Config {
    /// The simplest encoder: Constrained Baseline without delay, B pictures
    /// or optional tools. A starting point for experiments. Applications
    /// get much better results from [Self::preset].
    pub fn basic(rate: RateControl) -> Self {
        Self {
            mode: EncodingMode::ZeroLatency,
            profile: Profile::Baseline,
            keyframe_interval: None,
            rate,
            max_bitrate: None,
            slices: 1,
            color: None,
            tools: Tools::default(),
            b_frames: 0,
            b_pyramid: false,
            p_references: PReferences::Auto,
            search: SearchTuning::default(),
            search_budget: None,
            threads: Threads::default(),
            parallel_lookahead: false,
            parallel_b_frames: false,
        }
    }

    pub(crate) fn coding_tools(&self) -> CodingTools {
        CodingTools {
            entropy: match self.profile {
                Profile::Baseline => Entropy::Cavlc,
                Profile::Main | Profile::High => Entropy::Cabac,
            },
            subpixel: self.tools.subpixel,
            mode_decision: self.tools.mode_decision,
            variance_aq: self.tools.spatial_aq,
        }
    }

    pub(crate) fn high(&self) -> bool {
        self.profile == Profile::High
    }

    fn buffered(&self) -> bool {
        self.mode != EncodingMode::ZeroLatency
    }

    fn rdo(&self, mode: EncodingMode) -> bool {
        self.tools.rdo && self.mode == mode
    }

    fn weighted_p(&self) -> bool {
        self.b_frames > 0
            && !self.b_pyramid
            && self.mode == EncodingMode::Recording
            && matches!(self.rate, RateControl::Crf(_))
    }

    fn layout(&self) -> Layout {
        match self.profile {
            Profile::Baseline => Layout::Baseline,
            Profile::Main => Layout::Main,
            Profile::High if self.b_pyramid => Layout::HighPyramid,
            Profile::High if self.weighted_p() => Layout::HighWeighted,
            Profile::High if self.b_frames > 0 => Layout::HighReordered,
            Profile::High if self.p_references == PReferences::Two => Layout::HighDual,
            Profile::High => Layout::High,
        }
    }

    /// Check everything and derive the stream description. The rate
    /// controller checks the values that only concern itself.
    pub(crate) fn resolve(
        &self,
        size: Video,
        interval: TimeBase,
        time_base: TimeBase,
    ) -> Result<Resolved, Error> {
        let rows = size.height.get().div_ceil(16);
        let fixed_qp = matches!(self.rate, RateControl::Cqp(_));
        let tools = &self.tools;
        let high = self.high();
        let buffered_high = high && self.buffered();
        if cfg!(target_arch = "wasm32") {
            for (used, setting) in [
                (self.slices > 1, "several slices"),
                (self.search_budget.is_some(), "search budget"),
            ] {
                if used {
                    return Err(Error::Unsupported { setting });
                }
            }
        }
        let keyframe_interval = self
            .keyframe_interval
            .or_else(|| self.mode.recommended_keyframe_interval(interval))
            .unwrap_or(0);
        require(&[
            (
                (size.width.get() | size.height.get()) & 1 == 0,
                "picture size",
                "width and height must be even",
            ),
            (
                interval.ratio().1 <= u32::MAX / 2,
                "frame rate",
                "exceeds the timing range of H.264",
            ),
            (keyframe_interval > 0, "keyframe interval", POSITIVE),
            (
                (1..=16).contains(&self.slices) && u32::from(self.slices) <= rows,
                "slices",
                "must be from 1 to 16 and at most one per row of blocks",
            ),
            (
                !tools.directional_intra
                    || tools.mode_decision && (self.profile == Profile::Baseline || buffered_high),
                "directional intra search",
                "needs mode decision, and Baseline or High with lookahead",
            ),
            (
                !tools.rdo || tools.mode_decision && buffered_high,
                "RDO",
                "needs mode decision and High with lookahead",
            ),
            (
                !tools.temporal_aq || self.buffered() && tools.spatial_aq && !fixed_qp,
                "temporal AQ",
                "needs lookahead, spatial AQ and a rate control other than constant QP",
            ),
            (self.b_frames <= 3, "B pictures", "at most three in a row"),
            (
                self.b_frames == 0 || buffered_high,
                "B pictures",
                "need High with lookahead",
            ),
            (
                self.b_frames == 0
                    || interval
                        .rescale(1, time_base, Rounding::Nearest)
                        .is_some_and(|t| t > 0),
                "packet time base",
                "too coarse for the decode times of B pictures",
            ),
            (
                !self.b_pyramid || self.b_frames == 3,
                "B pyramid",
                "needs a limit of three B pictures",
            ),
            (
                self.p_references != PReferences::Two || high,
                "P references",
                "two need High",
            ),
            (
                self.search_budget
                    .is_none_or(|t| !t.is_zero() && self.mode == EncodingMode::Live),
                "search budget",
                "must not be zero and needs the Live mode",
            ),
            (
                self.search_budget.is_none() || tools.mode_decision,
                "search budget",
                "needs mode decision",
            ),
        ])?;
        self.check_search()?;
        let layout = self.layout();
        let vbv = self.max_bitrate.or(self.rate.vbv());
        let sets = layout.sets(size, interval, vbv, self.color).map_err(|_| {
            invalid(
                "level",
                "no H.264 level allows this picture size, frame rate, bitrate and VBV size",
            )
        })?;
        Ok(Resolved {
            keyframe_interval,
            sets,
            weighted_p: self.weighted_p(),
            pictures: self.pictures()?,
        })
    }

    /// Pictures scheduled at once. Only an explicit number is an error when
    /// the other settings do not allow it.
    pub(crate) fn pictures(&self) -> Result<u8, Error> {
        let workers = self.threads.workers();
        if workers > 0 && cfg!(any(not(feature = "rayon"), target_arch = "wasm32")) {
            return Err(Error::Unsupported {
                setting: "thread pool",
            });
        }
        let (count, explicit) = match (self.threads.pictures, self.mode) {
            (Some(n), _) => (n, true),
            (None, _) if workers == 0 || self.slices == 1 => (0, false),
            (None, EncodingMode::ZeroLatency) => (0, false),
            (None, EncodingMode::Live) => (5, false),
            (None, EncodingMode::Recording) => (12, false),
        };
        if count == 0 {
            return Ok(0);
        }
        const SETTING: &str = "pictures at once";
        let search = &self.search;
        let result = require(&[
            (workers > 0, SETTING, "need a thread pool"),
            (self.b_frames > 0, SETTING, "need B pictures"),
            (
                usize::from(count) <= self.mode.lookahead(),
                SETTING,
                "exceed the lookahead",
            ),
            (
                !matches!(self.rate, RateControl::Cbr { .. }),
                SETTING,
                "not with constant bitrate",
            ),
            (
                self.search_budget.is_none(),
                SETTING,
                "not with a search budget",
            ),
            (
                !search.balance_slices
                    && search.b_dependency_strength == 0
                    && !search
                        .vbv_skip
                        .is_some_and(|v| v.reserve_idr || v.after_overflow),
                SETTING,
                "not with balance_slices, b_dependency_strength or VBV recovery",
            ),
        ]);
        match result {
            Ok(()) => Ok(count),
            Err(error) if explicit => Err(error),
            Err(_) => Ok(0),
        }
    }

    fn check_search(&self) -> Result<(), Error> {
        let t = &self.search;
        let (m, b, g, q) = (&t.motion, &t.b_prediction, &t.groups, &t.qp);
        let tools = &self.tools;
        let high = self.high();
        let cavlc = self.profile == Profile::Baseline;
        let refined = tools.subpixel && tools.mode_decision;
        let abr = matches!(self.rate, RateControl::Abr { .. });
        let qp = |v: Option<u8>| v.is_none_or(|v| v <= 51);
        let percent = |v: u8| (1..=100).contains(&v);
        let rounds = |v: u8| (1..=16).contains(&v);
        let offset = |v: i8| v.unsigned_abs() <= 51;
        require(&[
            (
                !t.game_detail || self.rdo(EncodingMode::Recording) && t.local_trellis,
                "game_detail",
                "needs local_trellis and RDO in the Recording mode",
            ),
            (!t.intra_trellis || tools.rdo, "intra_trellis", "needs RDO"),
            (
                !(t.inter4_trellis || t.local_trellis || b.inter_trellis)
                    || tools.rdo && t.inter8_rate != 0,
                "inter4_trellis, local_trellis and b_prediction.inter_trellis",
                "need RDO and an inter8_rate above zero",
            ),
            (
                !t.contrast_aq || tools.spatial_aq,
                "contrast_aq",
                "needs spatial AQ",
            ),
            (
                t.structural_rdo <= 16,
                "structural_rdo",
                "must be at most 16",
            ),
            (
                t.dependency_thresholds[0] > 0
                    && t.dependency_thresholds.windows(2).all(|w| w[0] < w[1]),
                "dependency_thresholds",
                "must be positive and increasing",
            ),
        ])?;
        require(&[
            (
                rounds(m.diamond_iterations),
                "motion.diamond_iterations",
                ROUNDS,
            ),
            (
                rounds(m.live_iteration_floor),
                "motion.live_iteration_floor",
                ROUNDS,
            ),
            (
                m.scroll.is_none_or(|s| {
                    high && (49..=256).contains(&s.distance)
                        && percent(s.max_cost_percent)
                        && rounds(s.diamond_iterations)
                        && s.early_exit_divisor != 0
                        && s.skip_qp_discount <= 51
                }),
                "motion.scroll",
                "needs High and values within the documented limits",
            ),
            (
                qp(m.fast_search_max_qp)
                    && (m.fast_search_max_qp.is_none() || cavlc && tools.mode_decision),
                "motion.fast_search_max_qp",
                "needs Baseline, mode decision and a QP from 0 to 51",
            ),
            (
                qp(m.paired_search_min_qp),
                "motion.paired_search_min_qp",
                QP,
            ),
            (
                !(m.paired_rms || m.paired_search_min_qp.is_some()) || high && refined,
                "motion.paired_rms and motion.paired_search_min_qp",
                HIGH_SEARCH,
            ),
            (
                m.quiet.is_none_or(|s| {
                    !high
                        && (1..=256).contains(&s.min_exact)
                        && rounds(s.diamond_iterations)
                        && s.early_exit_divisor != 0
                        && s.skip_discount <= 51
                }),
                "motion.quiet",
                "not with High, and needs values within the documented limits",
            ),
            (
                m.partition_probe
                    .is_none_or(|p| p.floor <= p.threshold && p.contrast != 0),
                "motion.partition_probe",
                "needs a floor up to the threshold and a contrast above zero",
            ),
            (
                m.partition_flow
                    .is_none_or(|p| rounds(p.gain) && (1..=4).contains(&p.limit)),
                "motion.partition_flow",
                "needs a gain from 1 to 16 and a limit from 1 to 4",
            ),
            (
                m.early_exit_divisor != 0,
                "motion.early_exit_divisor",
                POSITIVE,
            ),
            (
                m.coarse.is_none_or(|v| v.vector_price_cap != 0),
                "motion.coarse.vector_price_cap",
                POSITIVE,
            ),
            (
                m.intra_clusters.is_none_or(|c| {
                    (1..=4).contains(&c.neighbours) && c.max_qp <= 51 && percent(c.max_percent)
                }),
                "motion.intra_clusters",
                "needs values within the documented limits",
            ),
            (
                m.simple_skip_discount <= 51,
                "motion.simple_skip_discount",
                QP,
            ),
            (
                !m.temporal_neighbors || m.temporal_seed,
                "motion.temporal_neighbors",
                "needs temporal_seed",
            ),
            (m.vector_price_cap != 0, "motion.vector_price_cap", POSITIVE),
            (m.inter4_price <= 64, "motion.inter4_price", "at most 64"),
            (m.p_vector_rate <= 16, "motion.p_vector_rate", "at most 16"),
            (m.skip_qp_discount <= 51, "motion.skip_qp_discount", QP),
            (m.skip_rdo_min_qp <= 51, "motion.skip_rdo_min_qp", QP),
            (
                m.satd_refinement.is_none() && m.strategy == MotionSearch::Local || high && refined,
                "motion.satd_refinement and motion.strategy",
                HIGH_SEARCH,
            ),
            (
                qp(m.zero_mvd_min_qp) && (m.zero_mvd_min_qp.is_none() || high),
                "motion.zero_mvd_min_qp",
                "needs High and a QP from 0 to 51",
            ),
            (
                m.skip_rdo
                    .is_none_or(|p| (1..=64).contains(&p.rate) && p.mse != 0),
                "motion.skip_rdo",
                "needs a rate from 1 to 64 and an error above zero",
            ),
        ])?;
        require(&[
            (
                t.vbv_skip
                    .is_none_or(|v| v.first_qp <= 51 && percent(v.credit_percent)),
                "vbv_skip",
                "needs a QP from 0 to 51 and a credit from 1 to 100 percent",
            ),
            (
                !t.vbv_skip.is_some_and(|v| v.reserve_idr)
                    || t.vbv_skip.is_some_and(|v| !v.after_overflow)
                        && cavlc
                        && tools.mode_decision
                        && abr,
                "vbv_skip.reserve_idr",
                "needs Baseline, mode decision and ABR, and excludes after_overflow",
            ),
            (
                !t.live_idr_budget || self.rdo(EncodingMode::Live) && abr,
                "live_idr_budget",
                "needs ABR and RDO in the Live mode",
            ),
            (
                !t.live_idr_recheck || t.live_idr_budget,
                "live_idr_recheck",
                "needs live_idr_budget",
            ),
            (
                !t.live_transition_credit || t.live_transitions,
                "live_transition_credit",
                "needs live_transitions",
            ),
            (
                t.live_startup
                    .is_none_or(|s| s.min_change != 0 && s.max_qp_delta <= 51),
                "live_startup",
                "needs a change above zero and a QP difference up to 51",
            ),
            (
                t.repeat_feedback
                    .is_none_or(|r| r.repeat_qp <= 51 && r.recovery_frames != 0),
                "repeat_feedback",
                "needs a QP from 0 to 51 and recovery frames",
            ),
            (
                t.disposable_repeat.is_none_or(|r| r.qp_delta <= 51),
                "disposable_repeat.qp_delta",
                QP,
            ),
            (
                t.abr.is_none_or(|v| {
                    v.soft_qp <= 51
                        && v.floor_drop <= 51
                        && v.recovery_frames != 0
                        && percent(v.release_percent)
                        && percent(v.step_percent)
                }),
                "abr",
                "needs values within the documented limits",
            ),
        ])?;
        require(&[
            (
                qp(b.temporal_direct_min_qp),
                "b_prediction.temporal_direct_min_qp",
                QP,
            ),
            (
                !b.temporal_8x8 || b.temporal_direct_min_qp.is_some(),
                "b_prediction.temporal_8x8",
                "needs temporal_direct_min_qp",
            ),
            (
                b.temporal_min_coverage
                    .is_none_or(|p| percent(p) && b.temporal_direct_min_qp.is_some()),
                "b_prediction.temporal_min_coverage",
                "needs temporal_direct_min_qp and 1 to 100 percent",
            ),
            (
                b.spatial_probe_percent.is_none_or(percent),
                "b_prediction.spatial_probe_percent",
                PERCENT,
            ),
            (
                g.pan_limit.is_none_or(|p| p.percent() <= 100),
                "groups.pan_limit",
                "at most 100 percent",
            ),
            (
                g.step_limit.is_none_or(|s| s.percent <= 100),
                "groups.step_limit",
                "at most 100 percent",
            ),
            (
                g.motion_floor <= g.reuse_distance,
                "groups.motion_floor",
                "must not exceed reuse_distance",
            ),
            (
                g.live_motion_run
                    .is_none_or(|n| usize::from(n.get()) <= EncodingMode::Live.lookahead()),
                "groups.live_motion_run",
                "exceeds the lookahead of the Live mode",
            ),
            (g.pair_qp.iter().all(|&p| p <= 51), "groups.pair_qp", QP),
            (g.b_cost_divisor != 0, "groups.b_cost_divisor", POSITIVE),
            (
                !g.anchor_tenths.contains(&0),
                "groups.anchor_tenths",
                POSITIVE,
            ),
            (
                [
                    q.live_idr,
                    q.recording_idr,
                    q.flash,
                    q.before_cut,
                    q.paired_p[0],
                    q.paired_p[1],
                    q.disposable_b,
                    q.outer_b_delta,
                    q.reference_b,
                ]
                .into_iter()
                .all(offset)
                    && (i16::from(q.disposable_b) + i16::from(q.outer_b_delta)).unsigned_abs()
                        <= 51,
                "qp",
                "offsets and their sums must be from -51 to 51",
            ),
        ])
    }

    /// First difference that a running session cannot adopt.
    pub(crate) fn frozen_difference(&self, other: &Self) -> Option<&'static str> {
        [
            ("mode", self.mode != other.mode),
            ("profile", self.profile != other.profile),
            (
                "keyframe interval",
                self.keyframe_interval != other.keyframe_interval,
            ),
            (
                "rate control mode or VBV size",
                self.rate.with_bitrate(0) != other.rate.with_bitrate(0),
            ),
            ("maximum bitrate", self.max_bitrate != other.max_bitrate),
            ("slices", self.slices != other.slices),
            ("colour", self.color != other.color),
            ("tools", self.tools != other.tools),
            ("B pictures", self.b_frames != other.b_frames),
            ("B pyramid", self.b_pyramid != other.b_pyramid),
            ("P references", self.p_references != other.p_references),
            ("search tuning", self.search != other.search),
            ("search budget", self.search_budget != other.search_budget),
            ("pictures at once", self.pictures() != other.pictures()),
            (
                "parallel lookahead",
                self.parallel_lookahead != other.parallel_lookahead,
            ),
            (
                "parallel B pictures",
                self.parallel_b_frames != other.parallel_b_frames,
            ),
        ]
        .into_iter()
        .find_map(|(setting, changed)| changed.then_some(setting))
    }
}
