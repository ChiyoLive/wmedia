use super::*;
use fearless_simd::i32x4 as I;

/// Sum products in four independent lanes, then add the lanes in order.
/// The encoder's psychoacoustic bands and TNS estimator use whole groups.
#[inline]
pub fn correlate(a: &[f32], b: &[f32]) -> f32 {
    assert!(a.len().is_multiple_of(4) && b.len() >= a.len());
    let s = baseline();
    let mut sum = V::splat(s, 0.);
    for (x, y) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0) {
        sum += V::from_slice(s, x) * V::from_slice(s, y);
    }
    sum.as_slice().iter().sum()
}

/// Sum squared magnitudes in the encoder's four-lane order.
#[inline]
pub fn energy(x: &[f32]) -> f32 {
    correlate(x, x)
}

/// Raise the magnitudes of a complete band to the 3/4 power and return
/// the largest one. The band length is a multiple of four.
#[inline]
pub fn magnitudes(root: &mut [f32], spec: &[f32]) -> f32 {
    assert!(root.len().is_multiple_of(4) && root.len() == spec.len());
    let s = baseline();
    let mut peak = V::splat(s, 0.);
    for (r, x) in root
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(spec.as_chunks::<4>().0)
    {
        let x = V::from_slice(s, x).abs();
        let v = (x * x.sqrt()).sqrt();
        v.store_slice(r);
        peak = peak.max(v);
    }
    peak.reduce_max()
}

// At 1.5 * 2^23 the low mantissa bits contain the rounded integer.
#[inline(always)]
fn quant<S: Simd>(root: V<S>, gain: f32, bias: f32) -> I<S> {
    let levels = root * gain + (bias - 0.5) + 12_582_912.;
    levels.bitcast::<I<S>>() & 0x3fff
}

/// Quantize complete groups of four lines with the encoder's gain and
/// rounding offset. Restore the sign from the original spectrum.
#[inline]
pub fn quantize_band(out: &mut [i32], root: &[f32], spec: &[f32], gain: f32, bias: f32) {
    assert!(root.len().is_multiple_of(4) && root.len() == spec.len() && out.len() == root.len());
    let s = baseline();
    let input = root.as_chunks::<4>().0.iter().zip(spec.as_chunks::<4>().0);
    for (q, (r, x)) in out.as_chunks_mut::<4>().0.iter_mut().zip(input) {
        let v = quant(V::from_slice(s, r), gain, bias);
        V::from_slice(s, x).simd_lt(0.).select(-v, v).store_slice(q);
    }
}

/// Quantize a band of complete groups of four to unsigned levels and
/// accumulate squared reconstruction error in spectral order. The table
/// contains at least 8192 powers for the 13-bit levels.
#[inline]
pub fn quantize_noise(
    out: &mut [i32],
    root: &[f32],
    spec: &[f32],
    gain: f32,
    bias: f32,
    power: &[f32],
    step: f32,
) -> f32 {
    assert!(root.len().is_multiple_of(4) && root.len() == spec.len() && out.len() == root.len());
    let power = &power[..8192];
    let s = baseline();
    let input = root.as_chunks::<4>().0.iter().zip(spec.as_chunks::<4>().0);
    let mut noise = 0.;
    for (q, (r, x)) in out.as_chunks_mut::<4>().0.iter_mut().zip(input) {
        let v = quant(V::from_slice(s, r), gain, bias);
        v.store_slice(q);
        let restored = V::from_fn(s, |i| power[(q[i] & 0x1fff) as usize]) * step;
        let err = V::from_slice(s, x).abs() - restored;
        for e in (err * err).to_array() {
            noise += e;
        }
    }
    noise
}
