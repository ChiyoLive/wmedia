//! Intra prediction (RFC 6386, section 12).
use super::modes::{BlockMode, Mode};

/// Predict `N`×`N` samples at the start of `dst`. The neighbors of the
/// picture's border are already replaced, but DC does not use them.
pub(crate) fn predict<const N: usize>(
    dst: &mut [u8],
    stride: usize,
    mode: Mode,
    above: &[u8; N],
    left: &[u8; N],
    corner: u8,
    [has_above, has_left]: [bool; 2],
) {
    let rows = dst.chunks_mut(stride).take(N);
    match mode {
        Mode::Vertical => rows.for_each(|row| row[..N].copy_from_slice(above)),
        Mode::Horizontal => rows.zip(left).for_each(|(row, &left)| row[..N].fill(left)),
        Mode::TrueMotion => {
            for (row, &left) in rows.zip(left) {
                let change = i16::from(left) - i16::from(corner);
                for (v, &above) in row[..N].iter_mut().zip(above) {
                    *v = (i16::from(above) + change).clamp(0, 255) as u8;
                }
            }
        }
        _ => {
            let sum = |v: &[u8; N], has: bool| match has {
                true => v.iter().map(|&v| u32::from(v)).sum(),
                false => 0,
            };
            let count = N as u32 * (u32::from(has_above) + u32::from(has_left));
            let value = match count {
                0 => 128,
                _ => (sum(above, has_above) + sum(left, has_left) + count / 2) / count,
            };
            rows.for_each(|row| row[..N].fill(value as u8));
        }
    }
}

/// Predict a 4×4 block. The edge runs from the lower left sample over the
/// corner, number 4, to the eighth one above.
pub(crate) fn block(mode: BlockMode, edge: &[u8; 13]) -> [[u8; 4]; 4] {
    let v = |i: usize| u16::from(edge[i]);
    // Rounded averages around position `i` and with the next one.
    let three = |i: usize| ((v(i - 1) + 2 * v(i) + v(i + 1) + 2) >> 2) as u8;
    let two = |i: usize| ((v(i) + v(i + 1) + 1) >> 1) as u8;
    let above = [edge[5], edge[6], edge[7], edge[8]];
    let left = [edge[3], edge[2], edge[1], edge[0]];
    match mode {
        BlockMode::Dc => {
            let sum: u16 = above.iter().chain(&left).map(|&v| u16::from(v)).sum();
            [[((sum + 4) >> 3) as u8; 4]; 4]
        }
        BlockMode::TrueMotion => left.map(|left| {
            let change = i16::from(left) - i16::from(edge[4]);
            above.map(|v| (i16::from(v) + change).clamp(0, 255) as u8)
        }),
        BlockMode::Vertical => [[5, 6, 7, 8].map(three); 4],
        BlockMode::Horizontal => {
            let last = ((v(1) + 3 * v(0) + 2) >> 2) as u8;
            [three(3), three(2), three(1), last].map(|v| [v; 4])
        }
        BlockMode::DownLeft => {
            let last = ((v(11) + 3 * v(12) + 2) >> 2) as u8;
            let d = [6, 7, 8, 9, 10, 11].map(three);
            let d = [d[0], d[1], d[2], d[3], d[4], d[5], last];
            [0, 1, 2, 3].map(|y| [d[y], d[y + 1], d[y + 2], d[y + 3]])
        }
        BlockMode::DownRight => {
            let d = [1, 2, 3, 4, 5, 6, 7].map(three);
            [3, 2, 1, 0].map(|y| [d[y], d[y + 1], d[y + 2], d[y + 3]])
        }
        BlockMode::VerticalRight => {
            let (a, b) = ([4, 5, 6, 7].map(two), [4, 5, 6, 7].map(three));
            let (c, d) = (three(3), three(2));
            [a, b, [c, a[0], a[1], a[2]], [d, b[0], b[1], b[2]]]
        }
        BlockMode::VerticalLeft => {
            let (a, b) = ([5, 6, 7, 8].map(two), [6, 7, 8, 9].map(three));
            [
                a,
                b,
                [a[1], a[2], a[3], three(10)],
                [b[1], b[2], b[3], three(11)],
            ]
        }
        BlockMode::HorizontalDown => {
            let (a, b) = ([3, 2, 1, 0].map(two), [4, 3, 2, 1].map(three));
            [
                [a[0], b[0], three(5), three(6)],
                [a[1], b[1], a[0], b[0]],
                [a[2], b[2], a[1], b[1]],
                [a[3], b[3], a[2], b[2]],
            ]
        }
        BlockMode::HorizontalUp => {
            let last = edge[0];
            let (a, b) = ([2, 1, 0].map(two), [2, 1].map(three));
            let c = ((v(1) + 3 * v(0) + 2) >> 2) as u8;
            [
                [a[0], b[0], a[1], b[1]],
                [a[1], b[1], a[2], c],
                [a[2], c, last, last],
                [last; 4],
            ]
        }
    }
}
