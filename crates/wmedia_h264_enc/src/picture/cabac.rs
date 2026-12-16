//! Binary arithmetic encoding for progressive 4:2:0 I/P/B slices (H.264 §9.3).
mod tables;
use super::{
    ChromaMode, Meta,
    bipred::Motion,
    motion::{Mv, Reference, Shape},
};
use wmedia_h264::bits::BitWriter;

#[derive(Clone)]
pub(super) struct State {
    // High bits hold pStateIdx, low bit holds valMPS.
    models: [u8; 313],
    // Clone with the arithmetic state so losing RDO trials leave no trace.
    #[cfg(feature = "residual-stats")]
    pub(super) residual_q8: [u64; 4],
    low: u32,
    range: u32,
    outstanding: usize,
    first: bool,
}

// H.264 §9.3.3.1, frame scan ctxIdxInc values for ctxBlockCat 5.
const SIG: [usize; 63] = [
    0, 1, 2, 3, 4, 5, 5, 4, 4, 3, 3, 4, 4, 4, 5, 5, 4, 4, 4, 4, 3, 3, 6, 7, 7, 7, 8, 9, 10, 9, 8,
    7, 7, 6, 11, 12, 13, 11, 6, 7, 8, 9, 14, 10, 9, 8, 6, 11, 12, 13, 11, 6, 9, 14, 10, 9, 11, 12,
    13, 11, 14, 10, 12,
];
fn last8(i: usize) -> usize {
    let last = match i {
        0 => 0,
        1..=15 => 1,
        16..=31 => 2,
        32..=39 => 3,
        40..=47 => 4,
        48..=51 => 5,
        52..=55 => 6,
        56..=59 => 7,
        _ => 8,
    };
    294 + last
}
impl State {
    // Freeze the current contexts while estimating alternative coefficient
    // paths. Use the centre of one range bucket for both outcomes.
    fn cost(&self, ctx: usize, bit: bool) -> i64 {
        const PRICE: [[u16; 2]; 64] = {
            let mut p = [[0; 2]; 64];
            let mut i = 0;
            while i < 64 {
                let lps = tables::LPS[i][2] as usize;
                let mut j = 0;
                while j < 2 {
                    let mut r = if j == 0 { 416 - lps } else { lps };
                    let mut shifts = 0;
                    while r < 256 {
                        r *= 2;
                        shifts += 1;
                    }
                    p[i][j] = shifts * 256 + RANGE_COST[r - 256] - RANGE_COST[416 - 256];
                    j += 1;
                }
                i += 1;
            }
            p
        };
        let model = self.models[ctx] as usize;
        i64::from(PRICE[model >> 1][(model & 1) ^ usize::from(bit)])
    }

    pub(super) fn flags8(&self, i: usize) -> [i64; 3] {
        if i == 63 {
            return [0; 3];
        }
        let sig = 279 + SIG[i];
        let one = self.cost(sig, true);
        [
            self.cost(sig, false),
            one + self.cost(last8(i), false),
            one + self.cost(last8(i), true),
        ]
    }

    // Use the initial magnitude contexts for each nonzero, plus sign.
    pub(super) fn magnitude8(&self, n: u32) -> i64 {
        self.magnitude(n, 303)
    }

    fn magnitude(&self, n: u32, level: usize) -> i64 {
        let first = 256 + self.cost(level + 1, n > 1);
        if n == 1 {
            return first;
        }
        let prefix = first + self.cost(level + 5, true) * i64::from(n.min(15) - 2);
        if n < 15 {
            prefix + self.cost(level + 5, false)
        } else {
            prefix + 256 * i64::from(1 + 2 * (n - 14).ilog2())
        }
    }

    // Frozen luma contexts, as for 8×8. All trials keep the block coded.
    // Lowering a unit level removes its sign and magnitude. At the tail it
    // also moves last_significant_coeff_flag past any intervening zeros.
    pub(super) fn saving4(&self, pos: usize, n: u32, last: usize, previous: usize) -> i64 {
        let bits = self.magnitude(n, 247);
        if n > 1 {
            return bits - self.magnitude(n - 1, 247);
        }
        if pos != last {
            return bits + self.cost(134 + pos, true) + self.cost(195 + pos, false)
                - self.cost(134 + pos, false);
        }
        let mut saving = bits + self.cost(195 + previous, false) - self.cost(195 + previous, true);
        for i in previous + 1..last {
            saving += self.cost(134 + i, false);
        }
        // Scan position 15 is inferred.
        if last < 15 {
            saving += self.cost(134 + last, true) + self.cost(195 + last, true);
        }
        saving
    }

