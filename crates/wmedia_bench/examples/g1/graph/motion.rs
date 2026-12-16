//! All predictors share the same visible input. No motion crosses an image edge.
use super::{Frames, Motion, TILES, shift, tile};
use crate::layers::fit::{cancel, estimate, interior};

fn velocities() -> impl Iterator<Item = Motion> {
    (-2..=2).flat_map(|dy| (-2..=2).map(move |dx| (dx, dy)))
}

pub struct Local {
    pub motions: Vec<[Motion; 2]>,
    pub supported: [bool; TILES],
    pair: Vec<Motion>,
    older: Vec<Motion>,
}

impl Local {
    pub fn analyze(input: &Frames, query: usize) -> Self {
        let mut votes = vec![Vec::new(); TILES];
        let mut pair = [[(u64::MAX, 0, (0, 0)); TILES]; 2];
        for v in velocities() {
            let mut cov = [0i64; TILES];
            let mut power = [0i64; TILES];
            for (t, p) in input.windows(2).enumerate() {
                let [Some(a), Some(b)] = p else {
                    continue;
                };
                let mut terms = [[0i64; 6]; TILES];
                for (i, &x) in a.iter().enumerate() {
                    let Some(j) = shift(i, v, 1) else {
                        continue;
                    };
                    let (x, y) = (i64::from(x), i64::from(b[j]));
                    let [n, l, r, c, d, energy] = &mut terms[tile(i)];
                    *n += 1;
                    *l += x;
                    *r += y;
                    *c += x * y;
                    *energy += x * x + y * y;
                    *d += (x - y).abs();
                }
                for (k, [n, l, r, c, d, energy]) in terms.into_iter().enumerate() {
                    cov[k] += (n * c - l * r) * 4096 / (n * n);
                    power[k] += (n * energy - l * l - r * r) * 4096 / (n * n);
                    if t == query - 2 || t == query - 3 {
                        let entry = &mut pair[query - 2 - t][k];
                        *entry = (*entry).min(((d * 4096 / n) as u64, v.0.abs() + v.1.abs(), v));
                    }
                }
            }
            for (k, list) in votes.iter_mut().enumerate() {
                list.push((cov[k], -(v.0.abs() + v.1.abs()), v, power[k]));
            }
        }
        let mut supported = [false; TILES];
        let motions = votes
            .into_iter()
            .enumerate()
            .map(|(k, mut list)| {
                list.sort_unstable_by(|a, b| b.cmp(a));
                // Approximate each motion's share by covariance divided by
                // mean marginal variance. Reject a weak second peak or two
                // peaks that together fail to account for half the signal.
                let share = |idx: usize| 2. * list[idx].0 as f64 / list[idx].3.max(1) as f64;
                supported[k] = share(0).min(share(1)) >= 0.125 && share(0) + share(1) >= 0.5;
                [list[0].2, list[1].2]
            })
            .collect();
        let [pair, older] = pair.map(|p| p.into_iter().map(|x| x.2).collect());
        Self {
            motions,
            supported,
            pair,
            older,
        }
    }

    pub fn controls(&self, input: &Frames, t: usize) -> Vec<[f64; 6]> {
        let observed: Vec<_> = input
            .iter()
            .enumerate()
            .filter_map(|(j, f)| f.map(|y| (j as i32, y)))
            .collect();
        let fit = estimate(&observed, t as i32);
        let global = fit.chosen();
        let (prev, older) = (input[t - 1].unwrap(), input[t - 2].unwrap());
        let mut output = vec![[0.; 6]; prev.len()];
        for i in interior() {
            let k = tile(i);
            let v = self.motions[k];
            let p = shift(i, self.pair[k], -1).unwrap();
            let q = shift(p, self.older[tile(p)], -1).unwrap();
            let mut sum = 0.;
            let mut n = 0.;
            for &(j, y) in &observed {
                if let Some(pos) = shift(i, v[0], j - t as i32) {
                    sum += f64::from(y[pos]);
                    n += 1.;
                }
            }
            output[i] = [
                f64::from(prev[i]),
                f64::from(prev[p]),
                (f64::from(prev[p]) + f64::from(older[q])) / 2.,
                sum / n,
                cancel(prev, older, v, i),
                (global.mean + global.fields[0][i] + global.fields[1][i]).clamp(0., 255.),
            ];
        }
        output
    }
}
