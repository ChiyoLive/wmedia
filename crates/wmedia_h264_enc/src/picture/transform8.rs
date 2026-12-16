//! Luma 8×8 transform with flat scaling, H.264 §8.5.
use super::LumaTrial;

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

#[inline]
fn forward([a, b, c, d, e, f, g, h]: [i32; 8]) -> [i32; 8] {
    let (s, t, u, v) = (a + h, b + g, c + f, d + e);
    let (p, q, r, l) = (s + v, t + u, s - v, t - u);
    let (a, b, c, d) = (a - h, b - g, c - f, d - e);
    let m = b + c + a + (a >> 1);
    let n = a - d - c - (c >> 1);
    let o = a + d - b - (b >> 1);
    let k = b - c + d + (d >> 1);
    [
        p + q,
        m + (k >> 2),
        r + (l >> 1),
        n + (o >> 2),
        p - q,
        o - (n >> 2),
        (r >> 1) - l,
        (m >> 2) - k,
    ]
}

#[inline]
fn inverse([a, b, c, d, e, f, g, h]: [i32; 8]) -> [i32; 8] {
    let (s, t, u, v) = (a + e, a - e, (c >> 1) - g, c + (g >> 1));
    let (p, q, r, l) = (s + v, t + u, t - u, s - v);
    let m = -d + f - h - (h >> 1);
    let n = b + h - d - (d >> 1);
    let o = -b + h + f + (f >> 1);
    let k = d + f + b + (b >> 1);
    let (i, j, x, y) = (m + (k >> 2), n + (o >> 2), (n >> 2) - o, k - (m >> 2));
    [p + y, q + x, r + j, l + i, l - i, r - j, q - x, p - y]
}

#[inline]
fn transform(mut block: [i32; 64], pass: fn([i32; 8]) -> [i32; 8]) -> [i32; 64] {
    // Transpose on output so both passes read contiguous rows. Keep
    // horizontal first because the signed shifts round between passes.
    let mut columns = [0; 64];
    for y in 0..8 {
        let row = pass(std::array::from_fn(|x| block[8 * y + x]));
        for x in 0..8 {
            columns[8 * x + y] = row[x];
        }
    }
    for x in 0..8 {
        let col = pass(std::array::from_fn(|y| columns[8 * x + y]));
        for y in 0..8 {
            block[8 * y + x] = col[y];
        }
    }
    block
}

/// Prefer a larger basis when adjacent residuals are correlated. Four
/// evenly spaced rows sample all quadrants without a second transform.
pub(super) fn correlated(trial: &LumaTrial) -> bool {
    let mut sum = 0;
    let mut diff = 0;
    for y in [1, 5, 9, 13] {
        let residual = |x: usize| i32::from(trial.src[y][x]) - i32::from(trial.pred[y][x]);
        for x in (0..16).step_by(2) {
            let a = residual(x);
            let b = residual(x + 1);
            sum += (a + b).abs();
            diff += (a - b).abs();
        }
    }
    sum > 2 * diff
}

pub(super) fn encode(
    trial: &mut LumaTrial,
    qp: u8,
    levels: &mut [[i32; 64]; 4],
    reduce_bias: bool,
    pricing: Option<(&super::cabac::State, u8)>,
) -> u8 {
    let mut pattern = 0;
    for (q, scanned) in levels.iter_mut().enumerate() {
        if encode_block(trial, qp, scanned, q, reduce_bias, pricing) {
            pattern |= 1 << q;
        }
    }
    pattern
}

