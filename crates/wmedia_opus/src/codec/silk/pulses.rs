// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! Excitation pulse decoding, from silk/decode_pulses.c, shell_coder.c, and code_signs.c.
//! Copyright (c) 2006-2011 Skype Limited.

use super::MAX_FRAME_LENGTH;
use super::channel::SignalType;
use super::range;
use super::tables::*;

pub(super) const SHELL_CODEC_FRAME_LENGTH: usize = 16;
pub(super) const MAX_NB_SHELL_BLOCKS: usize = MAX_FRAME_LENGTH / SHELL_CODEC_FRAME_LENGTH;
pub(super) const N_RATE_LEVELS: usize = 10;
pub(super) const SILK_MAX_PULSES: usize = 16;

/// Decode a frame's signed pulses into `pulses`, in blocks of 16 covering `frame_length`.
pub(super) fn decode(
    range: &mut range::Decoder<'_>,
    pulses: &mut [i16; MAX_FRAME_LENGTH],
    signal_type: SignalType,
    quant_offset_type: usize,
    frame_length: usize,
) {
    let rate_level = range.icdf(&RATE_LEVELS_ICDF[signal_type.voiced_index()], 8);
    // 10 ms at 12 kHz is 7.5 blocks, rounded up.
    let blocks = frame_length.div_ceil(SHELL_CODEC_FRAME_LENGTH);

    // The pulse count of each block, with an escape to code low bits separately.
    let mut sums = [0usize; MAX_NB_SHELL_BLOCKS];
    let mut lshifts = [0usize; MAX_NB_SHELL_BLOCKS];
    for (sum, lshift) in sums.iter_mut().zip(&mut lshifts).take(blocks) {
        *sum = range.icdf(&PULSES_PER_BLOCK_ICDF[rate_level], 8);
        while *sum == SILK_MAX_PULSES + 1 {
            *lshift += 1;
            // After 10 low bits, the shifted table no longer allows the escape.
            let skip = usize::from(*lshift == 10);
            *sum = range.icdf(&PULSES_PER_BLOCK_ICDF[N_RATE_LEVELS - 1][skip..], 8);
        }
    }

    for (block, &sum) in pulses
        .as_chunks_mut::<SHELL_CODEC_FRAME_LENGTH>()
        .0
        .iter_mut()
        .zip(&sums)
        .take(blocks)
    {
        if sum > 0 {
            shell_decode(block, range, sum);
        } else {
            block.fill(0);
        }
    }

    // Low bits.
    for ((block, sum), &lshift) in pulses
        .as_chunks_mut::<SHELL_CODEC_FRAME_LENGTH>()
        .0
        .iter_mut()
        .zip(&mut sums)
        .zip(&lshifts)
        .take(blocks)
    {
        if lshift == 0 {
            continue;
        }
        for pulse in block.iter_mut() {
            let mut abs = i32::from(*pulse);
            for _ in 0..lshift {
                abs = (abs << 1) + range.icdf(&LSB_ICDF, 8) as i32;
            }
            *pulse = abs as i16;
        }
        // Mark the block nonzero for sign decoding.
        *sum |= lshift << 5;
    }

    decode_signs(
        range,
        pulses,
        frame_length,
        signal_type,
        quant_offset_type,
        &sums,
    );
}

/// Split `total` pulses between two halves.
fn decode_split(range: &mut range::Decoder<'_>, total: i16, table: &[u8]) -> (i16, i16) {
    if total > 0 {
        let offset = usize::from(SHELL_CODE_TABLE_OFFSETS[total as usize]);
        let first = range.icdf(&table[offset..], 8) as i16;
        (first, total - first)
    } else {
        (0, 0)
    }
}

/// Decode one block of 16 nonnegative pulse amplitudes summing to `total`, as a binary tree.
fn shell_decode(pulses0: &mut [i16], range: &mut range::Decoder<'_>, total: usize) {
    let mut pulses3 = [0i16; 2];
    let mut pulses2 = [0i16; 4];
    let mut pulses1 = [0i16; 8];
    let split =
        |range: &mut range::Decoder<'_>, out: &mut [i16], at: usize, total: i16, table: &[u8]| {
            (out[at], out[at + 1]) = decode_split(range, total, table);
        };
    split(range, &mut pulses3, 0, total as i16, &SHELL_CODE_TABLE3);
    split(range, &mut pulses2, 0, pulses3[0], &SHELL_CODE_TABLE2);
    split(range, &mut pulses1, 0, pulses2[0], &SHELL_CODE_TABLE1);
    split(range, pulses0, 0, pulses1[0], &SHELL_CODE_TABLE0);
    split(range, pulses0, 2, pulses1[1], &SHELL_CODE_TABLE0);
    split(range, &mut pulses1, 2, pulses2[1], &SHELL_CODE_TABLE1);
    split(range, pulses0, 4, pulses1[2], &SHELL_CODE_TABLE0);
    split(range, pulses0, 6, pulses1[3], &SHELL_CODE_TABLE0);
    split(range, &mut pulses2, 2, pulses3[1], &SHELL_CODE_TABLE2);
    split(range, &mut pulses1, 4, pulses2[2], &SHELL_CODE_TABLE1);
    split(range, pulses0, 8, pulses1[4], &SHELL_CODE_TABLE0);
    split(range, pulses0, 10, pulses1[5], &SHELL_CODE_TABLE0);
    split(range, &mut pulses1, 6, pulses2[3], &SHELL_CODE_TABLE1);
    split(range, pulses0, 12, pulses1[6], &SHELL_CODE_TABLE0);
    split(range, pulses0, 14, pulses1[7], &SHELL_CODE_TABLE0);
}

/// Decode the sign of each nonzero pulse.
fn decode_signs(
    range: &mut range::Decoder<'_>,
    pulses: &mut [i16],
    frame_length: usize,
    signal_type: SignalType,
    quant_offset_type: usize,
    sums: &[usize; MAX_NB_SHELL_BLOCKS],
) {
    let signs = &SIGN_ICDF[7 * (quant_offset_type + ((signal_type as usize) << 1))..];
    let blocks = (frame_length + SHELL_CODEC_FRAME_LENGTH / 2) >> 4;
    for (block, &sum) in pulses
        .as_chunks_mut::<SHELL_CODEC_FRAME_LENGTH>()
        .0
        .iter_mut()
        .zip(sums)
        .take(blocks)
    {
        if sum == 0 {
            continue;
        }
        let icdf = [signs[(sum & 0x1f).min(6)], 0];
        for pulse in block.iter_mut().filter(|pulse| **pulse > 0) {
            *pulse *= (range.icdf(&icdf, 8) as i16) * 2 - 1;
        }
    }
}
