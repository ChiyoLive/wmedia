//! Loop filtering across four independent lines at a time.
use super::*;

#[inline(always)]
fn smooth<B: Simd, const N: usize>(
    v: &[V<B>; 16],
    out: &mut [V<B>; 16],
    mask: fearless_simd::mask32x4<B>,
) {
    // Replicate the outermost sample at each end. A sliding window
    // of 2N-1 samples plus the centre gives each output weight 2N.
    let base = 8 - N;
    let last = 8 + N - 1;
    let mut sum = v[base] * (N as i32);
    for &value in &v[base + 1..=7] {
        sum += value;
    }
    for i in base + 1..last {
        sum += v[(i + N - 1).min(last)] - v[i.saturating_sub(N).max(base)];
        let avg = (sum + v[i] + N as i32) >> (N.ilog2() + 1);
        out[i] = mask.select(avg, out[i]);
    }
}

#[inline(always)]
pub(crate) fn filter<S: Sample, const WIDTH: usize>(
    data: &mut [S],
    stride: usize,
    edge: Edge,
    limits: &[Limits],
) {
    let s = baseline();
    let (step, along) = match edge {
        Edge::Vertical => (1, stride),
        Edge::Horizontal => (stride, 1),
    };
    let scale = (S::MOST + 1) >> 8;
    let start = if WIDTH > 8 { 0 } else { 4 };
    let zero = V::splat(s, 0);
    for (n, limit) in limits.iter().enumerate() {
        let inside = i32::from(limit.interior) * scale;
        let variance = i32::from(limit.variance) * scale;
        let mid = 128 * scale;
        for j in [0, 4] {
            let pos = |i: usize, k: usize| (8 * n + j + k) * along + (i - start) * step;
            let mut v = [zero; 16];
            for (i, tap) in v.iter_mut().enumerate().take(16 - start).skip(start) {
                *tap = V::from_fn(s, |k| data[pos(i, k)].to_i32());
            }
            let [p1, p, q, q1] = [v[6], v[7], v[8], v[9]];
            let jump = (p - q).abs() * 2 + ((p1 - q1).abs() >> 1);
            let mut active = jump.simd_le(i32::from(limit.edge) * scale);
            for i in 1..4 {
                active = active
                    & (v[7 - i] - v[8 - i]).abs().simd_le(inside)
                    & (v[8 + i] - v[7 + i]).abs().simd_le(inside);
            }
            if active.to_bitmask() == 0 {
                continue;
            }
            let detail = (p1 - p).abs().max((q1 - q).abs()).simd_gt(variance);
            let outer = detail.select((p1 - q1).clamp(-mid, mid - 1), zero);
            let f = (outer + (q - p) * 3).clamp(-mid, mid - 1);
            let a = (f + 4).clamp(-mid, mid - 1) >> 3;
            let b = (f + 3).clamp(-mid, mid - 1) >> 3;
            let delta = detail.select(zero, (a + 1) >> 1);
            let mut out = v;
            out[6] = (p1 + delta).clamp(0, S::MOST);
            out[7] = (p + b).clamp(0, S::MOST);
            out[8] = (q - a).clamp(0, S::MOST);
            out[9] = (q1 - delta).clamp(0, S::MOST);
            let mut first = 6;
            if WIDTH > 4 {
                let mut flat = active;
                for i in 1..4 {
                    flat = flat
                        & (v[7 - i] - p).abs().simd_le(scale)
                        & (v[8 + i] - q).abs().simd_le(scale);
                }
                if flat.to_bitmask() != 0 {
                    smooth::<_, 4>(&v, &mut out, flat);
                    first = 5;
                    if WIDTH > 8 {
                        for i in 4..8 {
                            flat = flat
                                & (v[7 - i] - p).abs().simd_le(scale)
                                & (v[8 + i] - q).abs().simd_le(scale);
                        }
                        if flat.to_bitmask() != 0 {
                            smooth::<_, 8>(&v, &mut out, flat);
                            first = 1;
                        }
                    }
                }
            }
            for i in first..16 - first {
                for (k, n) in active
                    .select(out[i], v[i])
                    .to_array()
                    .into_iter()
                    .enumerate()
                {
                    data[pos(i, k)] = S::from_i32(n);
                }
            }
        }
    }
}
