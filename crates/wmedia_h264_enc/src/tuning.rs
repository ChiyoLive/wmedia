//! Optional encoder policy. None of these values change the stream descriptor.
use super::{Error, H264Encoder};

/// Offsets from each picture's own nominal QP. Fixed QP ignores them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct TemporalQp {
    /// Disposable B pictures following an odd-numbered paired P in decode order.
    pub b_after_odd: i8,
    /// Disposable B pictures following an even-numbered paired P.
    pub b_after_even: i8,
    /// Additional offset for pictures off the midpoint in a three-B group.
    pub outer_b_delta: i8,
    /// Offset from nominal QP for a reference B midpoint.
    pub reference_b: i8,
    /// Moving GOP, Live ABR.
    pub live_idr: i8,
    /// Moving GOP, Recording CRF.
    pub recording_idr: i8,
    /// Moving GOP, paired Recording CRF references, odd then even.
    pub paired_p: [i8; 2],
    /// Single-frame scene flash.
    pub flash: i8,
    /// Last P before a requested or detected cut.
    pub before_cut: i8,
}

impl Default for TemporalQp {
    fn default() -> Self {
        Self {
            b_after_odd: 9,
            b_after_even: 9,
            outer_b_delta: 0,
            reference_b: 3,
            live_idr: -3,
            recording_idr: -5,
            paired_p: [4, -1],
            flash: 3,
            before_cut: 2,
        }
    }
}

impl TemporalQp {
    pub(crate) fn disposable(self, after_even: bool, span: usize, remaining: usize) -> i8 {
        let base = if !after_even {
            self.b_after_odd
        } else {
            self.b_after_even
        };
        if span == 4 && remaining != 2 {
            base + self.outer_b_delta
        } else {
            base
        }
    }
}

/// Limit long translations in a proposed B group using temporal AQ links.
/// Percentages are relative to all blocks, including those without a match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanLimit {
    /// Check each adjacent pair for motion beyond eight luma pixels.
    PerStep {
        /// Allowed share of long steps, from 0 to 100.
        percent: u8,
    },
    /// Trace each proposed anchor back to the last one. Limit displacement
    /// along either axis, in whole luma pixels, after composing all steps.
    AnchorPath {
        /// Allowed share of long paths, from 0 to 100.
        percent: u8,
        /// Maximum displacement on either axis before a path counts as long.
        pixels: std::num::NonZeroU8,
    },
}

impl PanLimit {
    fn percent(self) -> u8 {
        match self {
            Self::PerStep { percent } | Self::AnchorPath { percent, .. } => percent,
        }
    }
}

/// Preview and group costs for adaptive picture scheduling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct GroupTuning {
    /// Largest mean preview difference considered reusable.
    pub reuse_distance: u8,
    /// Minimum exclusive motion threshold for small-motion B groups.
    pub motion_floor: u8,
    /// Let a quiet Live GOP use moving-scene thresholds when this many
    /// consecutive future transitions exceed the motion floor. Limited to
    /// the Live lookahead depth. None keeps the decision fixed at the IDR.
    pub live_motion_run: Option<std::num::NonZeroU8>,
    /// Limit long motion to a percentage in 0..=100. Requires temporal AQ.
    /// None disables the displacement check.
    pub pan_limit: Option<PanLimit>,
    /// Maximum controller QP for conventional and moving Live ABR pairs.
    pub pair_qp: [u8; 2],
    /// P costs in tenths for intervals of one through four, each 1..=255.
    pub anchor_tenths: [u8; 4],
    /// Divide the cheaper one-sided estimate by this nonzero value.
    pub b_cost_divisor: u8,
}

impl Default for GroupTuning {
    fn default() -> Self {
        Self {
            reuse_distance: 8,
            motion_floor: 1,
            live_motion_run: None,
            pan_limit: None,
            pair_qp: [32, 40],
            anchor_tenths: [10, 11, 16, 23],
            b_cost_divisor: 3,
        }
    }
}

