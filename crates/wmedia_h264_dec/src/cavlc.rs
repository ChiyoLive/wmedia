//! Macroblock elements with Exp-Golomb and CAVLC codes (clauses 9.1 and 9.2).
use crate::{
    macroblock::{BlockKind, MbType, Near, SubType},
    slice::Entropy,
};
use wmedia_h264::{
    Error, SliceKind,
    bits::BitReader,
    cavlc::{Levels, read_inter_pattern, read_intra_pattern, read_residual},
};

pub(crate) struct Cavlc<'a> {
    bits: BitReader<'a>,
    // Skipped macroblocks left in the current run. `None` before the next run.
    run: Option<u32>,
    levels: Levels,
}

/// Position of the reader.
pub(crate) struct State {
    bits: usize,
    run: Option<u32>,
}

impl State {
    /// Before the first macroblock, `bits` from the start of the data.
    pub fn new(bits: usize) -> Self {
        Self { bits, run: None }
    }
}

impl<'a> Cavlc<'a> {
    /// `bits` is at the start of the data.
    pub fn resume(mut bits: BitReader<'a>, state: &State) -> Result<Self, Error> {
        bits.skip(state.bits)?;
        Ok(Self {
            bits,
            run: state.run,
            levels: Levels::default(),
        })
    }

    pub fn suspend(self) -> State {
        State {
            bits: self.bits.position(),
            run: self.run,
        }
    }

    fn small(&mut self, limit: u32) -> Result<u8, Error> {
        let value = self.bits.ue()?;
        if value > limit {
            return Err(Error::Range);
        }
        Ok(value as u8)
    }
}

// Clause 9.2.1.
fn expected([left, top]: [Option<u8>; 2]) -> u8 {
    match (left, top) {
        (Some(a), Some(b)) => (a + b).div_ceil(2),
        (Some(n), None) | (None, Some(n)) => n,
        (None, None) => 0,
    }
}

impl Entropy for Cavlc<'_> {
    const CABAC: bool = false;

    fn skip(&mut self, _near: &Near, _kind: SliceKind) -> Result<bool, Error> {
        let run = match self.run {
            Some(run) => run,
            None => self.bits.ue()?,
        };
        self.run = run.checked_sub(1);
        Ok(run > 0)
    }

    fn mb_type(&mut self, _near: &Near, kind: SliceKind) -> Result<MbType, Error> {
        let inter = match kind {
            SliceKind::I => 0,
            SliceKind::P => 5,
            SliceKind::B => 23,
        };
        let code = self.small(inter + 25)?;
        Ok(match code.checked_sub(inter as u8) {
            None => MbType::Inter(code),
            Some(0) => MbType::IntraNxN,
            Some(25) => MbType::Pcm,
            Some(code) => {
                let code = code - 1;
                MbType::Intra16 {
                    mode: code % 4,
                    pattern: (code / 4 % 3) << 4 | if code >= 12 { 15 } else { 0 },
                }
            }
        })
    }

    fn sub_type(&mut self, kind: SliceKind) -> Result<SubType, Error> {
        let code = self.small(12)?;
        if kind == SliceKind::P {
            SubType::p(code)
        } else {
            SubType::b(code)
        }
    }

    fn transform_8x8(&mut self, _near: &Near) -> Result<bool, Error> {
        self.bits.flag()
    }

    fn intra_mode(&mut self) -> Result<Option<u8>, Error> {
        Ok(if self.bits.flag()? {
            None
        } else {
            Some(self.bits.bits(3)? as u8)
        })
    }

    fn chroma_mode(&mut self, _near: &Near) -> Result<u8, Error> {
        self.small(3)
    }

    fn reference(&mut self, active: u8, _larger: [bool; 2]) -> Result<u8, Error> {
        if active == 2 {
            return Ok(u8::from(!self.bits.flag()?));
        }
        self.small(31)
    }

    fn vector(&mut self, _sums: [u8; 2]) -> Result<[i16; 2], Error> {
        // Longer vectors than any level allows wrap around like valid ones.
        Ok([self.bits.se()? as i16, self.bits.se()? as i16])
    }

    fn pattern(&mut self, _near: &Near, intra: bool) -> Result<u8, Error> {
        if intra {
            read_intra_pattern(&mut self.bits)
        } else {
            read_inter_pattern(&mut self.bits)
        }
    }

    fn qp_delta(&mut self, _previous: bool) -> Result<i32, Error> {
        self.bits.se()
    }

    #[inline]
    fn block(
        &mut self,
        kind: BlockKind,
        near: [Option<u8>; 2],
        _intra: bool,
        mut place: impl FnMut(usize, i32),
    ) -> Result<u8, Error> {
        let size = match kind {
            BlockKind::Dc16 | BlockKind::Luma => 16,
            BlockKind::Ac16 | BlockKind::ChromaAc => 15,
            BlockKind::ChromaDc => 4,
        };
        let levels = &mut self.levels;
        let total = read_residual(&mut self.bits, size, expected(near), levels)?;
        let count = usize::from(total).min(16);
        for (&position, &level) in levels.position[..count].iter().zip(&levels.level) {
            place(position.into(), level);
        }
        Ok(total)
    }

    #[inline]
    fn block_8x8(
        &mut self,
        mut near: impl FnMut(usize, [u8; 4]) -> [Option<u8>; 2],
        mut place: impl FnMut(usize, i32),
    ) -> Result<[u8; 4], Error> {
        let mut counts = [0; 4];
        for i in 0..4 {
            let near = near(i, counts);
            counts[i] = self.block(BlockKind::Luma, near, false, |position, level| {
                place(4 * position + i, level);
            })?;
        }
        Ok(counts)
    }

    fn pcm(&mut self) -> Result<&[u8], Error> {
        self.bits.align_zero()?;
        self.bits.take(384)
    }

    fn end(&mut self) -> Result<bool, Error> {
        Ok(self.run.is_none_or(|run| run == 0) && !self.bits.more_data())
    }
}
