//! Analysis and synthesis of eight QMF slots at a time. The decoder
//! keeps the windows, transform plans and filter memory.
use super::*;

/// Append the analysis input, bounding extreme samples before energy
/// estimation. Keep NaNs unchanged for the decoder's finiteness check.
pub fn append_bounded(dst: &mut Vec<f32>, src: &[f32]) {
    dst.reserve(src.len());
    let s = baseline();
    let (blocks, tail) = src.as_chunks::<4>();
    for x in blocks {
        let v = V::from_slice(s, x);
        let v = v.simd_eq(v).select(v.clamp(-1e9, 1e9), v);
        dst.extend_from_slice(&v.to_array());
    }
    dst.extend(tail.iter().map(|x| x.clamp(-1e9, 1e9)));
}

/// Window the 320 samples for one lane of an eight-slot batch. Fold into
/// two 32-point transforms, reversing the sine input.
pub fn analysis_lane(
    input: &[f32; 320],
    window: &[[f32; 64]; 5],
    lane: usize,
    re: &mut [[f32; 8]; 32],
    im: &mut [[f32; 8]; 32],
) {
    let s = baseline();
    let weighted = |i: usize| {
        let term = |j: usize| {
            W::from_slice(s, &input[j * 64 + i..][..8]) * W::from_slice(s, &window[j][i..][..8])
        };
        term(0) + term(1) + term(2) + term(3) + term(4)
    };
    for i in (0..32).step_by(8) {
        let a = weighted(56 - i).reverse();
        let b = weighted(i);
        let (diff, sum) = ((a - b).to_array(), (a + b).to_array());
        for k in 0..8 {
            re[i + k][lane] = diff[k];
            im[31 - i - k][lane] = sum[k];
        }
    }
}

/// Apply the analysis rotation after both DCTs. The last batch may have
/// fewer than eight output slots. Upper bands remain untouched.
pub fn analysis_rotate(
    out: &mut [Slot],
    re: &[[f32; 8]; 32],
    im: &[[f32; 8]; 32],
    twiddles: &[(f32, f32)],
) {
    assert!(out.len() <= 8 && twiddles.len() == 32);
    let s = baseline();
    for (k, &(cos, sin)) in twiddles.iter().enumerate() {
        let a = W::from_slice(s, &re[k]);
        let mut b = W::from_slice(s, &im[k]);
        if k % 2 == 1 {
            b = -b;
        }
        let (x, y) = (
            (a * cos - b * sin).to_array(),
            (a * sin + b * cos).to_array(),
        );
        for (i, slot) in out.iter_mut().enumerate() {
            slot.re[k] = x[i];
            slot.im[k] = y[i];
        }
    }
}

/// Rotate the 32 or 64 active bands of eight slots before synthesis.
/// The sine transform changes the signs before the DCT.
pub fn synthesis_rotate(
    slots: &[Slot; 8],
    twiddles: &[(f32, f32)],
    re: &mut [[f32; 8]],
    im: &mut [[f32; 8]],
) {
    assert!(
        matches!(twiddles.len(), 32 | 64) && re.len() == twiddles.len() && im.len() == re.len()
    );
    let s = baseline();
    for (k, &(cos, sin)) in twiddles.iter().enumerate() {
        let a = W::from_fn(s, |j| slots[j].re[k]);
        let b = W::from_fn(s, |j| slots[j].im[k]);
        let y = a * sin + b * cos;
        (a * cos - b * sin).store_slice(&mut re[k]);
        (if k % 2 == 0 { y } else { -y }).store_slice(&mut im[k]);
    }
}

/// Write the sum and difference of two DCT outputs into the early and
/// late halves of the synthesis history. `at` follows the nine saved slots.
pub fn synthesis_store(values: &mut [[f32; 41]], at: usize, re: &[[f32; 8]], im: &[[f32; 8]]) {
    let n = re.len();
    assert!(n == im.len() && 2 * n == values.len() && at <= 33);
    let s = baseline();
    let (early, late) = values.split_at_mut(n);
    for i in 0..n {
        let (a, b) = (W::from_slice(s, &re[i]), W::from_slice(s, &im[n - 1 - i]));
        (b - a).store_slice(&mut early[i][at..][..8]);
        (b + a).store_slice(&mut late[n - 1 - i][at..][..8]);
    }
}

/// Produce the 32 time slots for one sample position. Pair each early
/// tap with a late tap one slot earlier. Apply gain after the final sum.
pub fn synthesis_window(
    early: &[f32; 41],
    late: &[f32; 41],
    window: &[[f32; 2]; 5],
    gain: f32,
) -> [f32; 32] {
    let s = baseline();
    let mut sums = [W::splat(s, 0.); 4];
    for (tap, &[a, b]) in window.iter().enumerate() {
        for (i, sum) in sums.iter_mut().enumerate() {
            let at = 9 - 2 * tap + 8 * i;
            *sum += W::from_slice(s, &early[at..][..8]) * a
                + W::from_slice(s, &late[at - 1..][..8]) * b;
        }
    }
    sums.map(|x| (x * gain).to_array())
        .as_flattened()
        .try_into()
        .unwrap()
}
