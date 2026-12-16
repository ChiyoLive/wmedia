//! Source-only tracking. Sites are raster offsets, including in the output.
//! The search has no access to sample names, labels, QP or encoder state.
use super::{PIXELS, SIZE};

pub const METHODS: [&str; 6] = ["sad", "rank1", "chain", "visible", "aligned", "bridge"];
pub const STRIDE: usize = 4;
const RADIUS: usize = 16;
const MAX_ERROR: i32 = 12;
const SIDE: usize = 5;
const N: usize = SIDE * SIDE;

struct Patch {
    raw: [i16; N],
    dc: i16,
    spread: i32,
    // Nine samples of a box-filtered image, with twice the sample spacing.
    coarse: [i16; 9],
}

fn at(i: usize, dx: isize, dy: isize) -> usize {
    let offset = |v: usize, d| v.saturating_add_signed(d).min(SIZE - 1);
    offset(i / SIZE, dy) * SIZE + offset(i % SIZE, dx)
}

fn patches(image: &[u8]) -> Vec<Patch> {
    assert_eq!(image.len(), PIXELS);
    let low: Vec<i16> = (0..PIXELS)
        .map(|i| {
            (0..9)
                .map(|j| i16::from(image[at(i, j % 3 - 1, j / 3 - 1)]))
                .sum::<i16>()
                / 9
        })
        .collect();
    (0..PIXELS)
        .map(|i| {
            let raw = std::array::from_fn(|j| {
                i16::from(image[at(i, (j % SIDE) as isize - 2, (j / SIDE) as isize - 2)])
            });
            let sum = raw.iter().sum::<i16>();
            let dc = (sum + N as i16 / 2) / N as i16;
            let spread = N as i32 * raw.iter().map(|&x| i32::from(x).pow(2)).sum::<i32>()
                - i32::from(sum).pow(2);
            let coarse = std::array::from_fn(|j| {
                low[at(i, 2 * (j % 3) as isize - 2, 2 * (j / 3) as isize - 2)]
            });
            Patch {
                raw,
                dc,
                spread,
                coarse,
            }
        })
        .collect()
}

impl Patch {
    fn aligned_cost(&self, other: &Self) -> i32 {
        let shift = self.dc - other.dc;
        let distance = |(&x, &y): (&i16, &i16)| i32::from((x - y - shift).abs());
        self.raw.iter().zip(&other.raw).map(distance).sum::<i32>()
            + self
                .coarse
                .iter()
                .zip(&other.coarse)
                .map(distance)
                .sum::<i32>()
    }

    // Fit the target's AC vector to the one-dimensional span of the anchor AC.
    // Score by the unexplained fraction of energy. Reject contrast inversions.
    fn rank_loss(&self, other: &Self) -> i32 {
        let dot: i32 = self
            .raw
            .iter()
            .zip(&other.raw)
            .map(|(&x, &y)| i32::from(x) * i32::from(y))
            .sum();
        let covariance = N as i32 * dot
            - i32::from(self.raw.iter().sum::<i16>()) * i32::from(other.raw.iter().sum::<i16>());
        if covariance <= 0 {
            return 10000;
        }
        let norm = i64::from(self.spread) * i64::from(other.spread);
        10000 - (10000 * i64::from(covariance).pow(2) / norm) as i32
    }
}

fn candidates(center: usize, radius: usize) -> impl Iterator<Item = (usize, usize)> {
    let (x, y) = (center % SIZE, center / SIZE);
    let bounds = move |v: usize| v.saturating_sub(radius)..=(v + radius).min(SIZE - 1);
    bounds(y).flat_map(move |row| {
        bounds(x).map(move |col| (row * SIZE + col, row.abs_diff(y) + col.abs_diff(x)))
    })
}

fn nearest(source: &Patch, target: &[Patch], center: usize, radius: usize) -> Option<usize> {
    let (cost, _, site) = candidates(center, radius)
        .map(|(i, d)| (source.aligned_cost(&target[i]), d, i))
        .min()
        .unwrap();
    (cost <= MAX_ERROR * (N as i32 + 9)).then_some(site)
}