    pub fn new(qp: u8, inter: bool) -> Self {
        let init = if inter {
            &tables::INIT_P
        } else {
            &tables::INIT_I
        };
        let models = init.map(|[m, n]| {
            let p = (((i32::from(m) * i32::from(qp)) >> 4) + i32::from(n)).clamp(1, 126) as u8;
            if p <= 63 {
                (63 - p) * 2
            } else {
                (p - 64) * 2 + 1
            }
        });
        Self {
            models,
            #[cfg(feature = "residual-stats")]
            residual_q8: [0; 4],
            low: 0,
            range: 510,
            outstanding: 0,
            first: true,
        }
    }
    // Position in 1/256 bits. Include unresolved carry bits and the first
    // suppressed output bit. A smaller interval encodes more information
    // even when the two trials emitted the same number of whole bits.
    pub(super) fn position(&self, w: &BitWriter) -> u64 {
        let shifts = w.bit_len() + self.outstanding + usize::from(!self.first);
        shifts as u64 * 256 + RANGE_COST[self.range as usize - 256] as u64
    }

    pub fn writer<'a>(&'a mut self, w: &'a mut BitWriter) -> Writer<'a> {
        Writer { s: self, w }
    }
}

// Round log2(512 / range) in Q8. Repeated squaring extracts one
// fractional bit at a time from range/256 in Q31, including a guard bit.
const RANGE_COST: [u16; 256] = {
    let mut costs = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut x = (i as u64 + 256) << 23;
        let mut log = 0;
        let mut n = 0;
        while n < 9 {
            x = (x * x) >> 31;
            log *= 2;
            if x >= 1 << 32 {
                log += 1;
                x >>= 1;
            }
            n += 1;
        }
        costs[i] = 256 - ((log + 1) >> 1);
        i += 1;
    }
    costs
};

pub(super) struct Writer<'a> {
    s: &'a mut State,
    w: &'a mut BitWriter,
}

// The first k+1 bits of low completely determine k renormalization
// decisions. Build each entry from the one-bit rules in H.264 §9.3.
// A leading resolved one carries across pending bits from the previous
// bin. A leading zero resolves those same bits to ones.
#[derive(Clone, Copy)]
struct Output {
    bits: u8,
    len: u8,
    pending: u8,
    high: u8,
}

const OUTPUT: [Output; 512] = {
    let mut table = [Output {
        bits: 0,
        len: 0,
        pending: 0,
        high: 0,
    }; 512];
    let mut n = 1;
    while n <= 7 {
        let mut index = 0;
        while index < (2 << n) {
            let mut low = index << (9 - n);
            let mut out = table[0];
            let mut i = 0;
            while i < n {
                if low >= 256 && low < 512 {
                    out.pending += 1;
                    low -= 256;
                } else {
                    let carry = low >= 512;
                    let top = 1 << out.pending;
                    out.bits = (out.bits << (out.pending + 1)) | if carry { top } else { top - 1 };
                    out.len += out.pending + 1;
                    out.pending = 0;
                    if carry {
                        low -= 512;
                    }
                }
                low *= 2;
                i += 1;
            }
            out.high = (low >> 9) as u8;
            table[(2 << n) + index] = out;
            index += 1;
        }
        n += 1;
    }
    table
};