/// Sparse vertical search for screen captures with long scroll steps.
/// Each strip can nominate one integer displacement for the normal search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ScrollSearch {
    /// Maximum vertical displacement in whole luma pixels (49..=256).
    /// A slice can read at most one adjacent slice in either direction.
    pub distance: u16,
    /// Require this much mean absolute luma change to scan a strip.
    pub min_change: u8,
    /// Maximum residual SAD as a percentage of colocated SAD (1..=100).
    pub max_cost_percent: u8,
    /// Cap diamond moves per scale for stationary or scrolling bands.
    pub diamond_iterations: u8,
    /// Cap the early exit divisor on the same bands.
    pub early_exit_divisor: u8,
    /// Cap the RDO skip discount on the same bands.
    pub skip_qp_discount: u8,
}

impl Default for ScrollSearch {
    fn default() -> Self {
        Self {
            distance: 256,
            min_change: 3,
            max_cost_percent: 67,
            diamond_iterations: 1,
            early_exit_divisor: 2,
            skip_qp_discount: 0,
        }
    }
}

/// Fast intra candidate for costly P predictions in High RDO.
/// Compare the SATD around four local luma means with the inter cost.
/// The actual intra mode always uses reconstructed neighbours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct IntraProbe {
    /// Start probing when frame change reaches this percentage of local
    /// detail. Zero enables the probe regardless of picture content.
    pub change_percent: u16,
    /// Lower threshold while an active transition remains in the queue.
    /// Capped by change_percent. A stationary pair never renews the probe.
    pub sustain_percent: u16,
    /// Also probe in Live when two source changes at least this large
    /// each precede a near-repeat in the same lookahead window. Units
    /// are mean absolute luma difference on the preview grid.
    pub cadence_min_change: Option<std::num::NonZeroU8>,
    /// Charge this many estimated bits in addition to the luma error.
    pub bits: u8,
    /// Prefer Intra16x16 below this maximum adjacent sample difference.
    /// Zero always chooses Intra8x8.
    pub edge_threshold: u8,
}

impl Default for IntraProbe {
    fn default() -> Self {
        Self {
            change_percent: 250,
            sustain_percent: 100,
            cadence_min_change: None,
            bits: 12,
            edge_threshold: 8,
        }
    }
}

/// Optional ABR feedback limits. Only the initial trial uses the soft
/// ceiling. Rate changes, picture offsets and VBV retries can exceed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct AbrTuning {
    /// Maximum QP drop from the bits-per-pixel estimate after startup (0..=51).
    pub floor_drop: u8,
    /// Maximum feedback QP while the buffer has ample credit (0..=51).
    pub soft_qp: u8,
    /// Release the ceiling below this percentage of capacity (1..=100).
    pub release_percent: u8,
    /// Percentage points of lost credit per additional QP step (1..=100).
    pub step_percent: u8,
    /// Number of frames over which to repay the current debt, at least one.
    pub recovery_frames: u16,
}

impl Default for AbrTuning {
    fn default() -> Self {
        Self {
            floor_drop: 2,
            soft_qp: 43,
            release_percent: 60,
            step_percent: 6,
            recovery_frames: 60,
        }
    }
}

/// Gradually relax early skip at coarse QPs in Baseline and Main slices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct CoarseSearch {
    /// Maximum SAD cost per vector bit from QP 46 onward. Must be positive.
    pub vector_price_cap: u8,
    /// Grow the skip MSE limit by this factor times (QP - 44) squared
    /// for QP 46 through 50. QP 51 retains the full emergency skip budget.
    pub skip_growth: u8,
}

impl Default for CoarseSearch {
    fn default() -> Self {
        Self {
            vector_price_cap: 24,
            skip_growth: 6,
        }
    }
}

/// Bounds for independent Baseline and Main bands with little motion
/// and many exact luma matches in the reconstructed reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct QuietSearch {
    /// Minimum exact matches among 256 staggered luma probes (1..=256).
    pub min_exact: u16,
    /// Cap on diamond iterations at each scale.
    pub diamond_iterations: u8,
    /// Cap on the divisor of the early exit threshold.
    pub early_exit_divisor: u8,
    /// Lower bound on the cost to trigger local partition search.
    pub partition_threshold: u16,
    /// Cap on the QP discount applied to the skip probe.
    pub skip_discount: u8,
}

impl Default for QuietSearch {
    fn default() -> Self {
        Self {
            min_exact: 96,
            diamond_iterations: 1,
            early_exit_divisor: 2,
            partition_threshold: 240,
            skip_discount: 0,
        }
    }
}

