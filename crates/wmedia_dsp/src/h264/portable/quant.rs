use super::*;

#[inline(always)]
fn quantized<S: Simd>(v: V<S>, factor: V<S>, bias: i32, shift: u32) -> V<S> {
    let magnitude = (v.abs() * factor + bias) >> shift;
    let sign = v >> 31;
    (magnitude ^ sign) - sign
}

#[inline(always)]
fn coefficients<S: Simd, T: fearless_simd::SimdBase<S, Element = i32>, const N: usize>(
    s: S,
    values: &[i32; N],
    factors: &[i32; N],
    transform: impl Fn(T, T) -> T,
) -> [i32; N] {
    const { assert!(matches!(N, 4 | 16 | 64) && N.is_multiple_of(T::LEN)) };
    let mut out = [0; N];
    for i in (0..N).step_by(T::LEN) {
        let load = |a: &[i32; N]| T::from_slice(s, &a[i..][..T::LEN]);
        transform(load(values), load(factors)).store_slice(&mut out[i..][..T::LEN]);
    }
    out
}

/// Quantize 2×2, 4×4 or 8×8 coefficients in raster order. Factors and
/// rounding bias are nonnegative, and the biased products fit in i32.
/// The encoder chooses the bias, which is below one quantization step.
#[inline]
pub fn quantize<const N: usize>(
    coeff: &[i32; N],
    factors: &[i32; N],
    bias: i32,
    shift: u32,
) -> [i32; N] {
    assert!(shift < 31 && (0..(1 << shift)).contains(&bias));
    coefficients(baseline(), coeff, factors, |v, m| {
        quantized(v, m, bias, shift)
    })
}

/// Nearest unsigned levels for 4×4 or 8×8 trellis search. Same input range as
/// [`quantize`], with a positive shift and half-step rounding.
#[inline]
pub fn nearest_levels<const N: usize>(
    coeff: &[i32; N],
    factors: &[i32; N],
    shift: u32,
) -> [i32; N] {
    assert!((1..31).contains(&shift));
    let bias = 1 << (shift - 1);
    // Give the compiler a full 4×4 group of independent products.
    // Groups of four cost more on the measured x86-64 baseline.
    coefficients(
        baseline(),
        coeff,
        factors,
        |v: fearless_simd::i32x16<_>, m| (v.abs() * m + bias) >> shift,
    )
}

/// Multiply by the inverse factors, shift left and round the final
/// right shift toward positive infinity at ties. Products and adds
/// wrap at 32 bits as in the decoder's single-coefficient path.
#[inline]
pub fn rescale<const N: usize>(
    levels: &[i32; N],
    factors: &[i32; N],
    left: u32,
    right: u32,
) -> [i32; N] {
    assert!(left < 32 && right < 31);
    let round = (1 << right) >> 1;
    // Shifting the factor first is equivalent modulo 2^32.
    coefficients(baseline(), levels, factors, |v: V<_>, m| {
        (v * (m << left) + round) >> right
    })
}

/// Add one coefficient's inverse-basis contribution to an unrounded
/// 4×4 reconstruction and round once, in 1/64 residual units.
#[inline]
pub fn inverse_step(base: &Block, basis: &Block, change: i32) -> Block {
    coefficients(baseline(), base, basis, |v: V<_>, m| {
        (v + m * change + 32) >> 6
    })
}

impl Quant4 {
    #[inline]
    pub(in crate::h264) fn apply(self, mut coeff: Block) -> Block {
        let s = baseline();
        let bias = (1 << self.shift) / 3;
        let [a, b, c] = self.mul.map(i32::from);
        let factors = [[a, b, a, b], [b, c, b, c]].map(|v| V::from_slice(s, &v));
        for (j, row) in coeff.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let v = V::from_slice(s, row);
            quantized(v, factors[j & 1], bias, self.shift).store_slice(row);
        }
        coeff
    }
}

pub(in crate::h264) fn chroma_levels<const RAW: bool>(
    src: &Chroma8,
    pred: &Chroma8,
    q: Quant4,
    out: &mut [Block; 4],
) -> ([i32; 4], u8) {
    let mut dc = [0; 4];
    let mut mask = 0;
    for (i, dst) in out.iter_mut().enumerate() {
        let (x, y) = (i % 2 * 4, i / 2 * 4);
        let mut coeff = forward(difference(src, pred, x, y));
        dc[i] = std::mem::take(&mut coeff[0]);
        let values = q.apply(coeff);
        if values != [0; 16] {
            *dst = if RAW { coeff } else { values };
            mask |= 1 << i;
        }
    }
    (dc, mask)
}

pub(in crate::h264) fn levels(
    src: &Luma16,
    pred: &Luma16,
    q: Quant4,
    out: &mut [Block; 16],
) -> u16 {
    luma_levels::<false>(src, pred, q, out, None)
}

pub(in crate::h264) fn candidates(
    src: &Luma16,
    pred: &Luma16,
    q: Quant4,
    out: &mut [Block; 16],
) -> u16 {
    luma_levels::<true>(src, pred, q, out, None)
}

pub(in crate::h264) fn intra16_levels(
    src: &Luma16,
    pred: &Luma16,
    q: Quant4,
    out: &mut [Block; 16],
) -> (Block, u16) {
    let mut dc = [0; 16];
    let mask = luma_levels::<false>(src, pred, q, out, Some(&mut dc));
    (dc, mask)
}

#[inline]
fn luma_levels<const RAW: bool>(
    src: &Luma16,
    pred: &Luma16,
    q: Quant4,
    out: &mut [Block; 16],
    mut dc: Option<&mut Block>,
) -> u16 {
    let mut mask = 0;
    for (i, dst) in out.iter_mut().enumerate() {
        let x = i / 4 % 2 * 8 + i % 2 * 4;
        let y = i / 8 * 8 + i / 2 % 2 * 4;
        let mut coeff = forward(difference(src, pred, x, y));
        if let Some(dc) = dc.as_deref_mut() {
            dc[y + x / 4] = std::mem::take(&mut coeff[0]);
        }
        let values = q.apply(coeff);
        if values != [0; 16] {
            *dst = if RAW { coeff } else { values };
            mask |= 1 << i;
        }
    }
    mask
}
