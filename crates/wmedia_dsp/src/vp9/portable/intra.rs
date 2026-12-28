//! Intra prediction. Directional modes select taps along an extended edge.
use super::*;

#[inline(always)]
fn total<S: Sample>(v: &[S]) -> i32 {
    let s = baseline();
    v.as_chunks::<4>()
        .0
        .iter()
        .fold(V::splat(s, 0), |sum, a| sum + read(s, a))
        .reduce_sum()
}

#[inline(always)]
fn smooth<S: Sample>(dst: &mut [S], taps: impl Fn(usize) -> [S; 3]) {
    let s = baseline();
    let (groups, rest) = dst.as_chunks_mut::<4>();
    for (x, group) in groups.iter_mut().enumerate() {
        let row: [[S; 3]; 4] = std::array::from_fn(|j| taps(4 * x + j));
        let [a, b, c] = [0, 1, 2].map(|i| V::from_fn(s, |j| row[j][i].to_i32()));
        store(group, (a + b * 2 + c + 2) >> 2);
    }
    for (i, dst) in rest.iter_mut().enumerate() {
        let [a, b, c] = taps(4 * groups.len() + i).map(S::to_i32);
        *dst = S::from_i32((a + 2 * b + c + 2) >> 2);
    }
}

#[inline(always)]
fn fill<S: Sample, const N: usize>(dst: &mut [S], stride: usize, value: i32) {
    for row in dst.chunks_mut(stride).take(N) {
        row[..N].fill(S::from_i32(value));
    }
}

// Directions with a half-sample step along a row advance by two
// samples on the filtered line between rows. The other two directions
// have separate lines for the even and odd rows.
#[inline(always)]
fn slanted<S: Sample, const N: usize>(
    dst: &mut [S],
    stride: usize,
    reverse: bool,
    taps: impl Fn(usize) -> [S; 3],
) {
    let mut line = [S::default(); 96];
    smooth(&mut line[..3 * N - 2], taps);
    for (y, row) in dst.chunks_mut(stride).take(N).enumerate() {
        let i = 2 * if reverse { N - 1 - y } else { y };
        row[..N].copy_from_slice(&line[i..i + N]);
    }
}

#[inline(always)]
fn steep<S: Sample, const N: usize>(
    dst: &mut [S],
    stride: usize,
    reverse: bool,
    taps: impl Fn(usize, usize) -> [S; 3],
) {
    let mut lines = [[S::default(); 48]; 2];
    for (parity, line) in lines.iter_mut().enumerate() {
        smooth(&mut line[..3 * N / 2 - 1], |i| taps(i, parity));
    }
    for (y, row) in dst.chunks_mut(stride).take(N).enumerate() {
        let i = if reverse { N / 2 - 1 - y / 2 } else { y / 2 };
        row[..N].copy_from_slice(&lines[y % 2][i..i + N]);
    }
}

/// Intra prediction. `above` begins with the sample above and to the left and
/// has twice as many others as the block has columns.
#[inline(always)]
pub(crate) fn intra<S: Sample, const N: usize, const MODE: usize>(
    dst: &mut [S],
    stride: usize,
    above: &[S],
    left: &[S],
) {
    let above = &above[..2 * N + 1];
    let left = &left[..N];
    // Repeating a at both ends gives (a+b+1)>>1 in the same filter.
    let two = |a: S, b: S| [a, b, a];
    let three = |a: S, b: S, c: S| [a, b, c];
    let n = N as i32;
    // From the lower left along the edge to the upper right.
    let edge = |i: usize| match i < N {
        true => left[N - 1 - i],
        false => above[i - N],
    };
    match MODE {
        0 => {
            let v = (total(&above[1..=N]) + total(left) + n) / (2 * n);
            fill::<S, N>(dst, stride, v);
        }
        1 => {
            for dst in dst.chunks_mut(stride).take(N) {
                dst[..N].copy_from_slice(&above[1..=N]);
            }
        }
        2 => {
            for (dst, &v) in dst.chunks_mut(stride).zip(left) {
                dst[..N].fill(v);
            }
        }
        3 => {
            let above = &above[1..];
            let mut line = [S::default(); 64];
            smooth(&mut line[..2 * N - 2], |i| {
                [above[i], above[i + 1], above[i + 2]]
            });
            line[2 * N - 2] = above[2 * N - 1];
            for (y, dst) in dst.chunks_mut(stride).take(N).enumerate() {
                dst[..N].copy_from_slice(&line[y..y + N]);
            }
        }
        4 => {
            let mut line = [S::default(); 64];
            smooth(&mut line[..2 * N - 1], |i| {
                [edge(i), edge(i + 1), edge(i + 2)]
            });
            for (y, dst) in dst.chunks_mut(stride).take(N).enumerate() {
                dst[..N].copy_from_slice(&line[N - 1 - y..2 * N - 1 - y]);
            }
        }
        5 => steep::<S, N>(dst, stride, true, |i, parity| {
            // 117 degrees. The prefix comes from the left side of the corner.
            if i < N / 2 - 1 {
                let k = 2 * i + 2 - parity;
                three(edge(k), edge(k + 1), edge(k + 2))
            } else {
                let k = N / 2 + 1 + i;
                if parity == 0 {
                    two(edge(k), edge(k + 1))
                } else {
                    three(edge(k - 1), edge(k), edge(k + 1))
                }
            }
        }),
        6 => slanted::<S, N>(dst, stride, true, |i| {
            // 153 degrees. The suffix comes from above the corner.
            if i >= 2 * N {
                let k = i - N;
                three(edge(k), edge(k + 1), edge(k + 2))
            } else {
                let k = i / 2;
                if i.is_multiple_of(2) {
                    two(edge(k), edge(k + 1))
                } else {
                    three(edge(k), edge(k + 1), edge(k + 2))
                }
            }
        }),
        7 => slanted::<S, N>(dst, stride, false, |i| {
            let sample = |k: usize| left[k.min(N - 1)];
            let k = i / 2;
            if i.is_multiple_of(2) {
                two(sample(k), sample(k + 1))
            } else {
                three(sample(k), sample(k + 1), sample(k + 2))
            }
        }),
        8 => steep::<S, N>(dst, stride, false, |i, parity| {
            let k = 1 + i;
            if parity == 0 {
                two(above[k], above[k + 1])
            } else {
                three(above[k], above[k + 1], above[k + 2])
            }
        }),
        9 => {
            let s = baseline();
            for (y, row) in dst.chunks_mut(stride).take(N).enumerate() {
                let base = left[y].to_i32() - above[0].to_i32();
                for x in (0..N).step_by(4) {
                    let v = read(s, &above[x + 1..]) + base;
                    store(&mut row[x..], v.clamp(0, S::MOST));
                }
            }
        }
        10 => {
            let v = (total(left) + n / 2) / n;
            fill::<S, N>(dst, stride, v);
        }
        11 => {
            let v = (total(&above[1..=N]) + n / 2) / n;
            fill::<S, N>(dst, stride, v);
        }
        _ => fill::<S, N>(dst, stride, (S::MOST + 1) / 2),
    }
}