/// Select quadrants for independent motion searches using the 16×16
/// winner's four SATD costs. Shared candidates remain available everywhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartitionProbe {
    /// Always search above this many estimated bits.
    pub threshold: u16,
    /// Consider uneven residuals above this floor (at most the threshold).
    pub floor: u16,
    /// Require more than this multiple of the best quadrant's SATD, at least 1.
    pub contrast: u8,
}

impl PartitionProbe {
    pub(crate) fn search(self, error: u32, least: u32, price: u32) -> bool {
        error > price * u32::from(self.threshold)
            || (error > price * u32::from(self.floor) && error > least * u32::from(self.contrast))
    }
}

#[test]
fn local_search_preserves_motion_boundaries() {
    let policy = PartitionProbe {
        threshold: 16,
        floor: 6,
        contrast: 2,
    };
    assert!(!policy.search(60, 0, 10));
    assert!(!policy.search(160, 80, 10));
    assert!(policy.search(160, 79, 10));
    assert!(policy.search(161, 161, 10));
}

/// Early P_Skip test for moving, complete Baseline and Main blocks below QP 46.
/// The scale is the undiscounted SATD bit price at the block QP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MovingSkip {
    /// Luma MSE allowance in 1/256 of the squared price.
    pub luma: u8,
    /// Maximum absolute sum of errors in any 4×4 luma tile, in price units.
    pub peak: u8,
    /// Maximum sum of squared tile sums over the block, in squared price units.
    pub energy: u16,
    /// Per-plane chroma MSE allowance in 1/256 of the squared price.
    pub chroma: u8,
}

impl Default for MovingSkip {
    fn default() -> Self {
        Self {
            luma: 80,
            peak: 6,
            energy: 145,
            chroma: 64,
        }
    }
}

/// Integer and fractional motion search for P and the B search fallback. Costs are expressed in estimated bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct MotionTuning {
    /// Reuse a low-error motion vector shared by the left,
    /// upper and upper-right partitions in independent Baseline and Main slices.
    pub coherent_motion: bool,
    /// Try the left and upper blocks' vectors as additional integer seeds
    /// on difficult independent Baseline and Main blocks.
    pub neighbour_seeds: bool,
    /// Suppress fine partitions when the four motion-compensated 8x8
    /// quadrants have similar SATD per pixel in Baseline and Main.
    pub uniform_partitions: bool,
    /// Include the exact spatial predictor in the partition SATD shortlist.
    pub spatial_predictor: bool,
    /// MSE ceiling for the High P skip probe outside quiet bands.
    pub high_skip_cap: u8,
    /// Minimum SATD bit price for screening P partitions and intra modes.
    /// Only affects screening. Vector and residual costs keep the actual QP.
    pub screening_floor: u8,
    /// Extra vertical candidates for High P pictures. Off by default.
    pub scroll: Option<ScrollSearch>,
    /// Reduce work in near-static, low-noise regions. Off by default.
    pub quiet: Option<QuietSearch>,
    /// Combine independent horizontal and vertical subpixel minima and
    /// verify the resulting vector, best axis and predictor with full SAD.
    pub projected_refinement: bool,
    /// Use projected refinement and verify a joint gradient estimate when
    /// a fractional offset on one axis wins. Requires subpixel search.
    pub gradient_refinement: bool,
    /// Charge coherent luma prediction errors in each 8×8 quadrant of
    /// the P motion shortlist. Does not change the final RDO metric.
    pub dc_penalty: bool,
    /// Select local 8×8 searches by residual cost and contrast. None probes all.
    pub partition_probe: Option<PartitionProbe>,
    /// Optional local brightness checks with separate moving skip budgets.
    pub moving_skip: Option<MovingSkip>,
    /// Reuse the temporal AQ motion fields to seed difficult High P blocks.
    /// Follows the source trajectory through queued B pictures.
    pub temporal_seed: bool,
    /// Permit Intra16x16 in independent CAVLC slices with mode decision.
    /// Maximum adjacent luma change in units of the SATD bit price.
    pub cavlc_intra16: Option<u8>,
    /// Tighten the early P_Skip test in independent Baseline and Main
    /// slices. The last-resort coarse-QP path keeps its full skip budget.
    pub simple_skip_discount: u8,
    /// Optional coarse-QP policy for independent Baseline and Main slices.
    pub coarse: Option<CoarseSearch>,
    /// Upper bound for the SAD cost per vector bit in priced searches.
    /// The coarse Baseline and Main fallback still uses the full price.
    pub vector_price_cap: u8,
    /// Scale the SATD bit price before squaring it for the 4x4 inter
    /// residual test, in sixteenths (0..=64).
    pub inter4_price: u8,
    /// Extra cost of zero motion, or of nonzero motion for negative values.
    /// Applies to priced searches. Zero preserves predictor-relative costs.
    pub zero_penalty: i8,
    /// P partition candidate vector cost in sixteenths of the SATD
    /// bit price (0..=16). Applies to the recent-reference shortlist only.
    pub p_vector_rate: u8,
    /// Maximum diamond moves per scale, 1..=16.
    pub diamond_iterations: u8,
    /// Smallest diamond iteration cap under Live timing pressure, 1..=16.
    /// A smaller configured search is never enlarged.
    pub live_iteration_floor: u8,
    /// Early exit at price × visible pixels / divisor. Must be positive.
    pub early_exit_divisor: u8,
    /// Number of sampled changes allowed in a stationary band.
    pub stationary_misses: u8,
    /// SATD price multiplier for testing P partitions in priced searches.
    pub partition_threshold: u16,
    /// Extra bit price per P subdivision below 8x8. Requires buffered
    /// High RDO. None omits the fine search and its motion storage.
    pub subpartition_cost: Option<u8>,
    /// Optional inexpensive intra test before the regular SATD threshold.
    /// Requires High RDO and QP >= 12. Disabled by default.
    pub intra_probe: Option<IntraProbe>,
    /// SATD price multiplier above which intra can challenge inter.
    pub intra_threshold: u16,
    /// SATD price multiplier above which to compare inter transforms.
    pub transform_threshold: u16,
    /// Tighten early skip by subtracting this many QP steps under RDO.
    pub skip_qp_discount: u8,
    /// Estimated overhead of a candidate from the older P reference.
    pub older_reference_bits: u8,
}

