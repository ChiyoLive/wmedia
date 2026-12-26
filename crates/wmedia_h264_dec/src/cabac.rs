//! Binary arithmetic decoding and the binarizations of clause 9.3 for
//! progressive 4:2:0 slices.
use crate::{
    macroblock::{BlockKind, MbType, Near, SubType},
    slice::Entropy,
};
use wmedia_h264::{
    Error, SliceKind,
    cabac::{LAST_8X8, LPS, SIGNIFICANT_8X8, TRANSITION, models},
};

// Keep all four LPS sizes in the context with the state and MPS. The
// transition then loads the sizes for the next time the context is used.
#[derive(Clone, Copy)]
struct Model(u64);

impl Model {
    const fn new(index: u8) -> Self {
        let sizes = u32::from_le_bytes(LPS[(index >> 1) as usize]);
        Self((index as u64) << 32 | sizes as u64)
    }
}

const NEXT: [[Model; 2]; 128] = {
    let mut rows = [[Model(0); 2]; 128];
    let mut i = 0;
    while i < rows.len() {
        let t = TRANSITION[i];
        rows[i] = [Model::new(t[i & 1]), Model::new(t[1 ^ (i & 1)])];
        i += 1;
    }
    rows
};

#[cfg(target_arch = "x86_64")]
const NORMALIZE: [u8; 512] = {
    let mut shifts = [0; 512];
    let mut range = 1;
    while range < shifts.len() {
        shifts[range] = ((range as u32).leading_zeros() - 23) as u8;
        range += 1;
    }
    shifts
};

/// Arithmetic decoder. Long loops work on a copy, which stays in registers.
#[derive(Clone, Copy)]
struct Engine {
    position: usize,
    // codIOffset, followed by `spare` bits that were read ahead. Spare bits
    // are never negative between two calls.
    value: u64,
    spare: i32,
    range: u32,
}

impl Engine {
    fn new(data: &[u8], position: usize) -> Self {
        let mut engine = Self {
            position,
            value: 0,
            spare: -9,
            range: 510,
        };
        engine.refill(data);
        engine
    }

    // Append 32 bits. Zeros follow the end of the data.
    #[inline(always)]
    fn refill(&mut self, data: &[u8]) {
        let rest = data.get(self.position..);
        let next = match rest.and_then(|d| d.first_chunk::<4>()) {
            Some(bytes) => u32::from_be_bytes(*bytes),
            None => tail(data, self.position),
        };
        self.position += 4;
        self.value = self.value << 32 | u64::from(next);
        self.spare += 32;
    }

    // Bits consumed so far, as if they were read one by one.
    fn consumed(&self) -> usize {
        8 * self.position - self.spare as usize
    }

    #[inline(always)]
    fn bin(&mut self, data: &[u8], model: &mut Model) -> bool {
        let index = (model.0 >> 32) as usize & 127;
        // Load all four probabilities independently of the previous bin's
        // range. Bits 6 and 7 choose the byte once that range is available.
        let table = model.0 as u32;
        let lps = (table >> (self.range >> 3 & 24)) & 255;
        let mps_range = self.range - lps;
        let split = u64::from(mps_range) << self.spare;
        let miss = self.value >= split;
        // Both outcomes are equally common in many contexts.
        let (range, value) = if miss {
            (lps, self.value - split)
        } else {
            (mps_range, self.value)
        };
        let bit = (index & 1) ^ usize::from(miss);
        *model = NEXT[index][usize::from(miss)];
        #[cfg(target_arch = "x86_64")]
        let shift = u32::from(NORMALIZE[range as usize & 511]);
        #[cfg(not(target_arch = "x86_64"))]
        let shift = range.leading_zeros() - 23;
        self.range = range << shift;
        self.value = value;
        self.spare -= shift as i32;
        if self.spare < 0 {
            self.refill(data);
        }
        bit != 0
    }

