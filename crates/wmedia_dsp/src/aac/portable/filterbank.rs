use super::*;

/// Stop at the first nonzero group. Both signs of zero represent silence.
/// AAC uses full 16-sample groups for both long and short spectra.
#[inline]
pub fn silent<const N: usize>(spectrum: &[f32; N]) -> bool {
    const { assert!(N.is_multiple_of(16)) };
    let s = baseline();
    spectrum.as_chunks::<16>().0.iter().all(|group| {
        fearless_simd::f32x16::from_slice(s, group)
            .simd_eq(0.)
            .all_true()
    })
}

/// Fold a windowed MDCT input into a half-length DCT-IV input.
/// Each quarter of the window must contain complete groups of four.
pub fn fold(z: &[f32], out: &mut [f32]) {
    let h = z.len() / 4;
    assert!(h.is_multiple_of(4) && z.len() == 4 * h && out.len() == 2 * h);
    let (a, rest) = z.split_at(h);
    let (b, rest) = rest.split_at(h);
    let (c, d) = rest.split_at(h);
    let (first, second) = out.split_at_mut(h);
    let s = baseline();
    for i in (0..h).step_by(4) {
        let j = h - i - 4;
        let l = V::from_slice(s, &a[i..][..4]);
        let r = V::from_slice(s, &b[j..][..4]).reverse();
        let back = V::from_slice(s, &c[j..][..4]).reverse();
        let end = V::from_slice(s, &d[i..][..4]);
        (-back - end).store_slice(&mut first[i..][..4]);
        (l - r).store_slice(&mut second[i..][..4]);
    }
}

/// Emit the previous overlap plus a long transform, saving the second
/// half of its window. All slices have the same length, a multiple of eight.
#[inline]
pub fn overlap(
    spectrum: &[f32],
    rise: &[f32],
    fall: &[f32],
    previous: &mut [f32],
    out: &mut [f32],
) {
    let (h, n) = lengths(spectrum, rise, fall);
    assert_eq!(out.len(), n);
    assert_eq!(previous.len(), n);
    let s = baseline();
    for i in (0..h).step_by(4) {
        let j = n - i - 4;
        let load = |p: &[f32], at: usize| V::from_slice(s, &p[at..][..4]);
        let early = load(spectrum, h + i);
        // Read both old ends before overwriting them for the next frame.
        let late = load(spectrum, h - i - 4);
        let low = load(previous, i) + early * load(rise, i);
        let high = load(previous, j) - early.reverse() * load(rise, j);
        low.store_slice(&mut out[i..][..4]);
        high.store_slice(&mut out[j..][..4]);
        (-late.reverse() * load(fall, j).reverse()).store_slice(&mut previous[i..][..4]);
        (-late * load(fall, i).reverse()).store_slice(&mut previous[j..][..4]);
    }
}

/// Add a short transform to a running sum twice its length. Each slope
/// spans the transform, whose length is a multiple of eight.
#[inline]
pub fn add_window(spectrum: &[f32], rise: &[f32], fall: &[f32], sum: &mut [f32]) {
    let (h, n) = lengths(spectrum, rise, fall);
    assert_eq!(sum.len(), 2 * n);
    let s = baseline();
    for i in (0..h).step_by(4) {
        let j = n - i - 4;
        let load = |p: &[f32], at: usize| V::from_slice(s, &p[at..][..4]);
        let early = load(spectrum, h + i);
        let late = load(spectrum, i);
        (load(sum, i) + early * load(rise, i)).store_slice(&mut sum[i..][..4]);
        (load(sum, j) - early.reverse() * load(rise, j)).store_slice(&mut sum[j..][..4]);
        let k = n + h - i - 4;
        (load(sum, k) - late.reverse() * load(fall, h + i).reverse())
            .store_slice(&mut sum[k..][..4]);
        let k = n + h + i;
        (load(sum, k) - late * load(fall, h - i - 4).reverse()).store_slice(&mut sum[k..][..4]);
    }
}

#[inline]
fn lengths(spectrum: &[f32], rise: &[f32], fall: &[f32]) -> (usize, usize) {
    let n = spectrum.len();
    assert!(n.is_multiple_of(8) && rise.len() == n && fall.len() == n);
    (n / 2, n)
}