impl Writer<'_> {
    #[inline]
    fn output(&mut self, bits: u8, len: u8, pending: u8) {
        if len == 0 {
            self.s.outstanding += usize::from(pending);
            return;
        }
        let mut n = self.s.outstanding;
        self.s.outstanding = usize::from(pending);
        let skip = u8::from(self.s.first);
        self.s.first = false;
        let top = 1u32 << (len - 1);
        let carry = u32::from(bits) & top;
        let suffix = u32::from(bits) & (top - 1);
        // Long runs are possible even though a single bin shifts at most
        // seven times. Split only the repeated part of the prefix.
        if n > 25 {
            if skip == 0 {
                self.w.flag(carry != 0);
            }
            while n >= 32 {
                self.w
                    .bits(if carry == 0 { u32::MAX } else { 0 }, 32)
                    .unwrap();
                n -= 32;
            }
            self.w
                .bits(if carry == 0 { (1 << n) - 1 } else { 0 }, n as u8)
                .unwrap();
            self.w.bits(suffix, len - 1).unwrap();
            return;
        }
        let prefix = if carry == 0 {
            (top << n) - top
        } else if skip == 0 {
            carry << n
        } else {
            0
        };
        self.w.bits(prefix | suffix, len + n as u8 - skip).unwrap();
    }

    #[inline]
    fn renorm(&mut self) {
        if self.s.range >= 256 {
            return;
        }
        let n = self.s.range.leading_zeros() - 23;
        self.s.range <<= n;
        let raw = self.s.low << n;
        let out = OUTPUT[((2 << n) + (raw >> 9)) as usize];
        self.s.low = (raw & 511) | (u32::from(out.high) << 9);
        self.output(out.bits, out.len, out.pending);
    }

    #[inline]
    fn bin(&mut self, ctx: usize, bit: bool) {
        let model = self.s.models[ctx];
        let state = usize::from(model >> 1);
        let mps = model & 1;
        let lps = u32::from(tables::LPS[state][(self.s.range as usize >> 6) & 3]);
        let hit = u8::from(bit) == mps;
        let split = self.s.range - lps;
        self.s.low += if hit { 0 } else { split };
        self.s.range = if hit { split } else { lps };
        self.s.models[ctx] =
            2 * tables::NEXT[state][hit as usize] + (mps ^ u8::from(!hit && state == 0));
        self.renorm();
    }
    #[inline]
    fn bypass(&mut self, bit: bool) {
        let raw = self.s.low * 2 + if bit { self.s.range } else { 0 };
        let out = OUTPUT[4 + (raw >> 9) as usize];
        self.s.low = (raw & 511) | (u32::from(out.high) << 9);
        self.output(out.bits, out.len, out.pending);
    }
    fn exp(&mut self, mut n: u32, mut k: u32) {
        while n >= 1 << k {
            self.bypass(true);
            n -= 1 << k;
            k += 1;
        }
        self.bypass(false);
        for i in (0..k).rev() {
            self.bypass(n & (1 << i) != 0);
        }
    }
    pub fn terminate(&mut self, end: bool) {
        self.s.range -= 2;
        if end {
            self.s.low += self.s.range;
            self.s.range = 2;
        }
        self.renorm();
        if end {
            self.output(u8::from(self.s.low & 512 != 0), 1, 0);
            self.w.flag(self.s.low & 256 != 0);
            // The caller supplies the final stop bit and alignment.
            self.s.first = true;
            self.s.low = 0;
            self.s.range = 510;
        }
    }

    pub fn skip(&mut self, neighbours: [Option<Meta>; 2], skip: bool) {
        let n = neighbours.into_iter().flatten().filter(|m| !m.skip).count();
        self.bin(11 + n, skip);
    }

    pub fn b_skip(&mut self, neighbours: [Option<Meta>; 2], skip: bool) {
        let count = neighbours.into_iter().flatten().filter(|m| !m.skip).count();
        self.bin(24 + count, skip);
    }

    // One active reference per list. A missing list emits no MVD.
    // A coded direct neighbour counts for mb_skip_flag but not for mb_type.
    pub fn b_inter(
        &mut self,
        neighbours: [Option<Meta>; 2],
        shape: Shape,
        delta: &[Motion; 4],
        edges: [&[Motion; 4]; 2],
        direct: bool,
    ) {
        let count = neighbours
            .into_iter()
            .flatten()
            .filter(|m| !m.skip && !m.direct)
            .count();
        self.bin(27 + count, !direct);
        if direct {
            debug_assert!(
                delta
                    .iter()
                    .flatten()
                    .flatten()
                    .all(|&v| v == Mv::default())
            );
            return;
        }
        // B mb_type binarization. Rows and columns index L0, L1, Bi.
        let direction = |v: Motion| match v {
            [Some(_), None] => 0,
            [None, Some(_)] => 1,
            [Some(_), Some(_)] => 2,
            _ => unreachable!(),
        };
        let first = direction(delta[0]);
        let kind = match shape {
            Shape::Whole => first + 1,
            Shape::Quads => 22,
            Shape::Horizontal | Shape::Vertical => {
                let second = direction(delta[shape.starts()[1]]);
                [[4, 8, 12], [10, 6, 14], [16, 18, 20]][first][second]
                    + usize::from(shape == Shape::Vertical)
            }
        };
        self.bin(30, kind >= 3);
        if kind < 3 {
            self.bin(32, kind == 2);
        } else {
            // The four-bit suffix reserves 1101 for intra, 1110 for
            // B_L1_L0_8x16 and 1111 for B_8x8. Other long codes add a bin.
            let (value, bits) = match kind {
                3..=10 => (kind - 3, 4),
                11 => (14, 4),
                12..=21 => (kind + 4, 5),
                22 => (15, 4),
                _ => unreachable!(),
            };
            for bit in (0..bits).rev() {
                self.bin(
                    if bit == bits - 1 { 31 } else { 32 },
                    value & (1 << bit) != 0,
                );
            }
        }
        if shape == Shape::Quads {
            for &part in delta {
                let dir = direction(part);
                self.bin(36, true);
                self.bin(37, dir == 2);
                if dir == 2 {
                    self.bin(38, false);
                    self.bin(39, false);
                }
                self.bin(39, dir == 1);
            }
        }
        let [a, b] = edges;
        for l in 0..2 {
            for &i in shape.starts() {
                if let Some(v) = delta[i][l] {
                    let left = if i & 1 == 0 { a[i + 1] } else { delta[i - 1] };
                    let top = if i < 2 { b[i + 2] } else { delta[i - 2] };
                    self.vector(v, left[l].unwrap_or_default(), top[l].unwrap_or_default());
                }
            }
        }
    }

    fn intra_prefix(&mut self, neighbours: [Option<Meta>; 2], p_slice: bool, suffix: bool) {
        if p_slice {
            self.bin(14, true);
            self.bin(17, suffix);
        } else {
            self.bin(
                3 + neighbours
                    .into_iter()
                    .flatten()
                    .filter(|m| m.pcm || m.intra16)
                    .count(),
                suffix,
            );
        }
    }
    pub fn intra(&mut self, neighbours: [Option<Meta>; 2], p_slice: bool, pcm: bool) {
        self.intra_prefix(neighbours, p_slice, pcm);
        if pcm {
            self.terminate(true);
            self.w.flag(true);
            self.w.align_zero();
        }
    }

    // The type suffix for I16 carries the entire coded block pattern.
    pub fn intra16(&mut self, neighbours: [Option<Meta>; 2], p_slice: bool, mode: u8, pattern: u8) {
        self.intra_prefix(neighbours, p_slice, true);
        let (ac, chroma, second, msb, lsb) = if p_slice {
            (18, 19, 19, 20, 20)
        } else {
            (6, 7, 8, 9, 10)
        };
        self.terminate(false);
        self.bin(ac, pattern & 15 != 0);
        self.bin(chroma, pattern >= 16);
        if pattern >= 16 {
            self.bin(second, pattern >= 32);
        }
        self.bin(msb, mode & 2 != 0);
        self.bin(lsb, mode & 1 != 0);
    }

    pub fn modes(
        &mut self,
        modes: &[Option<u8>],
        chroma: ChromaMode,
        neighbours: [Option<Meta>; 2],
    ) {
        for &mode in modes {
            self.bin(68, mode.is_none());
            if let Some(rem) = mode {
                for bit in 0..3 {
                    self.bin(69, rem & (1 << bit) != 0);
                }
            }
        }
        let context = neighbours
            .into_iter()
            .flatten()
            .filter(|m| m.directional)
            .count();
        self.bin(64 + context, chroma != ChromaMode::Dc);
        if chroma != ChromaMode::Dc {
            self.bin(67, chroma == ChromaMode::Vertical);
            if chroma == ChromaMode::Vertical {
                self.bin(67, false);
            }
        }
    }

    pub fn inter(
        &mut self,
        neighbours: [Option<Meta>; 2],
        shape: Shape,
        mvd: [Mv; 4],
        reference: Reference,
        sub: Option<&super::sub::Fine>,
    ) {
        self.bin(14, false);
        let split = matches!(shape, Shape::Horizontal | Shape::Vertical);
        self.bin(15, split);
        if split {
            self.bin(17, shape == Shape::Horizontal);
        } else {
            self.bin(16, shape == Shape::Quads);
        }
        if shape == Shape::Quads {
            use super::sub::Part;
            for part in sub.map_or([Part::Square; 4], |s| s.parts) {
                self.bin(21, part == Part::Square);
                if part != Part::Square {
                    self.bin(22, part != Part::Rows);
                    if part != Part::Rows {
                        self.bin(23, part == Part::Columns);
                    }
                }
            }
        }
        // Unary ref_idx_l0 precedes all motion differences. Index one
        // still needs its terminating zero with two active references.
        if reference != Reference::Implicit {
            let older = reference == Reference::Older;
            let [a, b] = neighbours.map(|m| m.is_some_and(|m| m.older));
            for &i in shape.starts() {
                let left = if i & 1 == 0 { a } else { older };
                let top = if i < 2 { b } else { older };
                self.bin(54 + usize::from(left) + 2 * usize::from(top), older);
                if older {
                    self.bin(58, false);
                }
            }
        }
        if sub.is_some() {
            return;
        }
        let [a, b] = neighbours.map(|n| n.unwrap_or_default().mvd);
        for &i in shape.starts() {
            let left = if i & 1 == 0 { a[i + 1] } else { mvd[i - 1] };
            let top = if i < 2 { b[i + 2] } else { mvd[i - 2] };
            self.vector(mvd[i], left, top);
        }
    }

    pub(super) fn vector(&mut self, mvd: Mv, left: Mv, top: Mv) {
        for (base, value, sum) in [
            (40, mvd.0, left.0.abs() + top.0.abs()),
            (47, mvd.1, left.1.abs() + top.1.abs()),
        ] {
            let mag = value.unsigned_abs();
            self.bin(
                base + usize::from(sum >= 3) + usize::from(sum > 32),
                mag != 0,
            );
            if mag == 0 {
                continue;
            }
            for i in 1..=8 {
                self.bin(base + 2 + i.min(4), mag > i as u32);
                if mag == i as u32 {
                    break;
                }
            }
            if mag >= 9 {
                self.exp(mag - 9, 3);
            }
            self.bypass(value < 0);
        }
    }

    pub fn pattern(&mut self, [left, top]: [Option<Meta>; 2], cbp: u8) {
        let [a, b] = [left, top].map(|m| m.map_or(15, |m| m.pattern));
        for i in 0..4 {
            let l = if i & 1 == 0 {
                a & (2 << i) != 0
            } else {
                cbp & (1 << (i - 1)) != 0
            };
            let t = if i < 2 {
                b & (4 << i) != 0
            } else {
                cbp & (1 << (i - 2)) != 0
            };
            self.bin(
                73 + usize::from(!l) + 2 * usize::from(!t),
                cbp & (1 << i) != 0,
            );
        }
        self.bin(
            77 + usize::from(a >= 16) + 2 * usize::from(b >= 16),
            cbp >= 16,
        );
        if cbp >= 16 {
            self.bin(
                81 + usize::from(a >= 32) + 2 * usize::from(b >= 32),
                cbp >= 32,
            );
        }
    }

    pub fn qp_delta(&mut self, delta: i8, previous: bool) {
        let code = 2 * delta.unsigned_abs() - u8::from(delta > 0);
        self.bin(60 + usize::from(previous), code != 0);
        for i in 1..=code {
            self.bin(if i == 1 { 62 } else { 63 }, i < code);
        }
    }

    // Frame-only contexts 399..435 are stored directly after 0..275.
    pub fn transform_size(&mut self, neighbours: [Option<Meta>; 2], large: bool) {
        let ctx = neighbours.into_iter().flatten().filter(|m| m.large).count();
        self.bin(276 + ctx, large);
    }

    pub fn residual8(&mut self, coeffs: &[i32; 64]) {
        let end = coeffs
            .iter()
            .rposition(|&v| v != 0)
            .expect("8x8 CBP implies nonzero");
        for i in 0..=end.min(62) {
            self.bin(279 + SIG[i], coeffs[i] != 0);
            if coeffs[i] != 0 {
                self.bin(last8(i), i == end);
            }
        }
        self.levels(&coeffs[..=end], 303, 4);
    }

    pub fn residual(&mut self, coeffs: &[i32], left: bool, top: bool) -> u8 {
        // coded_block_flag, significant_coeff_flag, last_significant_coeff_flag,
        // coeff_abs_level_minus1, saturation of numDecodAbsLevelGt1.
        let (coded, sig, last, level, cap) = match coeffs.len() {
            16 => (93, 134, 195, 247, 4),
            4 => (97, 149, 210, 257, 3),
            15 => (101, 152, 213, 266, 4),
            _ => unreachable!(),
        };
        self.coefficients(coeffs, left, top, (coded, sig, last, level, cap))
    }

    pub fn intra16_residual(&mut self, coeffs: &[i32], left: bool, top: bool) -> u8 {
        let contexts = match coeffs.len() {
            16 => (85, 105, 166, 227, 4),
            15 => (89, 120, 181, 237, 4),
            _ => unreachable!(),
        };
        self.coefficients(coeffs, left, top, contexts)
    }

    fn coefficients(
        &mut self,
        coeffs: &[i32],
        left: bool,
        top: bool,
        (coded, sig, last, level, cap): (usize, usize, usize, usize, usize),
    ) -> u8 {
        let end = coeffs.iter().rposition(|&v| v != 0);
        self.bin(
            coded + usize::from(left) + 2 * usize::from(top),
            end.is_some(),
        );
        let Some(end) = end else { return 0 };
        for (i, &v) in coeffs[..=end].iter().enumerate() {
            if i == coeffs.len() - 1 {
                break;
            }
            self.bin(sig + i, v != 0);
            if v != 0 {
                self.bin(last + i, i == end);
            }
        }
        self.levels(&coeffs[..=end], level, cap)
    }

    fn levels(&mut self, coeffs: &[i32], level: usize, cap: usize) -> u8 {
        let (mut ones, mut larger) = (0usize, 0usize);
        for &v in coeffs.iter().rev().filter(|&&v| v != 0) {
            let n = v.unsigned_abs();
            self.bin(level + if larger == 0 { 1 + ones.min(3) } else { 0 }, n > 1);
            if n == 1 {
                ones += 1;
            } else {
                let ctx = level + 5 + larger.min(cap);
                for i in 2..=14 {
                    self.bin(ctx, n > i);
                    if n == i {
                        break;
                    }
                }
                if n >= 15 {
                    self.exp(n - 15, 0);
                }
                larger += 1;
            }
            self.bypass(v < 0);
        }
        (ones + larger) as u8
    }
}