impl Default for MotionTuning {
    fn default() -> Self {
        Self {
            coherent_motion: false,
            neighbour_seeds: false,
            uniform_partitions: false,
            spatial_predictor: false,
            high_skip_cap: 16,
            screening_floor: 0,
            scroll: None,
            quiet: None,
            projected_refinement: false,
            gradient_refinement: false,
            dc_penalty: false,
            partition_probe: None,
            moving_skip: None,
            temporal_seed: false,
            cavlc_intra16: None,
            simple_skip_discount: 0,
            coarse: None,
            vector_price_cap: 12,
            inter4_price: 16,
            zero_penalty: 0,
            p_vector_rate: 16,
            diamond_iterations: 4,
            live_iteration_floor: 3,
            early_exit_divisor: 5,
            stationary_misses: 5,
            partition_threshold: 180,
            subpartition_cost: None,
            older_reference_bits: 4,
            intra_probe: None,
            intra_threshold: 160,
            transform_threshold: 320,
            skip_qp_discount: 4,
        }
    }
}

/// B decision costs, expressed in units of the motion bit price.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct BPrediction {
    /// Probe the inferred predictor before list searches, in units of
    /// squared SATD bit price / 256 per sample. Zero disables the probe.
    pub direct_skip: u8,
    /// Signalling cost of a single list.
    pub single: u8,
    /// Signalling cost of two lists.
    pub bidirectional: u8,
    /// Shortlist surcharge when the vector differs from spatial Direct.
    pub non_direct: u8,
    /// Stop probing a list when its cost is at or below this multiple.
    pub early_exit: u16,
    /// Try a local search above this initial cost per luma sample.
    pub local_search: u8,
    /// Extra estimated bits for each additional B partition. None keeps
    /// whole-block search. Requires buffered B pictures.
    pub partition_cost: Option<u8>,
}

impl Default for BPrediction {
    fn default() -> Self {
        Self {
            single: 16,
            direct_skip: 0,
            bidirectional: 22,
            non_direct: 6,
            early_exit: 40,
            local_search: 4,
            partition_cost: None,
        }
    }
}

