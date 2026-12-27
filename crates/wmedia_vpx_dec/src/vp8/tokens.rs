//! Coefficients (RFC 6386, section 13).
use super::header::Steps;
use crate::bits::Bits;

/// Which blocks next to the current macroblock have coefficients: four of
/// luma, two of each chroma plane and the second one of luma.
#[derive(Clone, Copy, Default)]
pub(crate) struct Context([u8; 9]);

impl Context {
    /// Leave a macroblock without coefficients behind.
    pub fn clear(&mut self, has_blocks: bool) {
        let second = self.0[8];
        *self = Self::default();
        if has_blocks {
            self.0[8] = second;
        }
    }
}

/// Coefficients of a macroblock, already scaled.
pub(crate) struct Coefficients {
    /// Blocks of luma, of both chroma planes and the second one of luma.
    pub blocks: [[i16; 16]; 25],
    /// Blocks with more than a DC coefficient.
    pub rich: u32,
}

type Contexts = [[[u8; 11]; 3]; 8];

const BANDS: [u8; 17] = [0, 1, 2, 3, 6, 4, 5, 6, 6, 6, 6, 6, 6, 6, 6, 7, 0];
const ZIGZAG: [u8; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];

const LARGE: [&[u8]; 4] = [
    &[173, 148, 140],
    &[176, 155, 140, 135],
    &[180, 157, 141, 134, 130],
    &[254, 254, 243, 230, 196, 177, 153, 140, 133, 130, 129],
];

// Returns the position behind the last coefficient, or 0 without any.
#[inline(always)]
fn block(
    bits: &mut Bits<'_>,
    contexts: &Contexts,
    context: u8,
    first: usize,
    steps: [i16; 2],
    out: &mut [i16; 16],
) -> usize {
    let at = |n: usize, context: usize| &contexts[usize::from(BANDS[n] & 7)][context];
    let mut p = at(first, usize::from(context.min(2)));
    if !bits.read(p[0]) {
        return 0;
    }
    for n in first..16 {
        if !bits.read(p[1]) {
            p = at(n + 1, 0);
            continue;
        }
        let next;
        let v = if !bits.read(p[2]) {
            next = 1;
            1
        } else {
            next = 2;
            large(bits, p)
        };
        let v = if bits.bit() { -v } else { v };
        let step = i32::from(steps[usize::from(n > 0)]);
        out[usize::from(ZIGZAG[n])] = (v * step) as i16;
        p = at(n + 1, next);
        if n == 15 || !bits.read(p[0]) {
            return n + 1;
        }
    }
    16
}

#[inline(always)]
fn large(bits: &mut Bits<'_>, p: &[u8; 11]) -> i32 {
    if !bits.read(p[3]) {
        if !bits.read(p[4]) {
            return 2;
        }
        return 3 + i32::from(bits.read(p[5]));
    }
    if !bits.read(p[6]) {
        if !bits.read(p[7]) {
            return 5 + i32::from(bits.read(159));
        }
        let high = i32::from(bits.read(165));
        return 7 + 2 * high + i32::from(bits.read(145));
    }
    let high = usize::from(bits.read(p[8]));
    let kind = 2 * high + usize::from(bits.read(p[9 + high]));
    let extra = LARGE[kind]
        .iter()
        .fold(0, |v, &p| 2 * v + i32::from(bits.read(p)));
    3 + (8 << kind) + extra
}

/// Read the coefficients of a macroblock. The old ones have to be zero.
/// Returns whether there are any.
pub(crate) fn read(
    bits: &mut Bits<'_>,
    contexts: &[Contexts; 4],
    has_blocks: bool,
    [Context(above), Context(left)]: [&mut Context; 2],
    steps: &Steps,
    out: &mut Coefficients,
) -> bool {
    out.rich = 0;
    let mut any = false;
    let (mut kind, mut first) = (3, 0);
    if !has_blocks {
        let end = block(
            bits,
            &contexts[1],
            above[8] + left[8],
            0,
            steps.second,
            &mut out.blocks[24],
        );
        any = end > 0;
        (above[8], left[8]) = (any.into(), any.into());
        out.rich = u32::from(end > 1) << 24;
        (kind, first) = (0, 1);
    }
    let mut read = |i: usize, kind: usize, first, steps, x: usize, y: usize| {
        let context = above[x] + left[y];
        let mut local = bits.local();
        let end = block(
            &mut local,
            &contexts[kind],
            context,
            first,
            steps,
            &mut out.blocks[i],
        );
        *bits = local;
        (above[x], left[y]) = (u8::from(end > 0), u8::from(end > 0));
        any |= end > 0;
        out.rich |= u32::from(end > 1) << i;
    };
    for i in 0..16 {
        read(i, kind, first, steps.luma, i % 4, i / 4);
    }
    for i in 0..8 {
        let plane = 4 + i / 4 * 2;
        read(16 + i, 2, 0, steps.chroma, plane + i % 2, plane + i / 2 % 2);
    }
    any
}
