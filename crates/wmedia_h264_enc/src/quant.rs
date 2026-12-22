use wmedia_dsp::h264::{Block, hadamard, inverse};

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
        std::array::from_fn(|i| round_level(block[i], self.mul[i], self.shift))
    }

    // Unsigned nearest levels for the trellis, before its rate penalty.
    pub(super) fn nearest(&self, block: &Block) -> Block {
        let bias = 1 << (self.shift - 1);
        std::array::from_fn(|i| (block[i].abs() * self.mul[i] + bias) >> self.shift)
    }

    pub(super) fn scale(&self, i: usize) -> i32 {
        self.scale[i]
    }

    pub fn reconstruct(&self, levels: &Block, dc: Option<i32>) -> Block {
        let mut scaled = std::array::from_fn(|i| levels[i] * self.scale[i]);
        if let Some(dc) = dc {
            scaled[0] = dc;
        }
        inverse(scaled)
    }

    pub fn unrounded(&self, levels: &Block) -> Block {
        wmedia_dsp::h264::inverse_unrounded(std::array::from_fn(|i| levels[i] * self.scale[i]))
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
        std::array::from_fn(|i| (base[i] + factor * PRODUCTS[pos][i] + 32) >> 6)
    }

    pub fn chroma_dc(&self, dc: [i32; 4]) -> ([i32; 4], [i32; 4]) {
        let levels = hadamard(dc).map(|v| round_level(v, self.mul[0], self.shift + 1));
        let scaled = hadamard(levels).map(|v| (v * self.scale[0]) >> 1);
        (levels, scaled)
    }
}

fn round_level(v: i32, mul: i32, shift: u32) -> i32 {
    let bias = (1 << shift) / 3;
    v.signum() * ((v.abs() * mul + bias) >> shift)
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

// H.264 §8.5.10. The 4x4 DC Hadamard is its own inverse up to a factor
// of 16. Keep full precision until quantization on the forward path.
fn hadamard4(mut block: Block) -> Block {
    let pass =
        |[a, b, c, d]: [i32; 4]| [a + b + c + d, a + b - c - d, a - b - c + d, a - b + c - d];
    for row in block.as_chunks_mut::<4>().0 {
        *row = pass(*row);
    }
    for i in 0..4 {
        [block[i], block[i + 4], block[i + 8], block[i + 12]] =
            pass([block[i], block[i + 4], block[i + 8], block[i + 12]]);
    }
    block
}

impl Quant {
    pub fn luma_dc(&self, dc: Block) -> (Block, Block) {
        let levels = hadamard4(dc).map(|v| round_level(v, self.mul[0], self.shift + 2));
        let scaled = hadamard4(levels).map(|v| (v * self.scale[0] + 2) >> 2);
        (levels, scaled)
    }
}