/// Optional High ABR P_Skip relaxation under low VBV credit. Start from
/// the defaults and change one field at a time. This can hide visible motion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct VbvSkip {
    /// Start relaxing below this percentage of capacity (1..=100).
    pub credit_percent: u8,
    /// Lowest slice QP eligible for relaxation (0..=51).
    pub first_qp: u8,
    /// Additional skip tolerance at QP 51 with an empty buffer, in
    /// root-mean-square sample units. Each plane is checked independently.
    pub max_rmse: u8,
}

impl Default for VbvSkip {
    fn default() -> Self {
        Self {
            credit_percent: 25,
            first_qp: 46,
            max_rmse: 96,
        }
    }
}

/// Reserve ABR credit for sustained motion at the beginning of a Live session.
/// The adjustment seeds rate feedback and is independent of the IDR offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct LiveStartup {
    /// Minimum mean absolute change between adjacent luma previews (1..=255).
    pub min_change: u8,
    /// Unless the picture is immediately repeated, require this much
    /// change relative to local spatial detail. Zero disables this test.
    pub detail_percent: u16,
    /// Increase in nominal QP at full motion density (0..=51).
    pub max_qp_delta: u8,
}

impl Default for LiveStartup {
    fn default() -> Self {
        Self {
            min_change: 12,
            detail_percent: 200,
            max_qp_delta: 16,
        }
    }
}

/// Live ABR feedback for intermittent motion. Only adjacent P pictures
/// can share a feedback step. Each packet must still fit the current VBV.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct RepeatFeedback {
    /// Minimum mean luma change in a motion-to-still transition.
    pub min_change: std::num::NonZeroU8,
    /// Temporary increase in QP on near-repeats (0..=51).
    pub repeat_qp: u8,
    /// Repay accumulated debt over this many nominal frames (at least one).
    pub recovery_frames: u16,
}

impl Default for RepeatFeedback {
    fn default() -> Self {
        Self {
            min_change: std::num::NonZeroU8::new(6).unwrap(),
            repeat_qp: 6,
            recovery_frames: 60,
        }
    }
}

/// Protect the last anchor when Recording encounters a nearly repeated
/// picture in a sequence of motion-to-still transitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct DisposableRepeat {
    /// Minimum mean preview change before a still step.
    pub min_change: std::num::NonZeroU8,
    /// Temporary QP increase on a non-reference P picture (0..=51).
    pub qp_delta: u8,
}

impl Default for DisposableRepeat {
    fn default() -> Self {
        Self {
            min_change: std::num::NonZeroU8::new(4).unwrap(),
            qp_delta: 9,
        }
    }
}

/// Experimental P-picture 4×4 luma search for Recording with RDO at QP ≥ 12.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Inter4Rdo {
    /// Keep scalar quantization and the existing whole-block discard.
    #[default]
    Off,
    /// Reconstruct each candidate independently for comparison.
    Full,
    /// Reuse the unrounded inverse for bit-identical candidate evaluation.
    Incremental,
}