    #[inline(always)]
    fn bypass(&mut self, data: &[u8]) -> bool {
        self.spare -= 1;
        if self.spare < 0 {
            self.refill(data);
        }
        let split = u64::from(self.range) << self.spare;
        let bit = self.value >= split;
        self.value -= if bit { split } else { 0 };
        bit
    }

    // Exp-Golomb suffix of order `k`. Longer codes than 8-bit video can have
    // end the slice.
    #[inline(never)]
    fn golomb(mut self, data: &[u8], mut k: u32) -> Result<(Self, u32), Error> {
        let mut value = 0;
        while self.bypass(data) {
            value += 1 << k;
            k += 1;
            if k > 20 {
                return Err(Error::Range);
            }
        }
        while k > 0 {
            k -= 1;
            value += u32::from(self.bypass(data)) << k;
        }
        Ok((self, value))
    }
}

#[cold]
#[inline(never)]
fn tail(data: &[u8], position: usize) -> u32 {
    let byte = |i| data.get(position + i).copied().unwrap_or(0);
    u32::from_be_bytes([byte(0), byte(1), byte(2), byte(3)])
}

/// Decoder without its data.
pub(crate) struct State {
    engine: Engine,
    models: [Model; 512],
}

impl State {
    /// `init` is cabac_init_idc, or `None` in I slices.
    pub fn new(data: &[u8], init: Option<u8>, qp: u8) -> Box<Self> {
        let mut all = [Model::new(0); 512];
        for (model, index) in all.iter_mut().zip(models(init, qp)) {
            *model = Model::new(index);
        }
        Box::new(Self {
            engine: Engine::new(data, 0),
            models: all,
        })
    }

    /// Contexts live for the whole slice. Only the arithmetic registers
    /// need saving when a row finishes or the job pauses.
    pub fn read<T>(&mut self, data: &[u8], f: impl FnOnce(&mut Cabac<'_>) -> T) -> T {
        let mut decoder = Cabac {
            data,
            engine: self.engine,
            models: &mut self.models,
        };
        let ret = f(&mut decoder);
        self.engine = decoder.engine;
        ret
    }
}

pub(crate) struct Cabac<'a> {
    data: &'a [u8],
    engine: Engine,
    models: &'a mut [Model; 512],
}

impl Cabac<'_> {
    #[inline(always)]
    fn bin(&mut self, context: usize) -> bool {
        self.engine.bin(self.data, &mut self.models[context & 511])
    }

    #[inline]
    fn bypass(&mut self) -> bool {
        self.engine.bypass(self.data)
    }

    #[inline]
    fn terminate(&mut self) -> bool {
        let engine = &mut self.engine;
        engine.range -= 2;
        if engine.value >= u64::from(engine.range) << engine.spare {
            return true;
        }
        if engine.range < 256 {
            engine.range <<= 1;
            engine.spare -= 1;
            if engine.spare < 0 {
                engine.refill(self.data);
            }
        }
        false
    }

    // Suffix of I macroblock types after the first bin. `base` is the context
    // of the first bin behind the terminating one. The others follow with
    // different steps in I slices and in the rest.
    fn intra_type(&mut self, contexts: [usize; 5]) -> MbType {
        if self.terminate() {
            return MbType::Pcm;
        }
        let [luma, chroma, more, high, low] = contexts;
        let luma = if self.bin(luma) { 15 } else { 0 };
        let mut pattern = luma;
        if self.bin(chroma) {
            pattern |= if self.bin(more) { 32 } else { 16 };
        }
        let mode = 2 * u8::from(self.bin(high)) + u8::from(self.bin(low));
        MbType::Intra16 { mode, pattern }
    }

    fn inner_intra(&mut self, base: usize) -> MbType {
        if self.bin(base) {
            self.intra_type([base + 1, base + 2, base + 2, base + 3, base + 3])
        } else {
            MbType::IntraNxN
        }
    }

    // Levels of a block whose significance flags use one context per
    // position. `N` includes the last coefficient, which has no flags.
    #[inline(always)]
    fn coefficients<const N: usize>(
        &mut self,
        [significant, last, level]: [usize; 3],
        flags: impl Fn(usize) -> (usize, usize),
        larger_limit: usize,
        mut place: impl FnMut(usize, i32),
    ) -> Result<u8, Error> {
        let data = self.data;
        let models = &mut *self.models;
        let mut engine = self.engine;
        let mut positions = [0u8; 64];
        let mut count = 0;
        let mut i = 0;
        loop {
            if i == N - 1 {
                positions[count & 63] = i as u8;
                count += 1;
                break;
            }
            let (s, l) = flags(i);
            if engine.bin(data, &mut models[(significant + s) & 511]) {
                positions[count & 63] = i as u8;
                count += 1;
                if engine.bin(data, &mut models[(last + l) & 511]) {
                    break;
                }
            }
            i += 1;
        }
        let (mut ones, mut larger) = (0, 0);
        for &position in positions[..count.min(64)].iter().rev() {
            let first = if larger > 0 { 0 } else { (ones + 1).min(4) };
            let mut magnitude = 1;
            if engine.bin(data, &mut models[(level + first) & 511]) {
                let context = level + 5 + larger.min(larger_limit);
                magnitude = 2;
                while magnitude < 15 && engine.bin(data, &mut models[(context) & 511]) {
                    magnitude += 1;
                }
                if magnitude == 15 {
                    let suffix;
                    (engine, suffix) = engine.golomb(data, 0)?;
                    magnitude += suffix as i32;
                }
                larger += 1;
            } else {
                ones += 1;
            }
            let value = if engine.bypass(data) {
                -magnitude
            } else {
                magnitude
            };
            place(position.into(), value);
        }
        self.engine = engine;
        Ok(count as u8)
    }
}

