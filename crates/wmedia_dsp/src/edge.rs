//! What the loop filters of VP8 and VP9 have in common.

/// Thresholds of the loop filter.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Limits {
    /// For the step at the edge.
    pub edge: u8,
    /// For the steps between other neighbors.
    pub interior: u8,
    /// Larger steps next to the edge count as detail.
    pub variance: u8,
}

/// The direction of an edge.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Edge {
    /// Between two columns.
    Vertical,
    /// Between two rows.
    Horizontal,
}