#[test]
fn saving4_matches_frozen_block_cost() {
    for qp in [12, 27, 51] {
        let state = State::new(qp, true);
        let cost = |block: [u32; 16]| {
            let end = block.iter().rposition(|&v| v != 0).unwrap();
            let mut bits = 0;
            for (i, &n) in block[..=end].iter().enumerate() {
                if i < 15 {
                    bits += state.cost(134 + i, n != 0);
                    if n != 0 {
                        bits += state.cost(195 + i, i == end);
                    }
                }
                if n != 0 {
                    bits += state.magnitude(n, 247);
                }
            }
            bits
        };
        for last in 1..16 {
            for previous in 0..last {
                for pos in [last, previous] {
                    for n in [1, 2, 3, 14, 15, 16, 30] {
                        let mut block = [0; 16];
                        block[previous] = 1;
                        block[last] = 1;
                        block[pos] = n;
                        let before = cost(block);
                        block[pos] -= 1;
                        assert_eq!(state.saving4(pos, n, last, previous), before - cost(block));
                    }
                }
            }
        }
    }
}

#[test]
fn fractional_position_includes_pending_carries_and_suppressed_first_bit() {
    for (i, &cost) in RANGE_COST.iter().enumerate() {
        let exact = 256. * (512. / (256 + i) as f64).log2();
        assert_eq!(cost, exact.round() as u16);
    }
    let mut state = State::new(28, true);
    let mut bits = BitWriter::default();
    bits.bits(13, 4).unwrap();
    let mut pending = false;
    for i in 0..512 {
        let before = state.position(&bits);
        state.writer(&mut bits).bypass(i % 3 != 0);
        assert_eq!(state.position(&bits), before + 256);
        pending |= state.outstanding != 0;
        let before = state.position(&bits);
        state.writer(&mut bits).bin(14, i % 7 != 0);
        assert!(state.position(&bits) > before);
    }
    assert!(pending);
}

