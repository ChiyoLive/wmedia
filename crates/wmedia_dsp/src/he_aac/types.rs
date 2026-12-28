/// Real and imaginary samples at a single time.
#[derive(Clone, Copy)]
pub struct Bands<const N: usize> {
    /// Real components, in frequency order.
    pub re: [f32; N],
    /// Imaginary components in the same order.
    pub im: [f32; N],
}

impl<const N: usize> Bands<N> {
    /// An empty slot for filtering and delay history.
    pub const ZERO: Self = Self {
        re: [0.; N],
        im: [0.; N],
    };
}

/// All complex bands of one SBR filter-bank slot.
pub type Slot = Bands<64>;
