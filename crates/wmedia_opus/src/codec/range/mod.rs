// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! RFC 6716 §4.1 range coder, ported from libopus's celt/ent{code,dec,enc}.c.
//! Copyright (c) 2001-2011 Timothy B. Terriberry and 2008-2009 Xiph.Org Foundation.

mod decoder;
mod encoder;

pub(crate) use decoder::Decoder;
pub(crate) use encoder::{Checkpoint, Encoder};

const SYMBOL_BITS: u32 = u8::BITS;
const CODE_TOP: u32 = 1 << (u32::BITS - 1);
const CODE_BOTTOM: u32 = CODE_TOP >> SYMBOL_BITS;
const CODE_SHIFT: u32 = u32::BITS - SYMBOL_BITS - 1;
const CODE_EXTRA: u32 = (u32::BITS - 2) % SYMBOL_BITS + 1;
const UINT_BITS: u32 = 8;
const MAX_RAW_BITS: u32 = 25;

/// Fractional bit counts are measured in units of one eighth of a bit.
pub(crate) const BIT_RESOLUTION: u32 = 3;

fn ilog(value: u32) -> u32 {
    u32::BITS - value.leading_zeros()
}

fn low_mask(bits: u32) -> u32 {
    (1 << bits) - 1
}

/// The range width and the whole bits accounted for so far.
#[derive(Clone, Copy)]
struct State {
    width: u32,
    whole_bits: u32,
}

impl State {
    fn rescale(&mut self) {
        assert_ne!(self.width, 0, "empty coding interval");
        self.width <<= SYMBOL_BITS;
        self.whole_bits += SYMBOL_BITS;
    }

    fn tell(&self) -> u32 {
        self.whole_bits - ilog(self.width)
    }

    fn tell_frac(&self) -> u32 {
        // libopus's exact transition thresholds at eighth-bit precision.
        const CORRECTION: [u32; 8] = [35733, 38967, 42495, 46340, 50535, 55109, 60097, 65535];
        let log = ilog(self.width);
        let normalized = self.width >> (log - 16);
        let bucket = (normalized >> 12) - 8;
        let fraction = bucket + u32::from(normalized > CORRECTION[bucket as usize]);
        ((self.whole_bits - log) << BIT_RESOLUTION) - fraction
    }
}