/// Codec-local tuning. Start from the measured defaults and override individual values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Tuning {
    /// Round independent Baseline slice boundaries up to whole macroblock
    /// rows. Leaves an equal split unchanged and shortens the last slice
    /// when the row count is not divisible by the slice count.
    pub leading_rows: bool,
    /// Optional ABR debt recovery and soft feedback ceiling.
    pub abr: Option<AbrTuning>,
    /// B-picture motion and direction pricing.
    pub b_prediction: BPrediction,
    /// Thresholds for one, two and three QP steps of temporal protection.
    /// Units are 1/256 of a fully dependent block. Strictly increasing.
    pub dependency_thresholds: [u16; 3],
    /// QP steps per full B dependency in sixteenths. Zero disables the
    /// extra analysis. Requires temporal AQ and an actual B group.
    pub b_dependency_strength: u8,
    /// Optional feedback over P pictures and their near-repeats in Live RDO.
    pub repeat_feedback: Option<RepeatFeedback>,
    /// Use non-reference P pictures for near-repeats in reordered Recording CRF with RDO.
    pub disposable_repeat: Option<DisposableRepeat>,
    /// Optional motion-aware initial QP for Live RDO with ABR.
    pub live_startup: Option<LiveStartup>,
    /// Optional protection for bursts at coarse QP. None preserves normal
    /// skip thresholds, including on the final VBV retry.
    pub vbv_skip: Option<VbvSkip>,
    /// P prediction and early exit.
    pub motion: MotionTuning,
    /// Try lowering each of the last four nonzero magnitudes independently.
    /// Only active in Recording with RDO. Disabled by default.
    pub inter4_rdo: Inter4Rdo,
    /// CABAC price for 8×8 inter coefficient decisions, in sixteenths of
    /// the RDO bit price. Zero keeps scalar rounding. Requires High RDO.
    pub inter8_rate: u8,
    /// Weight of local contrast normalization in reconstructed luma RDO.
    /// In sixteenths, from 0 (plain SSE) through 16 (full weighting).
    /// Requires a reconstructed candidate comparison to affect the stream.
    pub structural_rdo: u8,
    /// Picture-level quantizer offsets.
    pub qp: TemporalQp,
    /// B-group scheduling policy.
    pub groups: GroupTuning,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            leading_rows: false,
            abr: None,
            b_prediction: Default::default(),
            dependency_thresholds: [352, 704, 1408],
            b_dependency_strength: 0,
            inter4_rdo: Inter4Rdo::Off,
            inter8_rate: 0,
            structural_rdo: 0,
            live_startup: None,
            repeat_feedback: None,
            disposable_repeat: None,
            vbv_skip: None,
            motion: Default::default(),
            qp: Default::default(),
            groups: Default::default(),
        }
    }
}

