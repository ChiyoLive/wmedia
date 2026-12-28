// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! The SILK decoder, ported from libopus 1.6.1's non-ML fixed-point decode path, with its
//! resampler, packet loss concealment, and comfort noise generation.
//! Copyright (c) 2006-2011 Skype Limited.

#[cfg(feature = "opus_dec")]
mod channel;
#[cfg(feature = "opus_dec")]
mod cng;
#[cfg(feature = "opus_dec")]
mod decoder;
#[cfg(feature = "opus_enc")]
pub(super) mod encoder;
pub(super) mod fixed;
mod lpc;
mod nlsf;
mod params;
#[cfg(feature = "opus_dec")]
mod plc;
mod pulses;
mod resampler;
#[cfg(feature = "opus_dec")]
mod stereo;
mod tables;

use super::Error;
use super::range;
#[cfg(feature = "opus_dec")]
pub(super) use decoder::{Control, Decoder};

const MAX_NB_SUBFR: usize = 4;
const MAX_LPC_ORDER: usize = 16;
const LTP_ORDER: usize = 5;
const MAX_FRAMES_PER_PACKET: usize = 3;
/// 20 ms at 16 kHz.
const MAX_FRAME_LENGTH: usize = 320;
/// 5 ms at 16 kHz.
const MAX_SUB_FRAME_LENGTH: usize = 80;
/// 20 ms of long-term prediction history at 16 kHz.
const MAX_LTP_MEM_LENGTH: usize = 320;
/// 20 ms at 48 kHz, the most one call outputs per channel.
const MAX_API_FRAME_LENGTH: usize = 960;

/// SILK's internal sample rate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rate {
    Khz8,
    Khz12,
    Khz16,
}

impl Rate {
    fn khz(self) -> usize {
        match self {
            Self::Khz8 => 8,
            Self::Khz12 => 12,
            Self::Khz16 => 16,
        }
    }

    fn hz(self) -> i32 {
        self.khz() as i32 * 1000
    }
}
