use super::*;

// Four parallel edge lines. WIDE filters macroblock boundaries and
// SIMPLE reads only the central four samples of each line.
fn filter<const COLUMNS: bool, const WIDE: bool, const SIMPLE: bool, const N: usize>(
    data: &mut [u8],
    stride: usize,
    limits: Limits,
) {
    let s = baseline();
    let (along, step) = if COLUMNS { (stride, 1) } else { (1, stride) };
    let start = if SIMPLE { 2 } else { 0 };
    let zero = V::splat(s, 0);
    for k in (0..N).step_by(4) {
        let pos = |i: usize, j: usize| (k + j) * along + (i - start) * step;
        let mut taps = [zero; 8];
        for (i, v) in taps.iter_mut().enumerate().take(8 - start).skip(start) {
            *v = V::from_fn(s, |j| i32::from(data[pos(i, j)]));
        }
        let [p3, p2, p1, p, q, q1, q2, q3] = taps;
        let jump = (p - q).abs() * 2 + ((p1 - q1).abs() >> 1);
        let mut active = jump.simd_le(i32::from(limits.edge));
        if !SIMPLE {
            let grad = [p3 - p2, p2 - p1, p1 - p, q1 - q, q2 - q1, q3 - q2];
            for d in grad {
                active &= d.abs().simd_le(i32::from(limits.interior));
            }
        }
        let high = (p1 - p)
            .abs()
            .max((q1 - q).abs())
            .simd_gt(i32::from(limits.variance));
        let cross = (p1 - q1).clamp(-128, 127);
        let outer = if SIMPLE || WIDE {
            cross
        } else {
            high.select(cross, zero)
        };
        let f = (outer + (q - p) * 3).clamp(-128, 127);
        let a = (f + 4).clamp(-128, 127) >> 3;
        let b = (f + 3).clamp(-128, 127) >> 3;
        let mut delta = [zero; 8];
        delta[3] = b;
        delta[4] = -a;
        if WIDE {
            for (i, w) in [27, 18, 9].into_iter().enumerate() {
                let d = (f * w + 63) >> 7;
                delta[3 - i] = high.select(delta[3 - i], d);
                delta[4 + i] = high.select(delta[4 + i], -d);
            }
        } else if !SIMPLE {
            delta[2] = high.select(zero, (a + 1) >> 1);
            delta[5] = -delta[2];
        }
        let first = if SIMPLE {
            3
        } else if WIDE {
            1
        } else {
            2
        };
        for i in first..8 - first {
            let result = (taps[i] + active.select(delta[i], zero)).clamp(0, 255);
            for (j, v) in result.to_array().into_iter().enumerate() {
                data[pos(i, j)] = v as u8;
            }
        }
    }
}

pub(in crate::vp8) fn edge<const COLUMNS: bool, const WIDE: bool, const N: usize>(
    s: &mut [u8],
    stride: usize,
    limits: Limits,
) {
    filter::<COLUMNS, WIDE, false, N>(s, stride, limits);
}

pub(in crate::vp8) fn edge_pair<const COLUMNS: bool, const WIDE: bool>(
    cb: &mut [u8],
    cr: &mut [u8],
    stride: usize,
    limits: Limits,
) {
    edge::<COLUMNS, WIDE, 8>(cb, stride, limits);
    edge::<COLUMNS, WIDE, 8>(cr, stride, limits);
}

pub(in crate::vp8) fn simple<const COLUMNS: bool>(s: &mut [u8], stride: usize, limits: Limits) {
    filter::<COLUMNS, false, true, 16>(s, stride, limits);
}