// Two scan states: the prefix can continue or end on a nonzero.
// Distortion is relative to all-zero, in Q8. The inverse basis norms
// include both transform shifts. The full mode trial still encodes CABAC
// and scores the clipped reconstruction after this shortlist.
fn trellis(coeff: &[i32; 64], qp: u8, state: &super::cabac::State, weight: u8) -> [i32; 64] {
    let f = &FACTORS[usize::from(qp % 6)];
    let exp = qp / 6;
    let lambda = super::rdo::price_q8(qp) as i64 * i64::from(weight);
    let rate = |bits: i64| (lambda * bits + 2048) >> 12;
    let mut raster = [0; 64];
    // Quantize in raster order first. The inexpensive all-zero check
    // avoids scanning smooth predictions, and sparse tails cost no bins.
    let levels: [i32; 64] =
        std::array::from_fn(|i| (coeff[i].abs() * f.mul[i] + (1 << (15 + exp))) >> (16 + exp));
    if levels == [0; 64] {
        return raster;
    }
    let tail = SCAN.iter().rposition(|&i| levels[i] != 0).unwrap();
    let mut prefix = 0;
    let mut best = 0;
    let mut end = None;
    for (pos, &i) in SCAN[..=tail].iter().enumerate() {
        let v = coeff[i].abs();
        let nearest = levels[i];
        let [zero, more, last] = state.flags8(pos);
        if nearest == 0 {
            prefix += rate(zero);
            continue;
        }
        let step = i64::from(f.scale[i]) << exp;
        let square = NORM[i % 4] * NORM[(i / 8) % 4] * step * step;
        let score = |n: i32| {
            let x = i64::from(n);
            ((x * x * square + (1 << 17)) >> 18) - 2 * x * i64::from(v) * step
                + rate(state.magnitude8(n as u32))
        };
        let mut level = nearest;
        let mut value = score(level);
        if level > 1 {
            let lower = score(level - 1);
            if lower < value {
                level -= 1;
                value = lower;
            }
        }
        let signed = level * coeff[i].signum();
        if prefix + value + rate(last) < best {
            best = prefix + value + rate(last);
            end = Some((pos, signed));
        }
        if value + rate(more) < rate(zero) {
            raster[i] = signed;
            prefix += value + rate(more);
        } else {
            prefix += rate(zero);
        }
    }
    let Some((pos, level)) = end else {
        return [0; 64];
    };
    raster[SCAN[pos]] = level;
    for &i in &SCAN[pos + 1..tail + 1] {
        raster[i] = 0;
    }
    raster
}

