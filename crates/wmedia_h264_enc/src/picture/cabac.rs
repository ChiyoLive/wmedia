//! Binary arithmetic encoding for progressive 4:2:0 I/P/B slices (H.264 §9.3).
mod pricing;
pub(super) use pricing::MotionPrices;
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
    low: u64,
    range: u32,
    // Arithmetic shifts not yet transferred to the writer. Hold the last
    // non-maximal word and defer runs of ones until the next carry is known.
    pending: u8,
    cached: Option<u32>,
    outstanding: usize,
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

pub(super) struct MagnitudePrices {
    unit: i64,
    larger: i64,
    unary: i64,
    stop: i64,
}

impl MagnitudePrices {
    #[inline]
    pub(super) fn cost(&self, n: u32) -> i64 {
        debug_assert!(n != 0);
        if n == 1 {
            return self.unit;
        }
        if n < 15 {
            self.larger + self.unary * i64::from(n - 2) + self.stop
        } else {
            self.larger + self.unary * 13 + 256 * i64::from(1 + 2 * (n - 14).ilog2())
        }
    }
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

    // H.264 categories 2 (luma 4×4), 4 (chroma AC), and 5 (luma 8×8).
    #[inline]
    pub(super) fn insignificant<const N: usize>(&self, pos: usize) -> i64 {
        debug_assert!(pos < N - 1);
        let sig = match N {
            15 => 152 + pos,
            16 => 134 + pos,
            64 => 279 + SIG[pos],
            _ => unreachable!(),
        };
        self.cost(sig, false)
    }

    #[inline]
    pub(super) fn flags<const N: usize>(&self, i: usize) -> [i64; 3] {
        if i + 1 == N {
            return [0; 3];
        }
        let (sig, last) = match N {
            15 => (152 + i, 213 + i),
            16 => (134 + i, 195 + i),
            64 => (279 + SIG[i], last8(i)),
            _ => unreachable!(),
        };
        let one = self.cost(sig, true);
        [
            self.cost(sig, false),
            one + self.cost(last, false),
            one + self.cost(last, true),
        ]
    }

    // Use the initial magnitude contexts for each nonzero, plus sign.
    #[inline]
    pub(super) fn magnitude_prices<const N: usize>(&self) -> MagnitudePrices {
        self.magnitude_after::<N>(0)
    }

    // For luma 4x4, chroma AC and luma 8x8 the cap is four, as in
    // residual() and residual8(). The DC category has a different cap.
    #[inline]
    pub(super) fn magnitude_after<const N: usize>(&self, state: usize) -> MagnitudePrices {
        debug_assert!(state < 8);
        let level = match N {
            15 => 266,
            16 => 247,
            64 => 303,
            _ => unreachable!(),
        };
        let first = level + if state < 4 { state + 1 } else { 0 };
        let unary = level + 5 + state.saturating_sub(3);
        MagnitudePrices {
            unit: 256 + self.cost(first, false),
            larger: 256 + self.cost(first, true),
            unary: self.cost(unary, true),
            stop: self.cost(unary, false),
        }
    }

    // Frozen luma contexts, as for 8×8. All trials keep the block coded.
    // Lowering a unit level removes its sign and magnitude. At the tail it
    // also moves last_significant_coeff_flag past any intervening zeros.
    pub(super) fn saving4(&self, pos: usize, n: u32, last: usize, previous: usize) -> i64 {
        let bits = self.magnitude_prices::<16>().cost(n);
        if n > 1 {
            return bits - self.magnitude_prices::<16>().cost(n - 1);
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
            pending: 0,
            cached: None,
        }
    }
    // Charge each shift immediately. Flushing a previous block's carry
    // must not consume this block's PCM budget or change an RDO score.
    pub(super) fn bit_len(&self, w: &BitWriter) -> usize {
        w.bit_len()
            + usize::from(self.pending)
            + 32 * (self.outstanding + usize::from(self.cached.is_some()))
    }

