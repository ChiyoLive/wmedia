use wmedia_dsp::h264::{self, Block, hadamard, hadamard4, inverse};

// Three normalization classes: even/even, mixed, odd/odd.
// Flat scaling matrix. Forward multipliers approximate the normalized
// transform in Q15. Inverse scaling follows ITU-T H.264 §8.5.
const FORWARD: [[i32; 3]; 6] = [
    [13107, 8066, 5243],
    [11916, 7490, 4660],
    [10082, 6554, 4194],
    [9362, 5825, 3647],
    [8192, 5243, 3355],
    [7282, 4559, 2893],
];
const INVERSE: [[i32; 3]; 6] = [
    [10, 13, 16],
    [11, 14, 18],
    [13, 16, 20],
    [14, 18, 23],
    [16, 20, 25],
    [18, 23, 29],
];

pub(super) struct Quant {
    mul: [i32; 16],
    scale: [i32; 16],
    shift: u32,
}

impl Quant {
    pub fn new(qp: u8) -> Self {
        let row = usize::from(qp % 6);
        let exp = u32::from(qp / 6);
        let class = |i: usize| (i & 1) + ((i >> 2) & 1);
        Self {
            mul: std::array::from_fn(|i| FORWARD[row][class(i)]),
            scale: std::array::from_fn(|i| INVERSE[row][class(i)] << exp),
            shift: 15 + exp,
        }
    }

    pub fn chroma_qp(qp: u8) -> u8 {
        const HIGH: [u8; 22] = [
            29, 30, 31, 32, 32, 33, 34, 34, 35, 35, 36, 36, 37, 37, 37, 38, 38, 38, 39, 39, 39, 39,
        ];
        if qp < 30 {
            qp
        } else {
            HIGH[usize::from(qp - 30)]
        }
    }

    pub fn batch(&self) -> wmedia_dsp::h264::Quant4 {
        let factors = [self.mul[0], self.mul[1], self.mul[5]].map(|v| v as i16);
        wmedia_dsp::h264::Quant4::new(factors, self.shift).expect("valid 8-bit quantizer")
    }

    pub fn quantize(&self, block: Block) -> Block {
        h264::quantize(&block, &self.mul, (1 << self.shift) / 3, self.shift)
    }

    // Unsigned nearest levels for the trellis, before its rate penalty.
    pub(super) fn nearest(&self, block: &Block) -> Block {
        h264::nearest_levels(block, &self.mul, self.shift)
    }

    pub(super) fn scale(&self, i: usize) -> i32 {
        self.scale[i]
    }

    pub fn reconstruct(&self, levels: &Block, dc: Option<i32>) -> Block {
        let mut scaled = h264::rescale(levels, &self.scale, 0, 0);
        if let Some(dc) = dc {
            scaled[0] = dc;
        }
        inverse(scaled)
    }

    pub fn unrounded(&self, levels: &Block) -> Block {
        h264::inverse_unrounded(h264::rescale(levels, &self.scale, 0, 0))
    }

    // QP >= 12 makes the dequantized coefficients multiples of four.
    // Both half-shifts in the separable inverse are then exact. A unit
    // step contributes the outer product of two columns of twice the
    // inverse basis, scaled by scale/4. Round only after adding the step.
    pub fn step(&self, base: &Block, pos: usize, change: i32) -> Block {
        debug_assert!(self.shift >= 17 && change.abs() == 1);
        const BASIS: [[i32; 4]; 4] = [[2, 2, 2, 1], [2, 1, -2, -2], [2, -1, -2, 2], [2, -2, 2, -1]];
        const PRODUCTS: [Block; 16] = {
            let mut table = [[0; 16]; 16];
            let mut k = 0;
            while k < 256 {
                let (p, i) = (k / 16, k % 16);
                table[p][i] = BASIS[i / 4][p / 4] * BASIS[i % 4][p % 4];
                k += 1;
            }
            table
        };
        let factor = change * (self.scale[pos] >> 2);
        h264::inverse_step(base, &PRODUCTS[pos], factor)
    }

    // Retain the full forward transform until the final rounding shift.
    pub fn luma_dc(&self, dc: Block) -> (Block, Block) {
        let shift = self.shift + 2;
        let levels = h264::quantize(&hadamard4(dc), &[self.mul[0]; 16], (1 << shift) / 3, shift);
        let scaled = h264::rescale(&hadamard4(levels), &[self.scale[0]; 16], 0, 2);
        (levels, scaled)
    }

    pub fn chroma_dc(&self, dc: [i32; 4]) -> ([i32; 4], [i32; 4]) {
        let shift = self.shift + 1;
        let levels = h264::quantize(&hadamard(dc), &[self.mul[0]; 4], (1 << shift) / 3, shift);
        let scaled = h264::inverse_chroma_dc(levels, self.scale[0], 1);
        (levels, scaled)
    }
}

pub(super) const SCAN: [usize; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];

pub(super) fn scan(block: &Block) -> Block {
    SCAN.map(|i| block[i])
}

#[test]
fn single_level_updates_match_full_inverse() {
    let mut seed = 37_u32;
    for qp in 12..=51 {
        let q = Quant::new(qp);
        for round in 0..64 {
            let residual = std::array::from_fn(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                match round {
                    0 => -255,
                    1 => 255,
                    2 => 0,
                    _ => (seed % 511) as i32 - 255,
                }
            });
            let levels = q.quantize(wmedia_dsp::h264::forward(residual));
            let base = q.unrounded(&levels);
            for k in 0..16 {
                for change in [-1, 1] {
                    let mut trial = levels;
                    trial[k] += change;
                    assert_eq!(
                        q.step(&base, k, change),
                        q.reconstruct(&trial, None),
                        "qp={qp} k={k} change={change}"
                    );
                }
            }
        }
    }
}