#[test]
fn coded_direct_has_distinct_skip_and_type_neighbour_rules() {
    let mut state = State::new(31, true);
    let mut bits = BitWriter::default();
    let neighbours = [
        Some(Meta {
            direct: true,
            ..Meta::default()
        }),
        Some(Meta {
            skip: true,
            ..Meta::default()
        }),
    ];
    let mut expected = state.clone();
    let mut reference = BitWriter::default();
    let mut w = state.writer(&mut bits);
    w.b_skip(neighbours, false);
    w.b_inter(
        neighbours,
        Shape::Whole,
        &[[Some(Mv::default()); 2]; 4],
        [&[[None; 2]; 4]; 2],
        true,
    );
    let mut r = expected.writer(&mut reference);
    r.bin(25, false);
    r.bin(27, false);
    assert_eq!(state.models, expected.models);
    assert_eq!(state.position(&bits), expected.position(&reference));
    assert_eq!(state.low, expected.low);
}

// Independent one-bit arithmetic reference for the batched encoder.
#[cfg(test)]
impl Writer<'_> {
    #[inline]
    fn reference_emit(&mut self, bit: bool) {
        if self.s.first {
            self.s.first = false;
        } else {
            self.w.flag(bit);
        }
        if self.s.outstanding != 0 {
            for _ in 0..self.s.outstanding {
                self.w.flag(!bit);
            }
            self.s.outstanding = 0;
        }
    }
    // Resolve carry only when the entire interval is on one side.
    #[inline]
    fn reference_renorm(&mut self) {
        while self.s.range < 256 {
            match self.s.low {
                0..=255 => self.reference_emit(false),
                256..=511 => {
                    self.s.outstanding += 1;
                    self.s.low -= 256;
                }
                _ => {
                    self.reference_emit(true);
                    self.s.low -= 512;
                }
            }
            self.s.low *= 2;
            self.s.range *= 2;
        }
    }
    #[inline]
    fn reference_bin(&mut self, ctx: usize, bit: bool) {
        let model = self.s.models[ctx];
        let state = usize::from(model >> 1);
        let mps = model & 1;
        let lps = u32::from(tables::LPS[state][(self.s.range as usize >> 6) & 3]);
        self.s.range -= lps;
        let hit = u8::from(bit) == mps;
        if !hit {
            self.s.low += self.s.range;
            self.s.range = lps;
        }
        self.s.models[ctx] =
            2 * tables::NEXT[state][hit as usize] + (mps ^ u8::from(!hit && state == 0));
        self.reference_renorm();
    }
    fn reference_bypass(&mut self, bit: bool) {
        self.s.low *= 2;
        if bit {
            self.s.low += self.s.range;
        }
        match self.s.low {
            0..=511 => self.reference_emit(false),
            512..=1023 => {
                self.s.outstanding += 1;
                self.s.low -= 512;
            }
            _ => {
                self.reference_emit(true);
                self.s.low -= 1024;
            }
        }
    }
}