    // A smaller interval encodes more information even when two trials
    // took the same number of shifts. Position is expressed in 1/256 bits.
    pub(super) fn position(&self, w: &BitWriter) -> u64 {
        self.bit_len(w) as u64 * 256 + RANGE_COST[self.range as usize - 256] as u64
    }

    // A skipped P macroblock has a single bin. Compute the same fractional
    // interval change as the writer without copying contexts or emitting bits.
    pub(super) fn skip_bits(&self, neighbours: [Option<Meta>; 2]) -> u64 {
        self.skip_bin_bits(skip_context(neighbours))
    }

    pub(super) fn b_skip_bits(&self, neighbours: [Option<Meta>; 2]) -> u64 {
        let count = neighbours.into_iter().flatten().filter(|m| !m.skip).count();
        self.skip_bin_bits(24 + count)
    }

    fn skip_bin_bits(&self, index: usize) -> u64 {
        let model = self.models[index];
        let lps = lps_range(usize::from(model), self.range);
        let next = if model & 1 == 0 {
            lps
        } else {
            self.range - lps
        };
        let shifts = next.leading_zeros() - 23;
        u64::from(shifts) * 256 + u64::from(RANGE_COST[((next << shifts) - 256) as usize])
            - u64::from(RANGE_COST[self.range as usize - 256])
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

fn skip_context(neighbours: [Option<Meta>; 2]) -> usize {
    11 + neighbours.into_iter().flatten().filter(|m| !m.skip).count()
}

#[inline]
fn lps_range(model: usize, range: u32) -> u32 {
    // Load all four buckets independently of the previous bin's range.
    // Bits 6 and 7 of the range select one byte of this row.
    let row = u32::from_le_bytes(tables::LPS[model >> 1]);
    (row >> ((range >> 3) & 24)) & 255
}

pub(super) struct Writer<'a> {
    s: &'a mut State,
    w: &'a mut BitWriter,
}

// Include valMPS in both the input and output model. Index by the
// observed bin so updating a context does not depend on the interval.
const TRANSITION: [[u8; 2]; 128] = {
    let mut next = [[0; 2]; 128];
    let mut i = 0;
    while i < 128 {
        let state = i >> 1;
        let mps = i & 1;
        next[i][mps] = 2 * tables::NEXT[state][1] + mps as u8;
        next[i][1 - mps] = 2 * tables::NEXT[state][0] + (mps ^ (state == 0) as usize) as u8;
        i += 1;
    }
    next
};

impl Writer<'_> {
    fn flush(&mut self, carry: u32) {
        if let Some(word) = self.s.cached.take() {
            self.w.bits(word + carry, 32).unwrap();
        } else {
            debug_assert_eq!(carry, 0);
        }
        for _ in 0..self.s.outstanding {
            self.w
                .bits(if carry == 0 { u32::MAX } else { 0 }, 32)
                .unwrap();
        }
        self.s.outstanding = 0;
    }

    #[inline(never)]
    fn emit_word(&mut self) {
        // At most 31 pending shifts, seven from renormalization, one
        // bypass sign, nine interval bits and one carry fit in 49 bits.
        self.s.pending -= 32;
        let shift = self.s.pending + 9;
        let word = self.s.low >> shift;
        self.s.low &= (1 << shift) - 1;
        debug_assert!(word < (1 << 33) - 1);
        if word == u64::from(u32::MAX) {
            self.s.outstanding += 1;
        } else {
            self.flush((word >> 32) as u32);
            self.s.cached = Some(word as u32);
        }
    }

    #[inline]
    fn advance(&mut self, count: u8) {
        self.s.pending += count;
        if self.s.pending >= 32 {
            self.emit_word();
        }
    }

