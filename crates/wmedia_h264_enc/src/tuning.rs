//! Optional encoder policy. None of these values change the stream descriptor.
use super::{Error, H264Encoder};

/// Offsets from each picture's own nominal QP. Fixed QP ignores them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct TemporalQp {
    /// Base offset for all non-reference B pictures.
    pub disposable_b: i8,
    /// Additional offset for pictures off the midpoint in a three-B group.
    pub outer_b_delta: i8,
    /// Offset from nominal QP for a reference B midpoint.
    pub reference_b: i8,
    /// Moving GOP, Live ABR.
    pub live_idr: i8,
    /// Moving GOP, Recording CRF.
    pub recording_idr: i8,
    /// Moving GOP, paired Recording CRF references, odd then even.
    /// With adaptive motion groups, apply only across a single B picture.
    pub paired_p: [i8; 2],
    /// Single-frame scene flash.
    pub flash: i8,
    /// Last P before a requested or detected cut.
    pub before_cut: i8,
}

impl Default for TemporalQp {
    fn default() -> Self {
        Self {
            disposable_b: 9,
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
    // A two-B group gives its reference one child instead of two.
    // Share the existing QP scale regardless of the sign of the offsets.
    pub(crate) fn reference_offset(self, count: usize) -> i8 {
        if count == 2 {
            self.reference_b.midpoint(self.disposable_b)
        } else {
            self.reference_b
        }
    }

    pub(crate) fn disposable_offset(self, count: usize, distance: usize) -> i8 {
        if count == 3 && distance != 2 {
            self.disposable_b + self.outer_b_delta
        } else {
            self.disposable_b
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

/// Motion allowed between each pair of consecutive inputs in a B group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepLimit {
    /// Allowed share of long steps in percent, including unmatched blocks
    /// in the denominator.
    pub percent: u8,
    /// A step counts if displacement on either axis exceeds this many pixels.
    pub pixels: std::num::NonZeroU8,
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
    /// With a three-B limit and Recording CRF, choose one to three B
    /// pictures from preview changes and temporal AQ links. A repeated
    /// preview in the next eight steps doubles the allowed share of long
    /// anchor paths, capped at 100%. Replaces the multi-distance cost
    /// search so the next frame can still be analyzed in parallel.
    ///
    /// With disposable B pictures, `full_span`, an anchor path limit
    /// and a tighter step limit, switch between motion-based and
    /// longest-eligible groups for each interval. In motion-based
    /// groups the step budget applies to the complete anchor path.
    pub motion_groups: bool,
    /// Independently limit each adjacent step, including the first and last.
    /// With an anchor path limit this permits sustained motion while rejecting
    /// sudden jumps, even if the path reverses or a later match is missing.
    /// See [`Self::motion_groups`] for the adaptive combination.
    /// Requires temporal AQ. None adds no restriction.
    pub step_limit: Option<StepLimit>,
    /// Maximum controller QP for conventional and moving Live ABR pairs.
    pub pair_qp: [u8; 2],
    /// Prefer the longest eligible B group. Still obey motion, cut,
    /// rate, pan and GOP limits. Skips multi-distance cost estimation.
    pub full_span: bool,
    /// Allow B groups across repeated pictures when temporal analysis
    /// detects small local changes. In Recording CRF, spend less on
    /// predictable pictures in these intervals.
    pub sparse_groups: bool,
    /// With a B pyramid and temporal AQ, shorten three-B groups when
    /// fast motion loses support. Recording CRF with RDO keeps one B
    /// picture in that case. Other modes keep two. In any two-B group,
    /// including a short GOP tail, use the second B as a reference.
    pub adaptive_pyramid: bool,
    /// P costs in tenths for intervals of one through four, each 1..=255.
    pub anchor_tenths: [u8; 4],
    /// Divide the cheaper one-sided estimate by this nonzero value.
    pub b_cost_divisor: u8,
}

impl GroupTuning {
    // Only a more restrictive step budget can replace the path budget.
    // Preserve both controls otherwise, including per-step pan checks.
    pub(crate) fn adaptive_step(&self) -> Option<StepLimit> {
        let PanLimit::AnchorPath { percent, pixels } = self.pan_limit? else {
            return None;
        };
        self.step_limit.filter(|s| {
            self.motion_groups && self.full_span && s.percent <= percent && s.pixels <= pixels
        })
    }
}

impl Default for GroupTuning {
    fn default() -> Self {
        Self {
            reuse_distance: 8,
            motion_floor: 1,
            live_motion_run: None,
            pan_limit: None,
            motion_groups: false,
            step_limit: None,
            pair_qp: [32, 40],
            full_span: false,
            sparse_groups: false,
            adaptive_pyramid: false,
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

/// Intra candidate for costly P predictions. High RDO can gate
/// the probe by lookahead. With CAVLC, enable mode decision and set
/// change_percent to zero without a cadence trigger.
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
    /// Add Intra8x8 to the High RDO comparison when the spatial estimate
    /// wins. Keeps any existing inter candidates. Requires High RDO.
    /// The default fast probe commits to intra on the estimate alone.
    pub rdo: bool,
    /// Fast High probe prefers Intra16x16 below this maximum adjacent sample
    /// difference. Zero always chooses Intra8x8. CAVLC uses cavlc_intra16.
    pub edge_threshold: u8,
}

impl Default for IntraProbe {
    fn default() -> Self {
        Self {
            change_percent: 250,
            sustain_percent: 100,
            cadence_min_change: None,
            bits: 12,
            rdo: false,
            edge_threshold: 8,
        }
    }
}

/// Response to the number of bits in each accepted access unit or pair.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AbrResponse {
    /// Use the fixed increase for each packet size range.
    #[default]
    Steps,
    /// Scale the QP increase by the size of a large overshoot.
    Overshoot,
    /// Estimate inter complexity from a moving average of packet lengths
    /// normalized by quantization step.
    Qstep,
}

/// Optional ABR feedback policy. Only the initial trial uses the soft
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
    /// Select how packet size changes the next trial QP.
    pub response: AbrResponse,
}

impl Default for AbrTuning {
    fn default() -> Self {
        Self {
            floor_drop: 2,
            soft_qp: 43,
            release_percent: 60,
            step_percent: 6,
            recovery_frames: 60,
            response: AbrResponse::Steps,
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

/// One local optical flow step after each integer P partition search.
/// The integer vector remains eligible. The new candidate competes on SATD
/// and motion signalling cost, like the other partition candidates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartitionFlow {
    /// Correction multiplier in eighths, 1..=16. Eight is the linear estimate.
    pub gain: u8,
    /// Maximum correction per axis in quarter pixels, 1..=4.
    pub limit: u8,
    /// Minimum quadrant SATD in units of the block bit price.
    pub threshold: u16,
}

impl Default for PartitionFlow {
    fn default() -> Self {
        Self {
            gain: 10,
            limit: 4,
            threshold: 0,
        }
    }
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

/// Compare the inferred P_Skip prediction against the winning coded P
/// candidate using reconstructed pixels and the current CABAC interval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkipRdo {
    /// Price of bits in this comparison, in sixteenths of the RDO price (1..=64).
    pub rate: u8,
    /// Screen each plane at this multiple of the squared SATD bit price,
    /// in 1/256 units. The ordinary skip allowance is a lower bound.
    pub mse: u16,
}

impl Default for SkipRdo {
    fn default() -> Self {
        Self { rate: 8, mse: 256 }
    }
}

/// Candidate generation for High-profile inter pictures.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MotionSearch {
    /// Search from strip and neighbour predictions. A difficult B block can
    /// borrow the P search and project the result onto the other reference.
    #[default]
    Local,
    /// Expand the P search range and search both B lists independently.
    Independent,
    /// Use 32×32 guides, project fractional P candidates directly into
    /// partition search and reserve full RDO for close decisions.
    Projected,
    /// Use Projected for anchors. Share motion between lists for disposable
    /// B pictures and during coherent pans when the trajectories agree.
    /// With RDO, price whole B directions using current CABAC contexts
    /// and recheck close P splits against the whole-block prediction.
    /// Use gradient refinement unless axial probes are requested.
    /// Price P candidates with 4×4 SATD in each quadrant.
    Coupled,
    /// Also track 32×32 regions and their quadrants at quarter resolution.
    /// Refine both B predictions against the reconstructed reference pixels.
    /// With RDO in flat Recording CRF groups, use the same B motion
    /// prices and residual checks as Thorough.
    Hierarchical,
    /// Track the same regions as Hierarchical and also refine an older
    /// P reference. With RDO, include Intra16×16 on contested blocks
    /// and price whole B directions using current CABAC contexts.
    /// Recheck close P splits against the whole prediction and try
    /// both transform sizes on expensive split motion. Use gradient
    /// refinement unless axial probes are requested.
    /// Price P candidates with 4×4 SATD in each quadrant.
    Thorough,
}

impl MotionSearch {
    pub(crate) fn projected(self) -> bool {
        matches!(self, Self::Projected | Self::Coupled)
    }

    pub(crate) fn rechecks_whole(self) -> bool {
        matches!(self, Self::Coupled | Self::Thorough)
    }

    pub(crate) fn hierarchical(self) -> bool {
        matches!(self, Self::Hierarchical | Self::Thorough)
    }
}

/// Integer and fractional motion search. Costs are expressed in estimated bits.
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
    /// Inter search strategy. Non-default strategies require High profile,
    /// quarter-sample motion and macroblock mode decision.
    pub strategy: MotionSearch,
    /// In flat Recording CRF groups with RDO and Hierarchical search,
    /// use Thorough with gradient refinement for the future P anchor.
    /// Other P pictures and the B pictures keep the configured policy.
    pub thorough_anchors: bool,
    /// Extra vertical candidates for High P pictures. Off by default.
    pub scroll: Option<ScrollSearch>,
    /// Reduce work in near-static, low-noise regions. Off by default.
    pub quiet: Option<QuietSearch>,
    /// Upper slice QP for the shortest CAVLC motion search. The next six
    /// QPs use an intermediate search. Higher QPs retain the configured
    /// search. None disables both tiers.
    pub fast_search_max_qp: Option<u8>,
    /// From this High-profile slice QP (0..=51), raise the motion search
    /// exit divisor and the RDO skip discount to at least 12 for P pictures
    /// that serve as the future anchor of a B group.
    /// Requires subpixel search and mode decision. Disabled by default.
    pub paired_search_min_qp: Option<u8>,
    /// Use quadrant RMS error for B motion. At macroblock QP 20 and
    /// above, its future P anchor also considers unrounded neighbouring
    /// vectors. Coupled and Thorough score P motion with SATD. Other
    /// strategies use RMS for these anchors at QP 20 and above.
    /// Requires High mode decision and subpixel search.
    /// With Live midpoint allocation, single-B pairs disable this
    /// option below nominal QP 26.
    /// Off by default.
    pub paired_rms: bool,
    /// Combine independent horizontal and vertical subpixel minima and
    /// verify the resulting vector, best axis and predictor with full SAD.
    pub projected_refinement: bool,
    /// Use projected refinement and verify a joint gradient estimate when
    /// a fractional offset on one axis wins. Requires subpixel search.
    pub gradient_refinement: bool,
    /// Charge coherent luma prediction errors in each 8×8 quadrant of
    /// the P motion shortlist. Does not change the final RDO metric.
    pub dc_penalty: bool,
    /// Screen each strip translation on 16 samples before the full
    /// 256-sample check. The hint still competes in macroblock search.
    pub sparse_hints: bool,
    /// Include unrounded vectors from the left, top and collocated
    /// blocks in detailed P partition search. High already does this.
    pub partition_neighbors: bool,
    /// Select local 8×8 searches by residual cost and contrast. None probes all.
    pub partition_probe: Option<PartitionProbe>,
    /// Optional fractional refinement of local P partition candidates.
    pub partition_flow: Option<PartitionFlow>,
    /// Optional local brightness checks with separate moving skip budgets.
    pub moving_skip: Option<MovingSkip>,
    /// Before motion search in Baseline or Main, check whether the inferred
    /// stationary P_Skip prediction would leave any coded residual.
    pub residual_skip: bool,
    /// Optional final skip comparison in buffered High-profile RDO.
    pub skip_rdo: Option<SkipRdo>,
    /// First macroblock QP for the final skip comparison. Zero allows all QPs.
    pub skip_rdo_min_qp: u8,
    /// In High mode decision, retain the unrounded whole-block predictor
    /// as a zero-MVD candidate at or above this macroblock QP.
    pub zero_mvd_min_qp: Option<u8>,
    /// In High mode decision, test the four adjacent quarter samples
    /// when whole-block SATD exceeds this multiple of the bit price.
    /// Requires subpixel search. None leaves refinement to the strategy.
    /// Coupled and Thorough then use the prediction residual and gradients
    /// to propose quarter-sample motion for the block and its quadrants.
    pub satd_refinement: Option<u16>,
    /// Reuse the temporal AQ motion fields to seed difficult High P blocks.
    /// Follows the source trajectory through queued B pictures.
    pub temporal_seed: bool,
    /// For unresolved P blocks, also trace the right and bottom neighbours.
    /// Requires [Self::temporal_seed]. Uses the same read-only motion fields.
    pub temporal_neighbors: bool,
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
    /// Optional spatial intra test independent of the regular SATD threshold.
    /// Requires QP >= 12 and either High RDO or unconditional CAVLC
    /// mode decision. Disabled by default.
    pub intra_probe: Option<IntraProbe>,
    /// Optional extra RDO trials around existing intra blocks in High P
    /// pictures. Has no effect without RDO.
    pub intra_clusters: Option<IntraClusters>,
    /// SATD price multiplier above which intra can challenge inter.
    pub intra_threshold: u16,
    /// SATD price multiplier above which to compare inter transforms.
    pub transform_threshold: u16,
    /// Tighten early skip by subtracting this many QP steps under RDO.
    pub skip_qp_discount: u8,
    /// Minimum recent-reference cost, in SATD price units, for trying the
    /// older P reference. None follows `intra_threshold`. Exact and simple
    /// predictions still bypass the search. Requires two active references.
    pub older_threshold: Option<u16>,
    /// Estimated overhead of a candidate from the older P reference.
    pub older_reference_bits: u8,
}

impl MotionTuning {
    // At fine quantization the residual can cheaply correct motion errors.
    // Use the ordinary search and spend up to two more QP steps on the
    // disposable midpoint. The caller only applies the discount to B.
    pub(crate) fn prepare_live_pair(&mut self, nominal: u8) -> i8 {
        if self.paired_rms && nominal < 26 {
            self.paired_rms = false;
            (26 - nominal).min(2) as i8
        } else {
            0
        }
    }

    // A six-QP increase roughly doubles the transform quantization step.
    // Spend more time finding a predictor as residuals get harder to code.
    pub(crate) fn for_slice(mut self, qp: u8, paired_anchor: bool) -> Self {
        self.paired_rms &= paired_anchor;
        // At coarse quantization a poor predictor can survive unchanged.
        // Tighten both shortcuts together so the extra blocks that reach
        // integer search also get a chance at fractional refinement.
        if paired_anchor && self.paired_search_min_qp.is_some_and(|min| qp >= min) {
            self.early_exit_divisor = self.early_exit_divisor.max(12);
            self.skip_qp_discount = self.skip_qp_discount.max(12);
        }
        let Some(max) = self.fast_search_max_qp else {
            return self;
        };
        let (iterations, divisor, split, probe) = if qp <= max {
            self.simple_skip_discount = self.simple_skip_discount.min(6);
            (2, 3, 240, 96)
        } else if qp <= max + 6 {
            (3, 8, 64, 32)
        } else {
            return self;
        };
        // Preserve tighter limits from the caller or a quiet band.
        self.diamond_iterations = self.diamond_iterations.min(iterations);
        self.early_exit_divisor = self.early_exit_divisor.min(divisor);
        self.partition_threshold = self.partition_threshold.max(split);
        if let Some(p) = &mut self.partition_probe {
            p.threshold = p.threshold.max(probe);
        }
        self
    }
}

#[test]
fn rms_scoring_only_reaches_p_slices_with_dependent_pictures() {
    let base = MotionTuning::default();
    let enabled = MotionTuning {
        paired_rms: true,
        ..base
    };
    for qp in 0..=51 {
        assert_eq!(enabled.for_slice(qp, false), base);
        assert_eq!(enabled.for_slice(qp, true), enabled);
    }
}

#[test]
fn refined_search_tightens_both_exits_on_the_current_attempt() {
    let base = MotionTuning {
        paired_search_min_qp: Some(34),
        ..Default::default()
    };
    let refined = MotionTuning {
        early_exit_divisor: 12,
        skip_qp_discount: 12,
        ..base
    };
    assert_eq!(base.for_slice(51, false), base);
    assert_eq!(base.for_slice(33, true), base);
    assert_eq!(base.for_slice(34, true), refined);
    assert_eq!(base.for_slice(51, true), refined);
    let stricter = MotionTuning {
        early_exit_divisor: 16,
        skip_qp_discount: 18,
        ..base
    };
    assert_eq!(stricter.for_slice(34, true), stricter);
    let disabled = MotionTuning::default();
    assert_eq!(disabled.for_slice(51, true), disabled);
}

#[test]
fn search_tiers_follow_each_slice_attempt_without_relaxing_caps() {
    let configured = MotionTuning {
        fast_search_max_qp: Some(27),
        diamond_iterations: 4,
        early_exit_divisor: 16,
        partition_threshold: 24,
        simple_skip_discount: 12,
        partition_probe: Some(PartitionProbe {
            threshold: 16,
            floor: 6,
            contrast: 2,
        }),
        ..Default::default()
    };
    for (qp, iters, divisor, split, threshold, discount) in [
        (27, 2, 3, 240, 96, 6),
        (28, 3, 8, 64, 32, 12),
        (33, 3, 8, 64, 32, 12),
        (34, 4, 16, 24, 16, 12),
    ] {
        let mut expected = configured;
        expected.diamond_iterations = iters;
        expected.early_exit_divisor = divisor;
        expected.partition_threshold = split;
        expected.partition_probe.as_mut().unwrap().threshold = threshold;
        expected.simple_skip_discount = discount;
        assert_eq!(configured.for_slice(qp, false), expected);
    }
    let capped = MotionTuning {
        diamond_iterations: 1,
        early_exit_divisor: 2,
        partition_threshold: 256,
        simple_skip_discount: 0,
        partition_probe: None,
        ..configured
    };
    assert_eq!(capped.for_slice(0, false), capped);
    assert_eq!(capped.for_slice(31, false), capped);
    let disabled = MotionTuning::default();
    assert_eq!(disabled.for_slice(0, false), disabled);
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
            strategy: MotionSearch::Local,
            thorough_anchors: false,
            scroll: None,
            quiet: None,
            fast_search_max_qp: None,
            paired_search_min_qp: None,
            paired_rms: false,
            projected_refinement: false,
            gradient_refinement: false,
            dc_penalty: false,
            sparse_hints: false,
            partition_neighbors: false,
            partition_probe: None,
            partition_flow: None,
            moving_skip: None,
            residual_skip: false,
            skip_rdo: None,
            skip_rdo_min_qp: 0,
            zero_mvd_min_qp: None,
            satd_refinement: None,
            temporal_seed: false,
            temporal_neighbors: false,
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
            older_threshold: None,
            older_reference_bits: 4,
            intra_clusters: None,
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
    /// In Live ABR with RDO, spend more bits on a disposable B picture
    /// exactly one frame from each P or I anchor. Below nominal QP 34,
    /// reduce a positive B offset by up to four, plus up to two more
    /// below nominal QP 26 with paired RMS. At slice QP 39 or less,
    /// cap single-list and bidirectional costs at 8 and 10 respectively.
    pub live_midpoint: bool,
    /// Use temporal direct prediction from this slice QP with RDO enabled.
    /// Live uses consecutive midpoints. Recording also supports unequal
    /// distances within a flat group of up to three disposable B pictures.
    pub temporal_direct_min_qp: Option<u8>,
    /// Also test temporal direct on nonuniform 8×8 motion in the future
    /// anchor. Requires temporal direct. Disabled by default.
    pub temporal_8x8: bool,
    /// Minimum percentage of whole, non-skipped blocks in the future
    /// anchor band with a midpoint projection spanning at most 16 pixels
    /// of combined horizontal and vertical travel. Requires temporal direct.
    pub temporal_min_coverage: Option<u8>,
    /// Try the complete spatial direct predictor if the list searches
    /// selected another motion. Accept at most this percentage of its
    /// estimated cost. Only used for spatial-direct B pictures with RDO.
    pub spatial_probe_percent: Option<u8>,
    /// Let Intra8x8 compete with a whole-block prediction on
    /// B pictures with RDO. Split motion keeps its existing comparison.
    pub intra8x8: bool,
    /// Alternatives for expensive B blocks. Intra choices also require
    /// [Self::intra8x8]. No effect without RDO.
    pub challengers: BChallengers,
    /// Price the residual of inter-coded B blocks, including motion
    /// partitions. Uses the P trellis settings for 8×8 and (optionally)
    /// 4×4 luma. Requires RDO and a nonzero [Tuning::inter8_rate].
    pub inter_trellis: bool,
    /// Deblock B pictures within each independent slice, including a
    /// reference midpoint before its children use the reconstructed samples.
    pub deblock: bool,
    /// Signalling cost of a single list. With RDO, Coupled and Thorough
    /// use CABAC prices instead for whole-block B direction comparisons.
    /// Hierarchical does the same for flat Recording CRF groups.
    pub single: u8,
    /// Signalling cost of two lists. The same exception applies as for
    /// [BPrediction::single].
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
            live_midpoint: false,
            temporal_direct_min_qp: None,
            temporal_8x8: false,
            temporal_min_coverage: None,
            spatial_probe_percent: None,
            intra8x8: false,
            challengers: BChallengers::One,
            inter_trellis: false,
            deblock: false,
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

impl BPrediction {
    pub(crate) fn midpoint_offset(self, nominal: u8, offset: i8, discount: i8) -> i8 {
        if self.live_midpoint && offset > 0 {
            // Change the discount one step at a time as ABR moves between
            // rates. Preserve a smaller configured offset as the upper bound.
            (offset - discount - 34u8.saturating_sub(nominal).min(4) as i8).max(0)
        } else {
            offset
        }
    }

    pub(crate) fn for_slice(mut self, qp: u8) -> Self {
        if self.live_midpoint && qp <= 39 {
            self.single = self.single.min(8);
            self.bidirectional = self.bidirectional.min(10);
        }
        self
    }
}

#[test]
fn fine_live_pairs_trade_rms_search_for_midpoint_detail() {
    let policy = BPrediction {
        live_midpoint: true,
        ..Default::default()
    };
    for (qp, expected) in [
        (0, 3),
        (24, 3),
        (25, 4),
        (26, 5),
        (30, 5),
        (33, 8),
        (34, 9),
        (51, 9),
    ] {
        let mut motion = MotionTuning {
            paired_rms: true,
            ..Default::default()
        };
        let discount = motion.prepare_live_pair(qp);
        assert_eq!(motion.paired_rms, qp >= 26);
        assert_eq!(policy.midpoint_offset(qp, 9, discount), expected);
        assert_eq!(policy.midpoint_offset(qp, -1, discount), -1);
        assert_eq!(policy.midpoint_offset(qp, 1, discount), i8::from(qp >= 34));
        assert_eq!(BPrediction::default().midpoint_offset(qp, 9, discount), 9);
        assert_eq!(MotionTuning::default().prepare_live_pair(qp), 0);
    }
}

#[test]
fn live_midpoint_tracks_nominal_qp_and_reprices_each_attempt() {
    let base = BPrediction::default();
    assert_eq!(base.midpoint_offset(20, 9, 0), 9);
    assert_eq!(base.for_slice(20), base);
    let policy = BPrediction {
        live_midpoint: true,
        ..base
    };
    assert_eq!(
        [0, 30, 31, 32, 33, 34, 51].map(|q| policy.midpoint_offset(q, 9, 0)),
        [5, 5, 6, 7, 8, 9, 9]
    );
    assert_eq!(policy.midpoint_offset(20, 2, 0), 0);
    assert_eq!(policy.midpoint_offset(20, -2, 0), -2);
    let fine = policy.for_slice(39);
    assert_eq!((fine.single, fine.bidirectional), (8, 10));
    assert_eq!(policy.for_slice(40), policy);
    let cheap = BPrediction {
        single: 5,
        bidirectional: 7,
        ..policy
    };
    assert_eq!(cheap.for_slice(30), cheap);
}

/// Optional ABR P_Skip relaxation under low VBV credit. Start from
/// the defaults and change one field at a time. This can hide visible motion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct VbvSkip {
    /// Wait until a P picture still exceeds the budget at QP 51. Retry
    /// once with relaxation, then keep it active while credit remains low.
    /// False applies the low-credit policy immediately.
    pub after_overflow: bool,
    /// Protect periodic IDRs using the last accepted IDR size, anticipate
    /// motion surges and allow a bounded P retry after QP 51 fails.
    /// Requires CAVLC ABR, mode decision and immediate relaxation.
    pub reserve_idr: bool,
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
            after_overflow: false,
            reserve_idr: false,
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
    /// Also seed the first Live ABR decision from prediction error on
    /// the existing MB-tree grid. Has no effect without MB-tree.
    pub residual: bool,
}

impl Default for LiveStartup {
    fn default() -> Self {
        Self {
            min_change: 12,
            detail_percent: 200,
            max_qp_delta: 16,
            residual: false,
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
    /// With B pictures enabled, keep the previous anchor in the DPB.
    /// A near-repeat is still coded as a P picture. Within a confirmed
    /// pair, a stationary P_Skip can reuse the anchor if every 8×8
    /// source tile in all three planes agrees within one level RMS and
    /// the reconstructed prediction passes the block's error checks.
    pub disposable: bool,
}

impl Default for RepeatFeedback {
    fn default() -> Self {
        Self {
            min_change: std::num::NonZeroU8::new(6).unwrap(),
            repeat_qp: 6,
            recovery_frames: 60,
            disposable: false,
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

/// How [H264Encoder::set_mb_tree] converts future use into macroblock QP offsets.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TemporalModel {
    /// Up to three steps of protection using [Tuning::dependency_thresholds].
    #[default]
    Thresholds,
    /// Track weaker texture and longer runs of reuse. Allocate two QP
    /// steps per doubling of effective dependency, including the block
    /// itself. Recording also keeps colocated flat matches and smooths
    /// the offsets across neighbouring blocks. Recording CRF weighs the
    /// prediction error against the nominal quantization step. Adds two to
    /// picture offsets (three in Recording CRF) before rate control clamps
    /// the result.
    Logarithmic,
    /// Price visible 8×8 contrast relative to the whole picture. Carry
    /// each block's weight through its motion links and use the local
    /// weight alone for disposable pictures. Includes the long-window
    /// behaviour and picture offsets of [Self::Logarithmic]. Live falls
    /// back to that model while its window repeats almost exactly.
    Visibility,
}

/// Coding choices compared on reconstructed pixels when a B block stays
/// expensive after motion search. Each one costs a complete trial.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BChallengers {
    /// Compare the whole-block prediction with at most one alternative.
    #[default]
    One,
    /// Compare a split, Intra8×8 and Intra16×16 side by side. Accept the
    /// early Direct exit less often. Stops trying Intra16×16 when most
    /// of the future anchor is itself intra.
    Intra,
    /// Also compare Intra4×4, the other prediction direction and the
    /// inferred Direct motion without a residual.
    All,
}

/// Compare more P candidates on reconstructed pixels where motion search
/// has already failed nearby. Adds Intra16×16 and the 8×8 transform on
/// split motion, and prices close intra decisions in full. Trials that
/// rarely win are thinned out within each slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntraClusters {
    /// Intra blocks required among the left, upper and upper-right
    /// neighbours and this position in the reference, 1..=4.
    pub neighbours: u8,
    /// Coarsest macroblock QP for the additional trials, 0..=51.
    pub max_qp: u8,
    /// Stop once more than this share of the slice is intra, 1..=100.
    /// Also bounds the future anchor for [BChallengers::Intra].
    pub max_percent: u8,
}

impl Default for IntraClusters {
    fn default() -> Self {
        Self {
            neighbours: 2,
            max_qp: 36,
            max_percent: 60,
        }
    }
}

/// Codec-local tuning. Start from the measured defaults and override individual values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Tuning {
    /// Round independent Baseline slice boundaries up to whole macroblock
    /// rows. Leaves an equal split unchanged and shortens the last slice
    /// when the row count is not divisible by the slice count.
    pub leading_rows: bool,
    /// Choose slice heights at each IDR from sampled luma texture.
    /// The number of parallel row bands stays fixed across the stream.
    pub balance_slices: bool,
    /// Join consecutive all-skip P slices with matching luma and chroma
    /// prediction weights at packet assembly. The configured
    /// slice count remains the number of worker bands and bounds the number
    /// of emitted slices. Leave disabled for a fixed number of slice NALs.
    pub merge_skipped_slices: bool,
    /// Rank directional luma predictions by transformed residual cost.
    /// Effective only with [H264Encoder::set_directional_intra] enabled.
    pub intra_satd: bool,
    /// Increase spatial QP separation in high-contrast slices.
    /// Requires variance AQ. Off by default. Pictures allocated by
    /// [TemporalModel::Visibility] ignore it.
    pub contrast_aq: bool,
    /// Optional ABR debt recovery and soft feedback ceiling.
    pub abr: Option<AbrTuning>,
    /// B-picture motion and direction pricing.
    pub b_prediction: BPrediction,
    /// Dependency analysis and QP mapping for buffered macroblock trees.
    /// Has no effect until [H264Encoder::set_mb_tree] is enabled.
    pub temporal_model: TemporalModel,
    /// Thresholds for one, two and three QP steps of temporal protection.
    /// Used only by [TemporalModel::Thresholds].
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
    /// Budget Live IDRs from spatial detail, expected reuse and available
    /// VBV credit. With live transitions, stop temporal AQ at confirmed
    /// layout changes even if their histograms match. Requires Live RDO and ABR.
    pub live_idr_budget: bool,
    /// Revisit the IDR once if the escaped packet substantially exceeds
    /// a third of VBV capacity. Requires live_idr_budget.
    pub live_idr_recheck: bool,
    /// Use adjacent previews to protect Live ABR from motion bursts,
    /// confirm layout changes before frame reordering and recover credit
    /// during sustained stills. Applies only to Live with RDO.
    pub live_transitions: bool,
    /// Gate the abrupt-motion QP increase on the credit that would remain
    /// after a packet the size of the last IDR. Requires live_transitions.
    pub live_transition_credit: bool,
    /// Override the number of changed samples allowed per 256-sample band
    /// after four consecutive near-static steps in reordered Live ABR with
    /// RDO and at most 65% buffer credit. None keeps the normal band test.
    pub live_still_misses: Option<u8>,
    /// Optional protection for bursts at coarse QP. None preserves normal
    /// skip thresholds, including on the final VBV retry.
    pub vbv_skip: Option<VbvSkip>,
    /// P prediction and early exit.
    pub motion: MotionTuning,
    /// Try lowering each of the last four nonzero magnitudes independently.
    /// Only active in Recording with RDO. Disabled by default.
    /// When both searches are enabled, `inter4_trellis` takes precedence.
    pub inter4_rdo: Inter4Rdo,
    /// CABAC price for 8×8 inter coefficient decisions, in sixteenths of
    /// the RDO bit price. Zero keeps scalar rounding. Requires High RDO.
    pub inter8_rate: u8,
    /// Extend the P-picture 8×8 luma trellis to nonempty 4×4 inter blocks.
    /// Uses the same bit price. Requires RDO and a nonzero `inter8_rate`.
    pub inter4_trellis: bool,
    /// Lower the P inter trellis bit price in smooth 8×8 source regions.
    /// The chosen transform size does not affect the activity estimate.
    /// Recording also weights luma distortion by scan position, prices
    /// directional intra coefficients, tracks magnitude contexts in reverse
    /// scan order and compares the cost of chroma
    /// residuals with their reconstruction gain.
    /// Requires RDO and a nonzero [Self::inter8_rate].
    pub local_trellis: bool,
    /// Emphasize persistent game detail in temporal AQ and adapt the luma
    /// frequency weights to local variance and QP. Requires Recording RDO
    /// and local trellis.
    pub game_detail: bool,
    /// Price Intra4×4 and Intra8×8 coefficients with CABAC, taking local
    /// contrast and the reuse of reconstructed edges into account. Requires RDO.
    pub intra_trellis: bool,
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
            balance_slices: false,
            merge_skipped_slices: false,
            intra_satd: false,
            contrast_aq: false,
            abr: None,
            b_prediction: Default::default(),
            temporal_model: TemporalModel::default(),
            dependency_thresholds: [352, 704, 1408],
            b_dependency_strength: 0,
            inter4_rdo: Inter4Rdo::Off,
            inter8_rate: 0,
            inter4_trellis: false,
            local_trellis: false,
            game_detail: false,
            intra_trellis: false,
            structural_rdo: 0,
            live_startup: None,
            live_idr_budget: false,
            live_idr_recheck: false,
            live_transitions: false,
            live_transition_credit: false,
            live_still_misses: None,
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

    // The contrast option and the temporal model for one picture.
    // Visibility already accounts for texture across the whole frame.
    pub(crate) fn allocation(&self, quiet: bool) -> (bool, TemporalModel) {
        let model = if quiet {
            TemporalModel::Logarithmic
        } else {
            self.temporal_model
        };
        (
            self.contrast_aq && model != TemporalModel::Visibility,
            model,
        )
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
                response: AbrResponse::Steps,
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
            || (tuning.game_detail
                && (self.rdo != Some(super::EncodingMode::Recording) || !tuning.local_trellis))
            || (tuning.intra_trellis && self.rdo.is_none())
            || ((tuning.inter4_trellis
                || tuning.local_trellis
                || tuning.b_prediction.inter_trellis)
                && (self.rdo.is_none() || tuning.inter8_rate == 0))
            || (tuning.contrast_aq && !self.tools.variance_aq)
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
            || tuning.motion.fast_search_max_qp.is_some_and(|qp| {
                qp > 51 || self.tools.entropy != crate::Entropy::Cavlc || !self.tools.mode_decision
            })
            || tuning.motion.paired_search_min_qp.is_some_and(|qp| qp > 51)
            || ((tuning.motion.paired_rms || tuning.motion.paired_search_min_qp.is_some())
                && (!self.bands[0].high() || !self.tools.subpixel || !self.tools.mode_decision))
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
            || tuning
                .motion
                .partition_flow
                .is_some_and(|p| !(1..=16).contains(&p.gain) || !(1..=4).contains(&p.limit))
            || tuning.motion.early_exit_divisor == 0
            || tuning.vbv_skip.is_some_and(|v| {
                v.first_qp > 51
                    || !(1..=100).contains(&v.credit_percent)
                    || (v.reserve_idr
                        && (v.after_overflow
                            || self.tools.entropy != crate::Entropy::Cavlc
                            || !self.tools.mode_decision
                            || !self.rate.is_abr()))
            })
            || (tuning.live_idr_budget && !self.live_abr_rdo())
            || (tuning.live_idr_recheck && !tuning.live_idr_budget)
            || (tuning.live_transition_credit && !tuning.live_transitions)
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
            || tuning
                .b_prediction
                .temporal_direct_min_qp
                .is_some_and(|q| q > 51)
            || (tuning.b_prediction.temporal_8x8
                && tuning.b_prediction.temporal_direct_min_qp.is_none())
            || tuning.b_prediction.temporal_min_coverage.is_some_and(|p| {
                !(1..=100).contains(&p) || tuning.b_prediction.temporal_direct_min_qp.is_none()
            })
            || tuning
                .b_prediction
                .spatial_probe_percent
                .is_some_and(|p| !(1..=100).contains(&p))
            || tuning.motion.intra_clusters.is_some_and(|c| {
                !(1..=4).contains(&c.neighbours)
                    || c.max_qp > 51
                    || !(1..=100).contains(&c.max_percent)
            })
            || tuning.motion.simple_skip_discount > 51
            || (tuning.motion.temporal_neighbors && !tuning.motion.temporal_seed)
            || tuning.motion.vector_price_cap == 0
            || tuning.motion.inter4_price > 64
            || tuning.motion.p_vector_rate > 16
            || tuning.motion.skip_qp_discount > 51
            || tuning.motion.skip_rdo_min_qp > 51
            || ((tuning.motion.satd_refinement.is_some()
                || tuning.motion.strategy != MotionSearch::Local)
                && !(self.bands[0].high() && self.tools.subpixel && self.tools.mode_decision))
            || tuning
                .motion
                .zero_mvd_min_qp
                .is_some_and(|q| q > 51 || !self.bands[0].high())
            || tuning
                .motion
                .skip_rdo
                .is_some_and(|p| !(1..=64).contains(&p.rate) || p.mse == 0)
            || tuning.dependency_thresholds[0] == 0
            || !tuning.dependency_thresholds.windows(2).all(|w| w[0] < w[1])
            || g.pan_limit.is_some_and(|p| p.percent() > 100)
            || g.step_limit.is_some_and(|s| s.percent > 100)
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
                q.disposable_b,
                q.outer_b_delta,
                q.reference_b,
            ]
            .iter()
            .any(|p| p.unsigned_abs() > 51)
            || (i16::from(q.disposable_b) + i16::from(q.outer_b_delta)).unsigned_abs() > 51
        {
            return Err(Error::Range);
        }
        // Rebuild both margins on reset if a retained adaptive layout or
        // a change in CAVLC rounding requires different boundaries.
        let leading = self.tools.entropy == crate::Entropy::Cavlc && tuning.leading_rows;
        if !tuning.balance_slices
            && (self.tuning.balance_slices
                || (self.tools.entropy == crate::Entropy::Cavlc
                    && self.tuning.leading_rows != leading))
        {
            self.bands = crate::slices::Band::split_rows(
                self.stream.media,
                (self.bands.len() as u8).try_into().unwrap(),
                self.bands[0].high(),
                leading,
            )?;
        }
        self.rate.abr = tuning.abr;
        self.rate
            .reserve_idr(tuning.vbv_skip.is_some_and(|v| v.reserve_idr));
        self.tuning = tuning;
        Ok(())
    }
}

#[test]
fn disposable_offsets_follow_group_position() {
    let qp = TemporalQp {
        disposable_b: 7,
        outer_b_delta: 3,
        ..Default::default()
    };
    assert_eq!(qp.disposable_offset(1, 1), 7);
    assert_eq!([2, 1].map(|n| qp.disposable_offset(2, n)), [7, 7]);
    assert_eq!([3, 2, 1].map(|n| qp.disposable_offset(3, n)), [10, 7, 10]);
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