impl Tuning {
    /// ZeroLatency policy for independent CAVLC slices with ABR, mode
    /// decision and subpixel motion. Does not change the coding tools.
    pub fn zero_realtime() -> Self {
        Self {
            abr: Some(AbrTuning::default()),
            motion: MotionTuning {
                neighbour_seeds: true,
                uniform_partitions: true,
                projected_refinement: true,
                quiet: Some(QuietSearch {
                    min_exact: 64,
                    ..Default::default()
                }),
                coarse: Some(CoarseSearch::default()),
                cavlc_intra16: Some(2),
                simple_skip_discount: 12,
                vector_price_cap: 8,
                p_vector_rate: 10,
                early_exit_divisor: 16,
                partition_threshold: 24,
                partition_probe: Some(PartitionProbe {
                    threshold: 16,
                    floor: 6,
                    contrast: 2,
                }),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    /// Start from [Self::zero_realtime] and allow early selection of
    /// coherent motion. Round Baseline slice boundaries up to keep the
    /// bottom slice short. Residual coding stays enabled.
    pub fn zero_fast() -> Self {
        let mut policy = Self::zero_realtime();
        policy.leading_rows = true;
        policy.motion.coherent_motion = true;
        policy
    }

    /// Experimental Live ABR policy measured with variance AQ, directional
    /// intra, RDO and up to one B picture. Does not enable these tools.
    pub fn live_balanced() -> Self {
        Self {
            abr: Some(AbrTuning {
                floor_drop: 10,
                soft_qp: 43,
                release_percent: 88,
                step_percent: 3,
                recovery_frames: 48,
            }),
            motion: MotionTuning {
                spatial_predictor: true,
                high_skip_cap: 8,
                screening_floor: 7,
                zero_penalty: 3,
                p_vector_rate: 11,
                early_exit_divisor: 8,
                partition_threshold: 144,
                ..Default::default()
            },
            b_prediction: BPrediction {
                direct_skip: 6,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    /// Start from [Self::live_balanced] and add projected subpixel search,
    /// gradient refinement and a penalty for coherent luma prediction errors.
    /// Uses the same coding tools as the balanced policy.
    pub fn live_refined() -> Self {
        let mut tuning = Self::live_balanced();
        tuning.motion.projected_refinement = true;
        tuning.motion.gradient_refinement = true;
        tuning.motion.dc_penalty = true;
        tuning
    }

    /// Experimental Live game policy. Charge three additional motion bit
    /// units for zero displacement. Does not enable coding tools or timing.
    pub fn live_game() -> Self {
        Self {
            motion: MotionTuning {
                zero_penalty: 3,
                ..Default::default()
            },
            ..Default::default()
        }
    }
}

impl H264Encoder {
    /// Current policy, retained across reset.
    pub fn tuning(&self) -> Tuning {
        self.tuning
    }

    /// Apply atomically before submission or after reset. QP offsets including
    /// combined B offsets must fit −51..=51. Rate control still enforces VBV.
    pub fn set_tuning(&mut self, tuning: Tuning) -> Result<(), Error> {
        let q = tuning.qp;
        let g = tuning.groups;
        if self.finished
            || self.last_qp.is_some()
            || self.in_flight() != 0
            || !(1..=16).contains(&tuning.motion.diamond_iterations)
            || !(1..=16).contains(&tuning.motion.live_iteration_floor)
            || tuning.motion.scroll.is_some_and(|s| {
                !self.bands[0].high()
                    || !(49..=256).contains(&s.distance)
                    || !(1..=100).contains(&s.max_cost_percent)
                    || !(1..=16).contains(&s.diamond_iterations)
                    || s.early_exit_divisor == 0
                    || s.skip_qp_discount > 51
            })
            || tuning.motion.quiet.is_some_and(|s| {
                self.bands[0].high()
                    || !(1..=256).contains(&s.min_exact)
                    || !(1..=16).contains(&s.diamond_iterations)
                    || s.early_exit_divisor == 0
                    || s.skip_discount > 51
            })
            || tuning
                .motion
                .partition_probe
                .is_some_and(|p| p.floor > p.threshold || p.contrast == 0)
            || tuning.motion.early_exit_divisor == 0
            || tuning
                .vbv_skip
                .is_some_and(|v| v.first_qp > 51 || !(1..=100).contains(&v.credit_percent))
            || tuning
                .live_startup
                .is_some_and(|s| s.min_change == 0 || s.max_qp_delta > 51)
            || tuning
                .repeat_feedback
                .is_some_and(|r| r.repeat_qp > 51 || r.recovery_frames == 0)
            || tuning.disposable_repeat.is_some_and(|r| r.qp_delta > 51)
            || tuning.abr.is_some_and(|v| {
                v.soft_qp > 51
                    || v.floor_drop > 51
                    || v.recovery_frames == 0
                    || !(1..=100).contains(&v.release_percent)
                    || !(1..=100).contains(&v.step_percent)
            })
            || tuning
                .motion
                .coarse
                .is_some_and(|v| v.vector_price_cap == 0)
            || tuning.structural_rdo > 16
            || tuning.motion.simple_skip_discount > 51
            || tuning.motion.vector_price_cap == 0
            || tuning.motion.inter4_price > 64
            || tuning.motion.p_vector_rate > 16
            || tuning.motion.skip_qp_discount > 51
            || tuning.dependency_thresholds[0] == 0
            || !tuning.dependency_thresholds.windows(2).all(|w| w[0] < w[1])
            || g.pan_limit.is_some_and(|p| p.percent() > 100)
            || g.motion_floor > g.reuse_distance
            || g.live_motion_run
                .is_some_and(|n| usize::from(n.get()) > crate::EncodingMode::Live.lookahead())
            || g.pair_qp.iter().any(|&p| p > 51)
            || g.b_cost_divisor == 0
            || g.anchor_tenths.contains(&0)
            || [
                q.live_idr,
                q.recording_idr,
                q.flash,
                q.before_cut,
                q.paired_p[0],
                q.paired_p[1],
                q.b_after_even,
                q.b_after_odd,
                q.outer_b_delta,
                q.reference_b,
            ]
            .iter()
            .any(|p| p.unsigned_abs() > 51)
            || [q.b_after_odd, q.b_after_even]
                .iter()
                .any(|&p| (i16::from(p) + i16::from(q.outer_b_delta)).unsigned_abs() > 51)
        {
            return Err(Error::Range);
        }
        let size = self.stream.media;
        let count = self.bands.len() as u32;
        if self.tools.entropy == crate::Entropy::Cavlc
            && self.tuning.leading_rows != tuning.leading_rows
            && !size.height.get().div_ceil(16).is_multiple_of(count)
        {
            // No submitted pictures survive a reset. Allocate both sets of
            // neighbour margins from the new boundaries before installing them.
            self.bands = crate::slices::Band::split_rows(
                size,
                (count as u8).try_into().map_err(|_| Error::Range)?,
                false,
                tuning.leading_rows,
            )?;
        }
        self.rate.abr = tuning.abr;
        self.tuning = tuning;
        Ok(())
    }
}

#[test]
fn temporal_offsets_follow_anchor_parity_and_group_position() {
    let qp = TemporalQp {
        b_after_odd: 5,
        b_after_even: 7,
        outer_b_delta: 3,
        ..Default::default()
    };
    assert_eq!(qp.disposable(false, 2, 1), 5);
    assert_eq!(qp.disposable(true, 3, 1), 7);
    assert_eq!([3, 2, 1].map(|n| qp.disposable(true, 4, n)), [10, 7, 10]);
}

use std::time::Duration;

/// Feedback only affects subsequent pictures. Keep all slices and retries of
/// one picture on identical settings. No wall clock is read in fixed mode.
#[derive(Default)]
pub(crate) struct Feedback {
    pub(crate) target: Option<Duration>,
    debt: Duration,
}

impl Feedback {
    pub(crate) fn reset(&mut self) {
        self.debt = Duration::ZERO;
    }

    pub(crate) fn record(&mut self, elapsed: Duration) {
        if let Some(target) = self.target {
            // Allow an expensive anchor to borrow from the following B.
            // Bound recovery after a stall to three complete frame budgets.
            self.debt = self
                .debt
                .saturating_add(elapsed)
                .saturating_sub(target)
                .min(target.saturating_mul(3));
        }
    }

    fn effective(&self, mut search: MotionTuning) -> MotionTuning {
        if let Some(target) = self.target
            && self.debt >= target
        {
            // Losing an entire motion track is expensive. Preserve the
            // error and partition tests even when the deadline is missed.
            let floor = search.live_iteration_floor.min(search.diamond_iterations);
            search.diamond_iterations = if self.debt >= target.saturating_mul(2) {
                floor
            } else {
                search.diamond_iterations.saturating_sub(1).max(floor)
            };
        }
        search
    }
}

impl H264Encoder {
    /// Set a soft wall-time target per emitted Live picture. Includes retries,
    /// excludes capture, queue residence and application work. Opting in can
    /// produce different bitstreams on different runs. None is deterministic.
    /// Select Live first. Reset clears debt and retains the target. Changing
    /// mode disables feedback. Unavailable on wasm32 without a host clock.
    pub fn set_live_search_budget(&mut self, target: Option<Duration>) -> Result<(), Error> {
        if self.finished
            || self.last_qp.is_some()
            || self.in_flight() != 0
            || target.is_some_and(|t| {
                t.is_zero()
                    || self.encoding_mode() != crate::EncodingMode::Live
                    || !self.tools.mode_decision
                    || cfg!(target_arch = "wasm32")
            })
        {
            return Err(Error::Range);
        }
        self.feedback = Feedback {
            target,
            ..Default::default()
        };
        Ok(())
    }

    /// Effective motion policy for the next picture, including Live feedback.
    pub fn effective_motion_tuning(&self) -> MotionTuning {
        self.feedback.effective(self.tuning.motion)
    }
}

#[test]
fn bounded_debt_preserves_user_limits_and_recovers() {
    let target = Duration::from_millis(5);
    let mut fb = Feedback {
        target: Some(target),
        ..Default::default()
    };
    let normal = MotionTuning::default();
    fb.record(target * 2);
    assert_eq!(fb.effective(normal).diamond_iterations, 3);
    fb.record(Duration::MAX);
    let bounded = fb.effective(normal);
    assert_eq!(
        bounded,
        MotionTuning {
            diamond_iterations: 3,
            ..normal
        }
    );
    assert_eq!(
        fb.effective(MotionTuning {
            live_iteration_floor: 1,
            ..normal
        })
        .diamond_iterations,
        1
    );
    for _ in 0..3 {
        fb.record(Duration::ZERO);
    }
    assert_eq!(fb.effective(normal), normal);
    fb.record(target * 2);
    assert_eq!(
        fb.effective(MotionTuning {
            diamond_iterations: 1,
            ..normal
        })
        .diamond_iterations,
        1
    );
    fb.reset();
    assert_eq!(fb.effective(normal), normal);
}