fn encode_block(
    trial: &mut LumaTrial,
    qp: u8,
    scanned: &mut [i32; 64],
    q: usize,
    reduce_bias: bool,
    pricing: Option<(&super::cabac::State, u8)>,
) -> bool {
    let f = &FACTORS[usize::from(qp % 6)];
    let exp = qp / 6;
    let shift = 16 + exp;
    let bias = (1 << shift) / if reduce_bias { 4 } else { 3 };
    let (x, y) = (q % 2 * 8, q / 2 * 8);
    let src = std::array::from_fn(|i| {
        let (x, y) = (x + i % 8, y + i / 8);
        i32::from(trial.src[y][x]) - i32::from(trial.pred[y][x])
    });
    let coeff = transform(src, forward);
    // Keep frequency scaling contiguous. Only gather scan-order
    // levels and run the inverse pass for nonempty quadrants.
    let raster: [i32; 64] = if let Some((state, weight)) = pricing {
        trellis(&coeff, qp, state, weight)
    } else {
        std::array::from_fn(|i| {
            let v = coeff[i];
            v.signum() * ((v.abs() * f.mul[i] + bias) >> shift)
        })
    };
    if raster == [0; 64] {
        return false;
    }
    *scanned = SCAN.map(|i| raster[i]);
    let scaled = std::array::from_fn(|i| (((raster[i] * f.scale[i]) << exp) + 2) >> 2);

    let recon = transform(scaled, inverse);
    for (i, v) in recon.into_iter().enumerate() {
        let pixel = &mut trial.pred[y + i / 8][x + i % 8];
        *pixel = (i32::from(*pixel) + ((v + 32) >> 6)).clamp(0, 255) as u8;
    }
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
        price: u32,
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
            let filtered = |top: bool| -> [u8; 8] {
                if (top && y == 0) || (!top && x == 0) {
                    return [128; 8];
                }
                let (base, step) = if top {
                    ((y - 1) * self.stride + x, 1)
                } else {
                    (y * self.stride + x - 1, self.stride)
                };
                let sample = |i| u16::from(self.pixels[base + i * step]);
                let corner = if x != 0 && y != 0 {
                    u16::from(self.pixels[(y - 1) * self.stride + x - 1])
                } else {
                    sample(0)
                };
                let end = if top && q != 3 && x + 8 < self.stride {
                    8
                } else {
                    7
                };
                std::array::from_fn(|i| {
                    let prev = if i == 0 { corner } else { sample(i - 1) };
                    ((prev + 2 * sample(i) + sample((i + 1).min(end)) + 2) >> 2) as u8
                })
            };
            let top = filtered(true);
            let left = filtered(false);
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
            let mut costs = [0u32; 3];
            for (j, &l) in left.iter().enumerate() {
                for (k, &t) in top.iter().enumerate() {
                    let v = trial.src[dy + j][dx + k];
                    costs[0] += u32::from(v.abs_diff(t));
                    costs[1] += u32::from(v.abs_diff(l));
                    costs[2] += u32::from(v.abs_diff(dc));
                }
            }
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
                && let Some((m, block)) = self.angular::<8>(
                    [x, y],
                    std::array::from_fn(|j| trial.src[dy + j][dx..dx + 8].try_into().unwrap()),
                    predicted,
                    price * 3,
                    costs[mode],
                )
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
            if encode_block(trial, qp, block, q, false, None) {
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
fn transposed_passes_preserve_axis_order_and_signed_rounding() {
    for pass in [forward, inverse] {
        for k in 0..64 {
            let mut src = std::array::from_fn(|i| (i * 97 % 511) as i32 - 255);
            src[k] = if k % 2 == 0 { -255 } else { 255 };
            let actual = transform(src, pass);
            for row in src.as_chunks_mut::<8>().0 {
                *row = pass(*row);
            }
            for x in 0..8 {
                let col = pass(std::array::from_fn(|i| src[i * 8 + x]));
                for y in 0..8 {
                    assert_eq!(actual[y * 8 + x], col[y]);
                }
            }
        }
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
            encode(&mut trial, 0, &mut levels, false, None),
            if value == 128 { 0 } else { 15 }
        );
        assert_eq!(trial.pred, trial.src);
        for block in levels {
            assert_eq!(&block[1..], &[0; 63]);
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
    assert_eq!(encode(&mut trial, 6, &mut levels, false, None), 15);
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
        for weight in [1, 8, 16, 64, 255] {
            let mut coeff = [0; 64];
            for (i, value) in [5, -4, 6, 3].into_iter().enumerate() {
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
                    let [zero, more, last] = state.flags8(pos);
                    if levels[i] == 0 {
                        total += price(zero);
                    } else {
                        let scale = i64::from(FACTORS[0].scale[i]) * step * i64::from(levels[i]);
                        total += ((scale * scale * NORM[i % 4] * NORM[i / 8 % 4] + (1 << 17))
                            >> 18)
                            - 2 * i64::from(coeff[i]) * scale;
                        total += price(if pos == end { last } else { more })
                            + price(state.magnitude8(levels[i].unsigned_abs()));
                    }
                }
                total
            };
            let best = (0..16)
                .map(|mask| {
                    let mut levels = [0; 64];
                    for (j, &i) in SCAN[..4].iter().enumerate() {
                        if mask & (1 << j) != 0 {
                            levels[i] = coeff[i].signum();
                        }
                    }
                    score(levels)
                })
                .min()
                .unwrap();
            assert_eq!(score(trellis(&coeff, qp, &state, weight)), best);
        }
    }
}

#[test]
fn priced_scan_handles_implicit_final_flag_and_full_range() {
    for qp in 0..=51 {
        let state = super::cabac::State::new(qp, true);
        assert_eq!(trellis(&[0; 64], qp, &state, 255), [0; 64]);
        let mut tail = [0; 64];
        tail[63] = -16320;
        let levels = trellis(&tail, qp, &state, 1);
        assert!(levels[63] < 0);
        assert_eq!(levels[..63], [0; 63]);
        for value in [255, -255] {
            let coeff = transform([value; 64], forward);
            let levels = trellis(&coeff, qp, &state, 16);
            assert_eq!(levels[0].signum(), value.signum());
            // An extreme price may discard even a full-scale DC term.
            let costly = trellis(&coeff, qp, &state, 255);
            assert!(costly[0].abs() <= levels[0].abs());
            assert_eq!(costly[1..], [0; 63]);
            assert_eq!(levels[1..], [0; 63]);
        }
    }
}
