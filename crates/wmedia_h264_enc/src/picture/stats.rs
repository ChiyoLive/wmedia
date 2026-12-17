use super::Picture;

/// Committed output. Counts the accepted attempt, excluding work discarded by retries.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PictureStats {
    /// True for B pictures.
    pub bidirectional: bool,
    /// True for reference pictures (including IDR).
    pub reference: bool,
    /// Slice QP of the first attempt.
    pub initial_qp: u8,
    /// Extra attempts made for this access unit to fit the buffer.
    pub retries: u32,
    /// Coded macroblocks, including partial edge blocks.
    pub blocks: u32,
    /// Skipped macroblocks.
    pub skips: u32,
    /// Intra macroblocks, including PCM.
    pub intra: u32,
    /// Macroblocks with nonzero coded block pattern, excluding PCM.
    pub coded: u32,
    /// Macroblocks using the 8x8 transform.
    pub large: u32,
    /// Full-block forward searches, including B pictures that search their past anchor.
    pub searches: u32,
    /// Integer diamond iterations across the three step sizes.
    pub rounds: u32,
    /// Searches where the diamond strictly improved the best initial cost.
    pub improvements: u32,
    /// Full-block fractional refinement calls.
    pub refinements: u32,
    /// Intra luma, inter 4x4 luma, inter 8x8 luma and chroma residual bits in Q8.
    /// Omits coded block patterns, QP deltas, PCM payload and escaping.
    pub residual_q8: [u64; 4],
}

#[derive(Default)]
pub(super) struct SearchStats {
    pub searches: u32,
    pub rounds: u32,
    pub improvements: u32,
    pub refinements: u32,
}

impl Picture {
    pub(crate) fn reset_search_stats(&mut self) {
        self.search_stats = SearchStats::default();
    }

    pub(crate) fn collect_stats(&self, totals: &mut PictureStats) {
        totals.searches += self.search_stats.searches;
        totals.rounds += self.search_stats.rounds;
        totals.improvements += self.search_stats.improvements;
        totals.refinements += self.search_stats.refinements;
        for (sum, bits) in totals.residual_q8.iter_mut().zip(self.residual_q8) {
            *sum += bits;
        }
        for (m, motion) in self.meta.iter().zip(&self.motion) {
            // A backward-only B block has no forward motion field.
            let intra = m.b_intra || (!totals.bidirectional && motion.is_none());
            totals.blocks += 1;
            totals.skips += u32::from(m.skip);
            totals.intra += u32::from(intra);
            totals.coded += u32::from(!m.pcm && !m.skip && m.pattern != 0);
            totals.large += u32::from(!m.skip && m.large);
            totals.residual_q8[usize::from(!intra)] += u64::from(m.cavlc_bits[0]) << 8;
            totals.residual_q8[3] += u64::from(m.cavlc_bits[1]) << 8;
        }
    }
}
