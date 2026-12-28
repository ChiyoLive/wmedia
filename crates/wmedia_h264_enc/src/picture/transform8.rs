//! Luma 8×8 transform with flat scaling, H.264 §8.5.
use super::{LumaTrial, trellis::Price};
use wmedia_dsp::h264::DspFns;

const SCAN: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

// Unique scaling factors at positions (0,0), (0,1), (0,2), (1,1),
// (1,2), (2,2). The frequency classes repeat every four samples.
const SCALE: [[i32; 6]; 6] = [
    [20, 19, 25, 18, 24, 32],
    [22, 21, 28, 19, 26, 35],
    [26, 24, 33, 23, 31, 42],
    [28, 26, 35, 25, 33, 45],
    [32, 30, 40, 28, 38, 51],
    [36, 34, 46, 32, 43, 58],
];

struct Factors {
    mul: [i32; 64],
    scale: [i32; 64],
}

// Squared row norms of the unrounded inverse basis, multiplied by 32.
const NORM: [i64; 4] = [256, 289, 160, 289];

const fn factors() -> [Factors; 6] {
    let mut table = [const {
        Factors {
            mul: [0; 64],
            scale: [0; 64],
        }
    }; 6];
    let mut row = 0;
    while row < 6 {
        let mut i = 0;
        while i < 64 {
            let (x, y) = (i % 4, i / 8 % 4);
            let class = [[0, 1, 2, 1], [1, 3, 4, 3], [2, 4, 5, 4], [1, 3, 4, 3]][y][x];
            let scale = SCALE[row][class];
            let divisor = NORM[x] * NORM[y] * scale as i64;
            table[row].mul[i] = (((1i64 << 34) + divisor / 2) / divisor) as i32;
            table[row].scale[i] = scale;
            i += 1;
        }
        row += 1;
    }
    table
}
static FACTORS: [Factors; 6] = factors();

/// Prefer a larger basis when adjacent residuals are correlated. Four
/// evenly spaced rows sample all quadrants without a second transform.
pub(super) fn correlated(trial: &LumaTrial) -> bool {
    let mut sum = 0;
    let mut diff = 0;
    for y in [1, 5, 9, 13] {
        let residual: [i16; 16] =
            std::array::from_fn(|x| i16::from(trial.src[y][x]) - i16::from(trial.pred[y][x]));
        for &[a, b] in residual.as_chunks::<2>().0 {
            sum += i32::from((a + b).abs());
            diff += i32::from((a - b).abs());
        }
    }
    sum > 2 * diff
}