#[test]
fn arithmetic_matches_bitwise_reference() {
    let mut seed = 7u32;
    for qp in 0..=51 {
        let mut a = State::new(qp, qp % 2 == 0);
        let mut b = a.clone();
        let mut x = BitWriter::default();
        let mut y = BitWriter::default();
        for i in 0..4096 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let bit = seed >> 31 != 0;
            let ctx = (seed as usize >> 10) % 313;
            if i % 5 == 0 {
                a.writer(&mut x).bypass(bit);
                b.writer(&mut y).reference_bypass(bit);
            } else {
                a.writer(&mut x).bin(ctx, bit);
                b.writer(&mut y).reference_bin(ctx, bit);
            }
            assert_eq!(a.models[ctx], b.models[ctx]);
            assert_eq!(
                (a.range, a.low, a.first, a.outstanding, x.bit_len()),
                (b.range, b.low, b.first, b.outstanding, y.bit_len())
            );
        }
        a.writer(&mut x).terminate(true);
        b.range -= 2;
        b.low += b.range;
        b.range = 2;
        b.writer(&mut y).reference_renorm();
        let last = b.low;
        b.writer(&mut y).reference_emit(last & 512 != 0);
        y.flag(last & 256 != 0);
        assert_eq!(x.finish_rbsp(), y.finish_rbsp());
    }
}

#[test]
fn long_carry_runs_match_the_bitwise_writer() {
    for first in [true, false] {
        for outstanding in [0, 1, 25, 26, 31, 32, 33, 65, 511] {
            for bit in [true, false] {
                let mut a = State::new(30, false);
                a.first = first;
                a.outstanding = outstanding;
                let mut b = a.clone();
                let (mut x, mut y) = (BitWriter::default(), BitWriter::default());
                a.writer(&mut x).output(u8::from(bit), 1, 0);
                b.writer(&mut y).reference_emit(bit);
                assert_eq!(x.finish_rbsp(), y.finish_rbsp());
            }
        }
    }
}