pub type Track = Vec<Option<usize>>;

fn track(frames: &[Vec<Patch>], anchor: usize) -> [Track; METHODS.len()] {
    let source = &frames[0][anchor];
    let mut result = std::array::from_fn(|_| vec![Some(anchor)]);
    let [sad, rank, chain, visible, aligned, bridge] = &mut result;
    let mut last = source;
    for (t, frame) in frames.iter().enumerate().skip(1) {
        let mut raw_best = (i32::MAX, 0, 0);
        let mut rank_best = raw_best;
        let mut joint_best = raw_best;
        let mut pair_best = raw_best;
        for (i, d) in candidates(anchor, RADIUS) {
            let p = &frame[i];
            let raw = source
                .raw
                .iter()
                .zip(&p.raw)
                .map(|(a, b)| i32::from((a - b).abs()))
                .sum();
            raw_best = raw_best.min((raw, d, i));
            rank_best = rank_best.min((source.rank_loss(p), d, i));
            // A persistent anchor limits drift. The latest accepted observation
            // contributes even when intermediate frames are missing.
            let cost = source.aligned_cost(p);
            pair_best = pair_best.min((cost, d, i));
            joint_best = joint_best.min((cost + last.aligned_cost(p), d, i));
        }
        sad.push((raw_best.0 <= N as i32 * MAX_ERROR).then_some(raw_best.2));
        rank.push((rank_best.0 <= 1000).then_some(rank_best.2));
        let next = chain[t - 1].and_then(|i| nearest(&frames[t - 1][i], frame, i, 4));
        chain.push(next);
        let index = joint_best.2;
        let accepted = joint_best.0 <= 2 * MAX_ERROR * (N as i32 + 9)
            && nearest(&frame[index], &frames[0], index, RADIUS) == Some(anchor);
        if accepted {
            last = &frame[index];
        }
        let reentry = accepted.then_some(index);
        visible.push(reentry);
        aligned.push((pair_best.0 <= MAX_ERROR * (N as i32 + 9)).then_some(pair_best.2));
        // Exploratory ablation. Try short motion first, then fall back to the
        // independently tracked anchor when the previous observation is lost.
        let local = bridge[t - 1].and_then(|i| nearest(&frames[t - 1][i], frame, i, 4));
        bridge.push(local.or(reentry));
    }
    result
}

pub fn discover(luma: &[Vec<u8>]) -> Vec<[Track; METHODS.len()]> {
    let frames: Vec<_> = luma.iter().map(|y| patches(y)).collect();
    (STRIDE / 2..SIZE)
        .step_by(STRIDE)
        .flat_map(|y| {
            (STRIDE / 2..SIZE)
                .step_by(STRIDE)
                .map(move |x| y * SIZE + x)
        })
        .map(|i| track(&frames, i))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lightness_and_degenerate_patches() {
        let ramp: Vec<_> = (0..PIXELS).map(|i| (i % 177) as u8).collect();
        let brighter = patches(&ramp.iter().map(|x| x + 50).collect::<Vec<_>>());
        let original = patches(&ramp);
        let flat = patches(&[255; PIXELS]);
        let k = 8 * SIZE + 7;
        assert_eq!(original[k].rank_loss(&brighter[k]), 0);
        assert_eq!(original[k].aligned_cost(&brighter[k]), 0);
        assert_eq!(original[k].rank_loss(&flat[k]), 10000);
        assert_eq!(flat[k].rank_loss(&flat[k]), 10000);
    }

    #[test]
    fn a_missing_observation_does_not_end_the_anchor_track() {
        let texture: Vec<_> = (0..PIXELS)
            .map(|i| ((i * i + i * 53) % 251) as u8)
            .collect();
        let frames = [patches(&texture), patches(&[0; PIXELS]), patches(&texture)];
        let k = 22 * SIZE + 46;
        let [_, _, chain, visible, _, bridge] = track(&frames, k);
        assert_eq!(chain, [Some(k), None, None]);
        assert_eq!(visible, [Some(k), None, Some(k)]);
        assert_eq!(bridge, visible);
    }
}