    #[inline]
    fn renorm(&mut self) {
        // The range is in 2..=510, so at most seven shifts restore bit 8.
        let count = self.s.range.leading_zeros() - 23;
        self.s.range <<= count;
        self.s.low <<= count;
        self.advance(count as u8);
    }
    #[inline]
    fn interval(&mut self, ctx: usize, bit: bool) {
        let model = usize::from(self.s.models[ctx]);
        self.s.models[ctx] = TRANSITION[model][usize::from(bit)];
        let lps = lps_range(model, self.s.range);
        let mps = self.s.range - lps;
        let hit = model & 1 == usize::from(bit);
        self.s.low += if hit { 0 } else { u64::from(mps) };
        self.s.range = if hit { mps } else { lps };
    }
    #[inline]
    fn bin(&mut self, ctx: usize, bit: bool) {
        self.interval(ctx, bit);
        self.renorm();
    }
    fn bypass(&mut self, bit: bool) {
        self.s.low *= 2;
        if bit {
            self.s.low += u64::from(self.s.range);
        }
        self.advance(1);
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
            self.s.low += u64::from(self.s.range);
            self.s.range = 2;
        }
        self.renorm();
        if end {
            let width = self.s.pending + 1;
            self.flush((self.s.low >> (width + 8)) as u32);
            // Drop the implicit leading zero. The caller supplies the stop bit.
            self.w
                .bits(((self.s.low >> 8) & ((1 << width) - 1)) as u32, width)
                .unwrap();
            self.s.pending = 0;
            self.s.low = 0;
            self.s.range = 510;
        }
    }

    pub fn skip(&mut self, neighbours: [Option<Meta>; 2], skip: bool) {
        self.bin(skip_context(neighbours), skip);
    }

    pub fn b_skip(&mut self, neighbours: [Option<Meta>; 2], skip: bool) {
        self.bin(pricing::skip(neighbours), skip);
    }

    // A coded direct neighbour counts for mb_skip_flag but not for mb_type.
    fn b_prefix(&mut self, neighbours: [Option<Meta>; 2], direct: bool) {
        self.bin(pricing::prefix(neighbours), !direct);
    }

    // H.264 tables 9-36, 9-37 and 9-39. The 1101 escape after the
    // initial two ones introduces an intra type. I_NxN has suffix 0.
    pub fn b_intra_nxn(&mut self, neighbours: [Option<Meta>; 2]) {
        self.b_intra_prefix(neighbours, false);
    }

    fn b_intra_prefix(&mut self, neighbours: [Option<Meta>; 2], whole: bool) {
        self.b_prefix(neighbours, false);
        self.bin(30, true);
        self.bin(31, true);
        for bit in [true, false, true, whole] {
            self.bin(32, bit);
        }
    }

    // One active reference per list. A missing list emits no MVD.
    pub fn b_inter(
        &mut self,
        neighbours: [Option<Meta>; 2],
        shape: Shape,
        delta: &[Motion; 4],
        edges: [&[Motion; 4]; 2],
        direct: bool,
    ) {
        self.b_prefix(neighbours, direct);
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
        let contexts = if p_slice {
            [18, 19, 19, 20, 20]
        } else {
            [6, 7, 8, 9, 10]
        };
        self.intra16_suffix(contexts, mode, pattern);
    }

    // The B suffix repeats the P binarization from context 32.
    pub fn b_intra16(&mut self, neighbours: [Option<Meta>; 2], mode: u8, pattern: u8) {
        self.b_intra_prefix(neighbours, true);
        self.intra16_suffix([33, 34, 34, 35, 35], mode, pattern);
    }

    fn intra16_suffix(
        &mut self,
        [ac, chroma, second, msb, lsb]: [usize; 5],
        mode: u8,
        pattern: u8,
    ) {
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
        // Unary ref_idx_l0 precedes all motion differences. The first
        // context depends on the neighbours, the next two on bin number.
        if let Reference::Explicit(slot) = reference {
            let older = slot != 0;
            let [a, b] = neighbours.map(|m| m.is_some_and(|m| m.reference != 0));
            for &i in shape.starts() {
                let left = if i & 1 == 0 { a } else { older };
                let top = if i < 2 { b } else { older };
                self.bin(54 + usize::from(left) + 2 * usize::from(top), older);
                for i in 1..=slot {
                    self.bin(if i == 1 { 58 } else { 59 }, i < slot);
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
        for (base, value, a, b) in [(40, mvd.0, left.0, top.0), (47, mvd.1, left.1, top.1)] {
            let mag = value.unsigned_abs();
            self.bin(pricing::first(base, a, b), mag != 0);
            if mag == 0 {
                continue;
            }
            pricing::unary(base, mag, |ctx, bit| self.bin(ctx, bit));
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
        self.significance::<64>(coeffs, end, |i| (279 + SIG[i], last8(i)), 303, 4);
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
        self.significance::<16>(coeffs, end, |i| (sig + i, last + i), level, cap)
    }

    // Compact the nonzero levels while coding the forward significance
    // map. Magnitudes and signs then visit only those levels, in reverse.
    #[inline]
    fn significance<const N: usize>(
        &mut self,
        coeffs: &[i32],
        end: usize,
        contexts: impl Fn(usize) -> (usize, usize),
        level: usize,
        cap: usize,
    ) -> u8 {
        let mut values = [0; N];
        let mut count = 0;
        let mut run = Run::new(self);
        for (i, &v) in coeffs[..end].iter().enumerate() {
            values[count] = v;
            count += usize::from(v != 0);
            let (sig, last) = contexts(i);
            run.bin(sig, v != 0);
            if v != 0 {
                run.bin(last, false);
            }
        }
        // The final scan position is implicitly significant.
        if end + 1 < coeffs.len() {
            let (sig, last) = contexts(end);
            run.bin(sig, true);
            run.bin(last, true);
        }
        values[count] = coeffs[end];
        run.levels(&values[..=count], level, cap);
        run.store();
        (count + 1) as u8
    }
}

// Residual bins with the interval held in registers. The state in memory
// is stale until the next store or complete word.
struct Run<'a, 'b> {
    writer: &'a mut Writer<'b>,
    low: u64,
    range: u32,
    pending: u32,
}

impl<'a, 'b> Run<'a, 'b> {
    #[inline(always)]
    fn new(writer: &'a mut Writer<'b>) -> Self {
        Self {
            low: writer.s.low,
            range: writer.s.range,
            pending: u32::from(writer.s.pending),
            writer,
        }
    }

    #[inline(always)]
    fn store(&mut self) {
        self.writer.s.low = self.low;
        self.writer.s.range = self.range;
        self.writer.s.pending = self.pending as u8;
    }

    #[inline(always)]
    fn shift(&mut self, count: u32) {
        self.pending += count;
        if self.pending >= 32 {
            self.store();
            self.writer.emit_word();
            self.low = self.writer.s.low;
            self.pending = u32::from(self.writer.s.pending);
        }
    }

    // Code one bin and normalize the range. The caller shifts the base,
    // possibly together with a following bypass bin.
    #[inline(always)]
    fn interval(&mut self, ctx: usize, bit: bool) -> u32 {
        let slot = &mut self.writer.s.models[ctx];
        let model = usize::from(*slot & 127);
        *slot = TRANSITION[model][usize::from(bit)];
        let lps = lps_range(model, self.range);
        let mps = self.range - lps;
        let hit = model & 1 == usize::from(bit);
        self.low += if hit { 0 } else { u64::from(mps) };
        self.range = if hit { mps } else { lps };
        let count = self.range.leading_zeros() - 23;
        self.range <<= count;
        count
    }

    #[inline(always)]
    fn bin(&mut self, ctx: usize, bit: bool) {
        let count = self.interval(ctx, bit);
        self.low <<= count;
        self.shift(count);
    }

    // The sign is a bypass bin, so it uses the normalized range
    // without updating any model. Transfer both shifts together.
    #[inline(always)]
    fn zero_then_sign(&mut self, ctx: usize, negative: bool) {
        let count = self.interval(ctx, false) + 1;
        self.low = (self.low << count) + if negative { u64::from(self.range) } else { 0 };
        self.shift(count);
    }

    #[inline(always)]
    fn levels(&mut self, nonzero: &[i32], level: usize, cap: usize) {
        let mut larger = 0;
        for (seen, &v) in nonzero.iter().rev().enumerate() {
            let n = v.unsigned_abs();
            debug_assert!(n != 0);
            let first = level + if larger == 0 { 1 + seen.min(3) } else { 0 };
            if n == 1 {
                self.zero_then_sign(first, v < 0);
                continue;
            }
            self.bin(first, true);
            let ctx = level + 5 + larger.min(cap);
            larger += 1;
            for _ in 2..n.min(15) {
                self.bin(ctx, true);
            }
            if n < 15 {
                self.zero_then_sign(ctx, v < 0);
            } else {
                self.store();
                self.writer.exp(n - 15, 0);
                self.writer.bypass(v < 0);
                self.low = self.writer.s.low;
                self.pending = u32::from(self.writer.s.pending);
            }
        }
    }
}

#[test]
fn compact_scans_match_individual_significance_level_and_sign_bins() {
    let mut actual = State::new(26, true);
    let mut reference = actual.clone();
    let (mut out, mut expected) = (BitWriter::default(), BitWriter::default());
    let mut seed = 41u32;
    for size in [4, 15, 16, 64] {
        for end in 0..size {
            for density in [0, 1, 7, 16] {
                let mut block = [0; 64];
                for (i, v) in block[..=end].iter_mut().enumerate() {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    if i == end || seed >> 28 < density {
                        let magnitude = [1, 1, 2, 3, 14, 15, 16, 127][(seed >> 4) as usize % 8];
                        *v = if seed & 1 == 0 { magnitude } else { -magnitude };
                    }
                }
                let ctx = |i| match size {
                    4 => (149 + i, 210 + i),
                    15 => (152 + i, 213 + i),
                    16 => (134 + i, 195 + i),
                    _ => (279 + SIG[i], last8(i)),
                };
                let (level, cap) = match size {
                    4 => (257, 3),
                    15 => (266, 4),
                    16 => (247, 4),
                    _ => (303, 4),
                };
                let mut writer = reference.writer(&mut expected);
                if size == 64 {
                    actual.writer(&mut out).residual8(&block);
                } else {
                    let count = actual
                        .writer(&mut out)
                        .residual(&block[..size], false, false);
                    assert_eq!(
                        usize::from(count),
                        block.iter().filter(|&&v| v != 0).count()
                    );
                    writer.bin(
                        match size {
                            4 => 97,
                            15 => 101,
                            _ => 93,
                        },
                        true,
                    );
                }
                for (i, &v) in block[..size - 1].iter().take(end + 1).enumerate() {
                    let (sig, last) = ctx(i);
                    writer.bin(sig, v != 0);
                    if v != 0 {
                        writer.bin(last, i == end);
                    }
                }
                let (mut ones, mut larger) = (0usize, 0usize);
                for &v in block.iter().rev().filter(|&&v| v != 0) {
                    let n = v.unsigned_abs();
                    writer.bin(level + if larger == 0 { 1 + ones.min(3) } else { 0 }, n > 1);
                    if n == 1 {
                        ones += 1;
                    } else {
                        for i in 2..=n.min(14) {
                            writer.bin(level + 5 + larger.min(cap), n > i);
                        }
                        if n >= 15 {
                            writer.exp(n - 15, 0);
                        }
                        larger += 1;
                    }
                    writer.bypass(v < 0);
                }
                assert_eq!(actual.models, reference.models);
                assert_eq!(actual.position(&out), reference.position(&expected));
            }
        }
    }
    actual.writer(&mut out).terminate(true);
    reference.writer(&mut expected).terminate(true);
    assert_eq!(out.finish_rbsp(), expected.finish_rbsp());
}

// Table 9-37 and the B column of ctxIdxOffset for mb_type.
#[test]
fn b_intra16_repeats_the_p_suffix_after_the_escape_prefix() {
    let neighbours = [Some(Meta::default()), None];
    for mode in 0..4 {
        for pattern in [0, 15, 16, 31, 32, 47] {
            let mut actual = State::new(30, true);
            let mut reference = actual.clone();
            let (mut a, mut b) = (BitWriter::default(), BitWriter::default());
            actual.writer(&mut a).b_intra16(neighbours, mode, pattern);
            let mut w = reference.writer(&mut b);
            w.b_prefix(neighbours, false);
            for (ctx, bit) in [
                (30, true),
                (31, true),
                (32, true),
                (32, false),
                (32, true),
                (32, true),
            ] {
                w.bin(ctx, bit);
            }
            w.terminate(false);
            w.bin(33, pattern & 15 != 0);
            w.bin(34, pattern >= 16);
            if pattern >= 16 {
                w.bin(34, pattern >= 32);
            }
            w.bin(35, mode & 2 != 0);
            w.bin(35, mode & 1 != 0);
            assert_eq!(actual.models, reference.models);
            assert_eq!(actual.position(&a), reference.position(&b));
        }
    }
}

#[test]
fn transition_preserves_mps_except_for_a_state_zero_miss() {
    for model in 0..128u8 {
        for bit in [false, true] {
            let state = usize::from(model >> 1);
            let hit = u8::from(bit) == model & 1;
            let mut s = State::new(24, true);
            s.models[17] = model;
            s.writer(&mut BitWriter::default()).bin(17, bit);
            assert_eq!(s.models[17] >> 1, tables::NEXT[state][usize::from(hit)]);
            assert_eq!(s.models[17] & 1, (model & 1) ^ u8::from(!hit && state == 0));
        }
    }
}

#[test]
fn skip_price_matches_writer_for_every_interval_and_model() {
    let mut base = State::new(26, true);
    // The next shift can flush bytes that belong to earlier bins.
    base.pending = 31;
    base.cached = Some(0x23);
    base.outstanding = 3;
    let neighbours = [Some(Meta::default()), None];
    for range in 256..=510 {
        for model in 0..128 {
            base.range = range;
            base.models[12] = model;
            let mut state = base.clone();
            let mut w = BitWriter::default();
            let before = state.position(&w);
            state.writer(&mut w).skip(neighbours, true);
            assert_eq!(base.skip_bits(neighbours), state.position(&w) - before);
        }
    }
}

#[test]
fn word_carries_match_an_unbounded_interval_until_termination() {
    // A short stream fits in u128, so this oracle never needs to resolve
    // a carry, suppress a bit, or shift a word out during coding.
    let mut seed = 31u32;
    let mut tails = [false; 32];
    let mut deferred = 0;
    for n in 0..2048 {
        let mut s = State::new((n % 52) as u8, n % 2 == 0);
        let mut actual = BitWriter::default();
        let mut expected = BitWriter::default();
        for _ in 0..2 {
            let start = actual.bit_len();
            let mut low = 0u128;
            let mut range = 510u32;
            let mut shifts = 0;
            for i in 0..n % 96 {
                if shifts >= 101 {
                    break;
                }
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let run = n % 5 == 0 && i < 64;
                let bit = run || seed >> 31 != 0;
                if run || seed & 3 == 0 {
                    low = 2 * low + u128::from(bit) * u128::from(range);
                    shifts += 1;
                    s.writer(&mut actual).bypass(bit);
                } else {
                    let ctx = (seed >> 8) as usize % s.models.len();
                    let model = s.models[ctx];
                    let lps =
                        u32::from(tables::LPS[usize::from(model >> 1)][(range as usize >> 6) & 3]);
                    range -= lps;
                    if model & 1 != u8::from(bit) {
                        low += u128::from(range);
                        range = lps;
                    }
                    while range < 256 {
                        range *= 2;
                        low *= 2;
                        shifts += 1;
                    }
                    if !bit && seed & 4 != 0 {
                        let sign = seed & 8 != 0;
                        low = 2 * low + u128::from(sign) * u128::from(range);
                        shifts += 1;
                        let mut writer = s.writer(&mut actual);
                        let mut run = Run::new(&mut writer);
                        run.zero_then_sign(ctx, sign);
                        run.store();
                    } else if seed & 16 != 0 {
                        let mut writer = s.writer(&mut actual);
                        let mut run = Run::new(&mut writer);
                        run.bin(ctx, bit);
                        run.store();
                    } else {
                        s.writer(&mut actual).bin(ctx, bit);
                    }
                }
                assert_eq!(s.bit_len(&actual), start + shifts);
                assert_eq!(s.range, range);
                deferred = deferred.max(s.outstanding);
            }
            low = (low + u128::from(range - 2)) << 7;
            shifts += 7;
            tails[shifts % 32] = true;
            s.writer(&mut actual).terminate(true);
            for i in (8..=8 + shifts).rev() {
                expected.flag(low & (1 << i) != 0);
            }
            assert_eq!(s.bit_len(&actual), expected.bit_len());
        }
        assert_eq!(actual.finish_rbsp(), expected.finish_rbsp());
    }
    assert!(tails.into_iter().all(|seen| seen));
    assert!(deferred >= 1);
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
        pending |= state.cached.is_some();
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

#[test]
fn long_deferred_runs_resolve_with_and_without_a_carry() {
    for carry in [0, 1] {
        let mut state = State::new(24, true);
        let mut bits = BitWriter::default();
        state.cached = Some(0x1234_5678);
        for _ in 0..6 {
            state.low = u64::from(u32::MAX) << 9;
            state.writer(&mut bits).advance(32);
        }
        assert_eq!(state.outstanding, 6);
        assert_eq!(state.bit_len(&bits), 7 * 32);
        assert_eq!(bits.bit_len(), 0);
        state.low = (u64::from(carry) << 41) | (0xabcd << 9);
        state.writer(&mut bits).advance(32);
        assert_eq!(state.cached, Some(0xabcd));
        assert_eq!(state.outstanding, 0);
        let mut expected = BitWriter::default();
        expected.bits(0x1234_5678 + carry, 32).unwrap();
        for _ in 0..6 {
            expected
                .bits(if carry == 0 { u32::MAX } else { 0 }, 32)
                .unwrap();
        }
        assert_eq!(bits.finish_rbsp(), expected.finish_rbsp());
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
                    bits += state.magnitude_prices::<16>().cost(n);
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
fn skip_bin_price_matches_writer() {
    let skipped = Meta {
        skip: true,
        ..Meta::default()
    };
    let direct = Meta {
        direct: true,
        ..Meta::default()
    };
    let mut base = State::new(37, true);
    base.pending = 31;
    base.cached = Some(0x23);
    base.outstanding = 3;
    for (index, neighbours) in [
        (24, [None, None]),
        (24, [Some(skipped), Some(skipped)]),
        (25, [Some(direct), Some(skipped)]),
        (25, [None, Some(Meta::default())]),
        (26, [Some(direct), Some(Meta::default())]),
    ] {
        for range in 256..=510 {
            for model in 0..128 {
                base.range = range;
                base.models[index] = model;
                let mut state = base.clone();
                let mut w = BitWriter::default();
                let before = state.position(&w);
                state.writer(&mut w).b_skip(neighbours, true);
                assert_eq!(base.b_skip_bits(neighbours), state.position(&w) - before);
            }
        }
    }
}