impl Entropy for Cabac<'_> {
    const CABAC: bool = true;

    fn skip(&mut self, near: &Near, kind: SliceKind) -> Result<bool, Error> {
        let context = near.count(|e| !e.skip);
        Ok(self.bin(if kind == SliceKind::B { 24 } else { 11 } + context))
    }

    fn mb_type(&mut self, near: &Near, kind: SliceKind) -> Result<MbType, Error> {
        Ok(match kind {
            SliceKind::I => {
                let context = near.count(|e| !e.intra_nxn);
                if self.bin(3 + context) {
                    self.intra_type([6, 7, 8, 9, 10])
                } else {
                    MbType::IntraNxN
                }
            }
            SliceKind::P => {
                if self.bin(14) {
                    self.inner_intra(17)
                } else if self.bin(15) {
                    MbType::Inter(if self.bin(17) { 1 } else { 2 })
                } else {
                    MbType::Inter(if self.bin(16) { 3 } else { 0 })
                }
            }
            SliceKind::B => {
                let context = near.count(|e| !e.direct);
                if !self.bin(27 + context) {
                    return Ok(MbType::Inter(0));
                }
                if !self.bin(30) {
                    return Ok(MbType::Inter(1 + u8::from(self.bin(32))));
                }
                let mut code = u8::from(self.bin(31));
                for _ in 0..3 {
                    code = code << 1 | u8::from(self.bin(32));
                }
                match code {
                    0..=7 => MbType::Inter(code + 3),
                    13 => self.inner_intra(32),
                    14 => MbType::Inter(11),
                    15 => MbType::Inter(22),
                    _ => MbType::Inter((code << 1 | u8::from(self.bin(32))) - 4),
                }
            }
        })
    }

    fn sub_type(&mut self, kind: SliceKind) -> Result<SubType, Error> {
        if kind == SliceKind::P {
            let code = if self.bin(21) {
                0
            } else if !self.bin(22) {
                1
            } else if self.bin(23) {
                2
            } else {
                3
            };
            return SubType::p(code);
        }
        let code = if !self.bin(36) {
            0
        } else if !self.bin(37) {
            1 + u8::from(self.bin(39))
        } else {
            let mut code = 3;
            if self.bin(38) {
                if self.bin(39) {
                    return SubType::b(11 + u8::from(self.bin(39)));
                }
                code = 7;
            }
            code += 2 * u8::from(self.bin(39));
            code + u8::from(self.bin(39))
        };
        SubType::b(code)
    }

    fn transform_8x8(&mut self, near: &Near) -> Result<bool, Error> {
        let context = near.count(|e| e.transform_8x8);
        Ok(self.bin(276 + context))
    }

    fn intra_mode(&mut self) -> Result<Option<u8>, Error> {
        if self.bin(68) {
            return Ok(None);
        }
        let mut mode = 0;
        for i in 0..3 {
            mode |= u8::from(self.bin(69)) << i;
        }
        Ok(Some(mode))
    }

    fn chroma_mode(&mut self, near: &Near) -> Result<u8, Error> {
        let context = near.count(|e| e.chroma_mode);
        let mut mode = 0;
        if self.bin(64 + context) {
            mode = 1;
            while mode < 3 && self.bin(67) {
                mode += 1;
            }
        }
        Ok(mode)
    }

    fn reference(&mut self, _active: u8, larger: [bool; 2]) -> Result<u8, Error> {
        let mut context = 54 + usize::from(larger[0]) + 2 * usize::from(larger[1]);
        let mut index = 0;
        while self.bin(context) {
            index += 1;
            context = if index == 1 { 58 } else { 59 };
            if index > 31 {
                return Err(Error::Range);
            }
        }
        Ok(index)
    }

    fn vector(&mut self, sums: [u8; 2]) -> Result<[i16; 2], Error> {
        let mut vector = [0; 2];
        for (i, (out, sum)) in vector.iter_mut().zip(sums).enumerate() {
            let base = 40 + 7 * i;
            let first = usize::from(sum > 2) + usize::from(sum > 32);
            if !self.bin(base + first) {
                continue;
            }
            let mut magnitude = 1;
            let mut context = base + 3;
            while magnitude < 9 && self.bin(context) {
                magnitude += 1;
                if context < base + 6 {
                    context += 1;
                }
            }
            if magnitude == 9 {
                let suffix;
                (self.engine, suffix) = self.engine.golomb(self.data, 3)?;
                magnitude += suffix as i32;
            }
            *out = if self.bypass() { -magnitude } else { magnitude } as i16;
        }
        Ok(vector)
    }

    fn pattern(&mut self, near: &Near, _intra: bool) -> Result<u8, Error> {
        // Neighbours outside the slice count as fully coded.
        let [left, top] = near.edges().map(|e| e.map_or(15, |e| e.pattern));
        let mut pattern = 0u8;
        for block in 0..4 {
            let bit = |mask: u8, bit: u8| usize::from(mask >> bit & 1 == 0);
            let a = match block {
                0 => bit(left, 1),
                1 => bit(pattern, 0),
                2 => bit(left, 3),
                _ => bit(pattern, 2),
            };
            let b = match block {
                0 => bit(top, 2),
                1 => bit(top, 3),
                _ => bit(pattern, block - 2),
            };
            pattern |= u8::from(self.bin(73 + a + 2 * b)) << block;
        }
        let context = |least| near.weighted(|e| e.pattern >> 4 >= least);
        if self.bin(77 + context(1)) {
            pattern |= if self.bin(81 + context(2)) { 32 } else { 16 };
        }
        Ok(pattern)
    }

    fn qp_delta(&mut self, previous: bool) -> Result<i32, Error> {
        if !self.bin(60 + usize::from(previous)) {
            return Ok(0);
        }
        let mut code = 1;
        let mut context = 62;
        while self.bin(context) {
            context = 63;
            code += 1;
            if code > 52 {
                return Err(Error::Range);
            }
        }
        Ok(if code & 1 == 0 {
            -(code / 2)
        } else {
            (code + 1) / 2
        })
    }

    #[inline]
    fn block(
        &mut self,
        kind: BlockKind,
        near: [Option<u8>; 2],
        intra: bool,
        place: impl FnMut(usize, i32),
    ) -> Result<u8, Error> {
        let coded = near.map(|n| usize::from(n.map_or(intra, |n| n != 0)));
        let index = kind as usize;
        if !self.bin(85 + 4 * index + coded[0] + 2 * coded[1]) {
            return Ok(0);
        }
        let offset = [0, 15, 29, 44, 47][index];
        // Chroma DC has one level context less than the others.
        let level = 227 + 10 * index - usize::from(kind == BlockKind::ChromaAc);
        let contexts = [105 + offset, 166 + offset, level];
        match kind {
            BlockKind::Dc16 | BlockKind::Luma => {
                self.coefficients::<16>(contexts, |i| (i, i), 4, place)
            }
            BlockKind::Ac16 | BlockKind::ChromaAc => {
                self.coefficients::<15>(contexts, |i| (i, i), 4, place)
            }
            BlockKind::ChromaDc => self.coefficients::<4>(contexts, |i| (i, i), 3, place),
        }
    }

    #[inline]
    fn block_8x8(
        &mut self,
        _near: impl FnMut(usize, [u8; 4]) -> [Option<u8>; 2],
        place: impl FnMut(usize, i32),
    ) -> Result<[u8; 4], Error> {
        let flags = |i: usize| {
            let i = i.min(62);
            (SIGNIFICANT_8X8[i].into(), LAST_8X8[i].into())
        };
        self.coefficients::<64>([279, 294, 303], flags, 4, place)?;
        Ok([1; 4])
    }

    fn pcm(&mut self) -> Result<&[u8], Error> {
        let start = self.engine.consumed().div_ceil(8);
        let data = self.data;
        let samples = data.get(start..start + 384).ok_or(Error::Truncated)?;
        self.engine = Engine::new(data, start + 384);
        Ok(samples)
    }

    fn end(&mut self) -> Result<bool, Error> {
        let end = self.terminate();
        if self.engine.consumed() > 8 * self.data.len() {
            return Err(Error::Truncated);
        }
        Ok(end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Compare the buffered decoder with clause 9.3, one bit at a time.
    // Different end positions exercise every partial refill and zero fill.
    #[test]
    fn arithmetic_matches_bit_at_a_time() {
        let data: [u8; 71] = std::array::from_fn(|i| (i * 173 + i * i + 29) as u8);
        for len in 0..=data.len() {
            let data = &data[..len];
            let mut n = 0;
            let read =
                |at: usize| u32::from(data.get(at / 8).copied().unwrap_or(0) >> (7 - at % 8) & 1);
            let (mut offset, mut range) = (0, 510u32);
            for _ in 0..9 {
                offset = 2 * offset + read(n);
                n += 1;
            }
            let mut decoder = Engine::new(data, 0);
            for i in 0..700 {
                if i % 7 == 0 {
                    offset = 2 * offset + read(n);
                    n += 1;
                    let bit = offset >= range;
                    if bit {
                        offset -= range;
                    }
                    assert_eq!(decoder.bypass(data), bit);
                } else {
                    let state = (i * 59 + len * 13) % 128;
                    let mut model = Model::new(state as u8);
                    let lps = u32::from(LPS[state / 2][(range / 64 - 4) as usize]);
                    range -= lps;
                    let mut bit = state & 1;
                    if offset >= range {
                        bit ^= 1;
                        offset -= range;
                        range = lps;
                    }
                    while range < 256 {
                        range *= 2;
                        offset = 2 * offset + read(n);
                        n += 1;
                    }
                    assert_eq!(decoder.bin(data, &mut model), bit != 0);
                    assert_eq!(model.0, Model::new(TRANSITION[state][bit]).0);
                }
                assert_eq!(decoder.range, range);
                assert_eq!(decoder.consumed(), n);
                assert_eq!(decoder.value >> decoder.spare, u64::from(offset));
            }
        }
    }
}