pub(super) fn encode(
    dsp: &DspFns,
    trial: &mut LumaTrial,
    qp: u8,
    levels: &mut [[i32; 64]; 4],
    reduce_bias: bool,
    pricing: Option<(Price<'_>, bool)>,
) -> u8 {
    let mut pattern = 0;
    for (q, scanned) in levels.iter_mut().enumerate() {
        if encode_block(dsp, trial, qp, scanned, q, reduce_bias, pricing) {
            pattern |= 1 << q;
        }
    }
    pattern
}

// The price model chooses the scan path and the final nonzero.
// Distortion is relative to all-zero, in Q8. The inverse basis norms
// include both transform shifts. The full mode trial still encodes CABAC
// and scores the clipped reconstruction after this shortlist.
fn trellis(coeff: &[i32; 64], qp: u8, price: Price<'_>) -> [i32; 64] {
    let f = &FACTORS[usize::from(qp % 6)];
    let exp = qp / 6;
    let levels =
        std::array::from_fn(|i| (coeff[i].abs() * f.mul[i] + (1 << (15 + exp))) >> (16 + exp));
    price.search(coeff, levels, &SCAN, |i, v| {
        let step = i64::from(f.scale[i]) << exp;
        (NORM[i % 4] * NORM[i / 8 % 4] * step * step, v * step)
    })
}

fn encode_block(
    dsp: &DspFns,
    trial: &mut LumaTrial,
    qp: u8,
    scanned: &mut [i32; 64],
    q: usize,
    reduce_bias: bool,
    pricing: Option<(Price<'_>, bool)>,
) -> bool {
    let f = &FACTORS[usize::from(qp % 6)];
    let exp = qp / 6;
    let shift = 16 + exp;
    let bias = (1 << shift) / if reduce_bias { 4 } else { 3 };
    let coeff = dsp
        .forward_quadrant_8x8(&trial.src, &trial.pred, q)
        .expect("luma quadrant");
    // Keep frequency scaling contiguous. Only gather scan-order
    // levels and run the inverse pass for nonempty quadrants.
    let mut raster: [i32; 64] = if let Some((price, local)) = pricing {
        let price = if local {
            price.quadrant(dsp, &trial.src, q)
        } else {
            price
        };
        trellis(&coeff, qp, price)
    } else {
        std::array::from_fn(|i| {
            let v = coeff[i];
            v.signum() * ((v.abs() * f.mul[i] + bias) >> shift)
        })
    };
    // With no AC, both inverse passes broadcast DC without a right shift.
    // Fold the DC test into the existing zero scan and round only once.
    let dc = std::mem::take(&mut raster[0]);
    // OR all lanes: an array comparison calls memcmp.
    if raster.iter().fold(0, |acc, &v| acc | v) == 0 {
        if dc == 0 {
            return false;
        }
        *scanned = [0; 64];
        scanned[0] = dc;
        let scaled = (((dc * f.scale[0]) << exp) + 2) >> 2;
        let (x, y) = (q % 2 * 8, q / 2 * 8);
        let delta = (scaled + 32) >> 6;
        for row in &mut trial.pred[y..y + 8] {
            for pixel in &mut row[x..x + 8] {
                *pixel = (i32::from(*pixel) + delta).clamp(0, 255) as u8;
            }
        }
        return true;
    }
    raster[0] = dc;
    *scanned = SCAN.map(|i| raster[i]);
    let scaled = std::array::from_fn(|i| (((raster[i] * f.scale[i]) << exp) + 2) >> 2);

    dsp.add_inverse_8x8(&mut trial.pred, q, &scaled)
        .expect("luma quadrant");
    true
}

impl LumaTrial {
    // Strong one-pixel edges (particularly glyphs) favour predicting each
    // 4×4 from its nearest neighbours. Keep the 8×8 basis on smooth ramps.
    pub(super) fn smooth(&self) -> bool {
        self.edge_strength() < 40
    }
    pub(super) fn edge_strength(&self) -> u8 {
        let mut worst = [0; 16];
        for y in 0..16 {
            let row = &self.src[y];
            let prev = &self.src[y.saturating_sub(1)];
            for x in 0usize..16 {
                worst[x] = worst[x]
                    .max(row[x].abs_diff(prev[x]))
                    .max(row[x].abs_diff(row[x.saturating_sub(1)]));
            }
        }
        worst.into_iter().max().unwrap()
    }
}

impl super::Component {
    // Progressive Intra8×8, DC and orthogonal modes. Apply the 1:2:1
    // input filter before prediction. The lower-right block cannot read
    // the next macroblock's unreconstructed top-right samples.
    pub(super) fn intra8(
        &mut self,
        trial: &mut LumaTrial,
        origin: [usize; 2],
        qp: u8,
        (price, trellis): (u32, Option<Price<'_>>),
        levels: &mut [[i32; 64]; 4],
        modes: &mut [Option<u8>],
    ) -> u8 {
        let mut pattern = 0;
        for (q, block) in levels.iter_mut().enumerate() {
            let (dx, dy) = (q % 2 * 8, q / 2 * 8);
            let (x, y) = (origin[0] + dx, origin[1] + dy);
            let pitch = self.stride / 4;
            let idx = y / 4 * pitch + x / 4;
            let predicted = if x == 0 || y == 0 {
                2
            } else {
                self.modes[idx - 1].min(self.modes[idx - pitch])
            };
            let edges = self.edges::<8>(x, y);
            let top: [u8; 8] = edges.top[..8].try_into().unwrap();
            let left: [u8; 8] = edges.left[..8].try_into().unwrap();
            let dc = match (x > 0, y > 0) {
                (false, false) => 128,
                (true, true) => {
                    ((top.iter().chain(&left).map(|&p| u16::from(p)).sum::<u16>() + 8) >> 4) as u8
                }
                _ => {
                    let edge = if x == 0 { top } else { left };
                    ((edge.map(u16::from).iter().sum::<u16>() + 4) >> 3) as u8
                }
            };
            let source =
                || std::array::from_fn(|j| trial.src[dy + j][dx..dx + 8].try_into().unwrap());
            let mut costs = if self.intra_satd {
                self.dsp.intra8_satd(&source(), top, left, dc)
            } else {
                let mut costs = [0u32; 3];
                for (j, &l) in left.iter().enumerate() {
                    for (k, &t) in top.iter().enumerate() {
                        let v = trial.src[dy + j][dx + k];
                        costs[0] += u32::from(v.abs_diff(t));
                        costs[1] += u32::from(v.abs_diff(l));
                        costs[2] += u32::from(v.abs_diff(dc));
                    }
                }
                costs
            };
            for (m, cost) in costs.iter_mut().enumerate() {
                if m != usize::from(predicted) {
                    *cost += price * 3;
                }
            }
            let mut mode = 2usize;
            if y > 0 && costs[0] < costs[mode] {
                mode = 0;
            }
            if x > 0 && costs[1] < costs[mode] {
                mode = 1;
            }
            if self.angular
                && costs[mode] > price * 12
                && let Some((m, block)) =
                    self.angular8([x, y], source(), &edges, predicted, price * 3, costs[mode])
            {
                mode = usize::from(m);
                for (j, row) in block.iter().enumerate() {
                    trial.pred[dy + j][dx..dx + 8].copy_from_slice(row);
                }
            } else {
                for (j, &l) in left.iter().enumerate() {
                    let line = &mut trial.pred[dy + j][dx..dx + 8];
                    match mode {
                        0 => line.copy_from_slice(&top),
                        1 => line.fill(l),
                        _ => line.fill(dc),
                    }
                }
            }
            let m = mode as u8;
            modes[q] = (m != predicted).then(|| m - u8::from(m > predicted));
            for start in [idx, idx + pitch] {
                self.modes[start..start + 2].fill(m);
            }
            if encode_block(
                self.dsp,
                trial,
                qp,
                block,
                q,
                false,
                trellis.map(|p| (p, true)),
            ) {
                pattern |= 1 << q;
            }
            for j in 0..8 {
                let start = (y + j) * self.stride + x;
                self.pixels[start..start + 8].copy_from_slice(&trial.pred[dy + j][dx..dx + 8]);
            }
        }
        pattern
    }
}

#[test]
fn flat_residual_has_only_dc_and_reconstructs_at_qp_zero() {
    for value in [0, 1, 127, 128, 129, 255] {
        let mut trial = LumaTrial {
            src: [[value; 16]; 16],
            pred: [[128; 16]; 16],
            ..Default::default()
        };
        let mut levels = [[0; 64]; 4];
        assert_eq!(
            encode(DspFns::detect(), &mut trial, 0, &mut levels, false, None),
            if value == 128 { 0 } else { 15 }
        );
        assert_eq!(trial.pred, trial.src);
        for block in levels {
            assert_eq!(&block[1..], &[0; 63]);
        }
    }
}

#[test]
fn dc_shortcut_matches_full_inverse_at_every_qp() {
    let dsp = DspFns::portable();
    for qp in 0..=51 {
        let f = &FACTORS[usize::from(qp % 6)];
        let exp = qp / 6;
        for (src, pred) in [(0, 255), (255, 0), (127, 128), (128, 128), (129, 128)] {
            let mut trial = LumaTrial {
                src: [[src; 16]; 16],
                pred: [[pred; 16]; 16],
                ..Default::default()
            };
            let mut scan = [42; 64];
            let v = dsp.forward_8x8([i32::from(src) - i32::from(pred); 64])[0];
            let shift = 16 + exp;
            let dc = v.signum() * ((v.abs() * f.mul[0] + (1 << shift) / 3) >> shift);
            assert_eq!(
                encode_block(dsp, &mut trial, qp, &mut scan, 3, false, None),
                dc != 0
            );
            if dc != 0 {
                assert_eq!(scan[0], dc);
                assert_eq!(scan[1..], [0; 63]);
            }
            let mut scaled = [0; 64];
            scaled[0] = (((dc * f.scale[0]) << exp) + 2) >> 2;
            let mut expected = [[pred; 16]; 16];
            for (i, residual) in dsp.inverse_8x8(scaled).into_iter().enumerate() {
                expected[8 + i / 8][8 + i % 8] =
                    (i32::from(pred) + ((residual + 32) >> 6)).clamp(0, 255) as u8;
            }
            assert_eq!(trial.pred, expected);
        }
    }
}

#[test]
fn residual_correlation_distinguishes_smooth_motion_from_fine_edges() {
    let mut trial = LumaTrial {
        pred: [[128; 16]; 16],
        ..Default::default()
    };
    for (y, row) in trial.src.iter_mut().enumerate() {
        *row = std::array::from_fn(|x| (x * 5 + y * 3 + 40) as u8);
    }
    assert!(correlated(&trial));
    let mut levels = [[0; 64]; 4];
    assert_eq!(
        encode(DspFns::detect(), &mut trial, 6, &mut levels, false, None),
        15
    );
    assert!(levels.iter().all(|b| b[1..].iter().any(|&v| v != 0)));
    for (src, pred) in trial.src.iter().flatten().zip(trial.pred.iter().flatten()) {
        assert!(src.abs_diff(*pred) <= 3);
    }
    trial.src = [std::array::from_fn(|x| if x % 2 == 0 { 0 } else { 255 }); 16];
    trial.pred = [[128; 16]; 16];
    assert!(!correlated(&trial));
}

#[test]
fn smooth_intra_keeps_sharp_edges_on_the_small_basis() {
    let mut trial = LumaTrial {
        src: std::array::from_fn(|y| std::array::from_fn(|x| (x * 3 + y * 2) as u8)),
        ..Default::default()
    };
    assert!(trial.smooth());
    trial.src[7][6] = 240;
    assert!(!trial.smooth());
    trial.src = [[0; 16]; 16];
    trial.src[8..].fill([255; 16]);
    assert!(!trial.smooth());
}

#[test]
fn priced_scan_matches_exhaustive_short_prefixes() {
    use super::cabac::State;
    // Enumerate signed levels 0 and ±1 for four scan positions. Price a
    // finished candidate as a whole, including gaps preceding its last flag.
    for qp in [12, 24, 36, 48] {
        let state = State::new(qp, true);
        let step = 1i64 << (qp / 6);
        for weight in [1, 8, 16, 19, 64, 255] {
            let game = weight == 19;
            let positions = if game { [0, 7, 8, 21] } else { [0, 1, 2, 3] };
            let mut coeff = [0; 64];
            for (i, value) in positions.into_iter().zip([5, -4, 6, 3]) {
                coeff[SCAN[i]] = value * step as i32;
            }
            let price =
                |bits| (super::rdo::price_q8(qp) as i64 * i64::from(weight) * bits + 2048) >> 12;
            let score = |levels: [i32; 64]| -> i64 {
                let Some(end) = SCAN.iter().rposition(|&i| levels[i] != 0) else {
                    return 0;
                };
                let mut total = 0;
                for (pos, &i) in SCAN[..=end].iter().enumerate() {
                    let [zero, more, last] = state.flags::<64>(pos);
                    if levels[i] == 0 {
                        total += price(zero);
                    } else {
                        let scale = i64::from(FACTORS[0].scale[i]) * step * i64::from(levels[i]);
                        let delta = ((scale * scale * NORM[i % 4] * NORM[i / 8 % 4] + (1 << 17))
                            >> 18)
                            - 2 * i64::from(coeff[i]) * scale;
                        let multiplier = match (game, pos) {
                            (true, 0..=7) if qp < 31 => 19,
                            (true, 0..=7) => 17,
                            (true, 21..) => 12,
                            _ => 16,
                        };
                        total += (delta * multiplier + 8) >> 4;
                        total += price(if pos == end { last } else { more })
                            + price(
                                state
                                    .magnitude_prices::<64>()
                                    .cost(levels[i].unsigned_abs()),
                            );
                    }
                }
                total
            };
            let best = (0..16)
                .map(|mask| {
                    let mut levels = [0; 64];
                    for (j, pos) in positions.into_iter().enumerate() {
                        let i = SCAN[pos];
                        if mask & (1 << j) != 0 {
                            levels[i] = coeff[i].signum();
                        }
                    }
                    score(levels)
                })
                .min()
                .unwrap();
            let mut cost = Price::new(&state, qp, weight);
            if game {
                let edge = std::array::from_fn(|_| std::array::from_fn(|x| (x % 2 * 64) as u8));
                cost = cost
                    .for_recording(qp, true)
                    .quadrant(DspFns::detect(), &edge, 0);
            }
            assert_eq!(score(trellis(&coeff, qp, cost)), best);
        }
    }
}

#[test]
fn priced_scan_handles_implicit_final_flag_and_full_range() {
    for qp in 0..=51 {
        let state = super::cabac::State::new(qp, true);
        let price = |weight| Price::new(&state, qp, weight);
        assert_eq!(trellis(&[0; 64], qp, price(255)), [0; 64]);
        let mut tail = [0; 64];
        tail[63] = -16320;
        let levels = trellis(&tail, qp, price(1));
        assert!(levels[63] < 0);
        assert_eq!(levels[..63], [0; 63]);
        for value in [255, -255] {
            let mut coeff = [0; 64];
            coeff[0] = value * 64;
            let levels = trellis(&coeff, qp, price(16));
            assert_eq!(levels[0].signum(), value.signum());
            // An extreme price may discard even a full-scale DC term.
            let costly = trellis(&coeff, qp, price(255));
            assert!(costly[0].abs() <= levels[0].abs());
            assert_eq!(costly[1..], [0; 63]);
            assert_eq!(levels[1..], [0; 63]);
        }
    }
}
