// Its examples need these features, so other builds do not test them.
#![cfg_attr(
    any(not(doctest), all(feature = "opus_enc", feature = "opus_dec")),
    doc = include_str!("../README.md")
)]
#![forbid(unsafe_code)]

#[cfg(any(feature = "opus_enc", feature = "opus_dec"))]
mod codec;
#[cfg(feature = "opus_enc")]
mod config;
#[cfg(feature = "opus_dec")]
mod decoder;
#[cfg(feature = "opus_enc")]
mod encoder;
mod packet;

#[cfg(feature = "opus_enc")]
pub use config::{
    Application, BitrateMode, ChannelMode, Fec, FrameDuration, OpusEncoderConfig, Signal,
};
#[cfg(feature = "opus_dec")]
pub use decoder::{DecodeSource, OpusDecoder};
#[cfg(feature = "opus_enc")]
pub use encoder::{OpusEncoder, PRIMING};
pub use packet::{Bandwidth, OpusPacket};

use std::num::NonZeroU32;
use wmedia_core::{Audio, Bytes, Codec, CodecId, FramingId};

/// Every Opus stream is decoded at this rate, whatever its input was.
const RATE: NonZeroU32 = NonZeroU32::new(48_000).unwrap();
/// A packet has at most 120 ms.
const MAX_SAMPLES: usize = 5760;

// Keep 18 dB of headroom above nominal full scale. A valid packet header
// does not guarantee sensible band energies in a damaged payload.
#[cfg(any(feature = "opus_enc", feature = "opus_dec"))]
fn bounded_sample(value: f32) -> f32 {
    if value.is_nan() {
        0.
    } else {
        value.clamp(-8., 8.)
    }
}

/// Errors of stream descriptions, packets and sessions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// Unexpected end of the data.
    Truncated,
    /// Value that the standard does not allow.
    Range,
    /// The setting is valid but not implemented.
    Unsupported {
        /// What is not supported.
        setting: &'static str,
    },
    /// The setting is out of range.
    Invalid {
        /// Name of the setting.
        setting: &'static str,
        /// What is allowed.
        reason: &'static str,
    },
    /// The block does not continue the previous one.
    Discontinuity,
    /// The position does not fit the clock.
    Timestamp,
    /// The packet cannot be decoded. The session continues.
    Damaged,
    /// Input was closed by `finish`. Call `reset` before sending more.
    Finished,
    /// A codec operation failed.
    Codec(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Truncated => f.write_str("truncated Opus data"),
            Self::Range => f.write_str("invalid Opus data"),
            Self::Unsupported { setting } => write!(f, "{setting} is not supported"),
            Self::Invalid { setting, reason } => write!(f, "{setting} {reason}"),
            Self::Discontinuity => f.write_str("audio does not continue the previous block"),
            Self::Timestamp => f.write_str("timestamp out of range"),
            Self::Damaged => f.write_str("damaged Opus packet"),
            Self::Finished => f.write_str("Opus input is closed"),
            Self::Codec(reason) => write!(f, "Opus codec failed: {reason}"),
        }
    }
}
impl std::error::Error for Error {}

/// Opus audio with one packet of RFC 6716 per packet.
pub struct Opus;

impl Codec for Opus {
    type Media = Audio;
    type Config = OpusHead;
    const ID: CodecId = CodecId("opus");
    fn describe(config: &OpusHead) -> (Audio, FramingId, Bytes) {
        (config.media(), FRAMING, config.write().into())
    }
}
const FRAMING: FramingId = FramingId("opus/packet");

const MAGIC: &[u8; 8] = b"OpusHead";

/// The identification header of RFC 7845 for mono and stereo, which is
/// channel mapping family 0.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpusHead {
    stereo: bool,
    /// Samples at 48 kHz that a decoder returns before the input begins.
    pub pre_skip: u16,
    /// Sample rate of the original input. Only information, zero if unknown.
    pub input_sample_rate: u32,
    /// Gain that a decoder applies, in 1/256 dB.
    pub output_gain: i16,
}

impl OpusHead {
    /// A stream with one or two channels, without pre-skip and gain. This is
    /// also how to describe a stream that comes without a header, as in RTP.
    pub fn new(channels: u32) -> Result<Self, Error> {
        Ok(Self {
            stereo: stereo(channels)?,
            pre_skip: 0,
            input_sample_rate: RATE.get(),
            output_gain: 0,
        })
    }

    /// Properties of the decoded audio.
    pub fn media(&self) -> Audio {
        Audio {
            sample_rate: RATE,
            channels: NonZeroU32::MIN.saturating_add(self.stereo.into()),
        }
    }

    /// Read a header. Data after the known fields is ignored.
    pub fn read(data: &[u8]) -> Result<Self, Error> {
        let known = data.len().min(MAGIC.len());
        if data[..known] != MAGIC[..known] {
            return Err(Error::Range);
        }
        let Some(&[version, channels, a, b, c, d, e, f, g, h, family]) = data
            .get(MAGIC.len()..)
            .and_then(|fields| fields.first_chunk())
        else {
            return Err(Error::Truncated);
        };
        // The upper half changes when older readers cannot follow.
        if version >> 4 != 0 {
            return Err(Error::Unsupported {
                setting: "this version of the Opus header",
            });
        }
        if channels == 0 {
            return Err(Error::Range);
        }
        if family != 0 {
            return Err(Error::Unsupported {
                setting: "this Opus channel mapping",
            });
        }
        Ok(Self {
            stereo: stereo(channels.into()).map_err(|_| Error::Range)?,
            pre_skip: u16::from_le_bytes([a, b]),
            input_sample_rate: u32::from_le_bytes([c, d, e, f]),
            output_gain: i16::from_le_bytes([g, h]),
        })
    }

    /// Write the header.
    pub fn write(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        out.extend([1, 1 + u8::from(self.stereo)]);
        out.extend(self.pre_skip.to_le_bytes());
        out.extend(self.input_sample_rate.to_le_bytes());
        out.extend(self.output_gain.to_le_bytes());
        out.push(0);
        out
    }
}

fn stereo(channels: u32) -> Result<bool, Error> {
    match channels {
        1 => Ok(false),
        2 => Ok(true),
        _ => Err(Error::Unsupported {
            setting: "more than two channels",
        }),
    }
}

/// Which part of the codec made a packet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    /// Linear prediction for speech at low bitrates.
    Silk,
    /// SILK up to 8 kHz and CELT above.
    Hybrid,
    /// Transform coding for music and for low delay.
    Celt,
}

/// What the first bytes of a packet tell.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PacketInfo {
    /// Coding mode of all frames.
    pub mode: Mode,
    /// Whether the packet has two channels. This can change inside a stream.
    pub stereo: bool,
    /// Frames in the packet.
    pub frames: u8,
    /// Samples of each frame per channel at 48 kHz.
    pub frame_samples: u16,
}

impl PacketInfo {
    /// Read the start of a packet. This does not check the rest.
    pub fn read(packet: &[u8]) -> Result<Self, Error> {
        let &first = packet.first().ok_or(Error::Truncated)?;
        let (mode, frame_samples) = match first >> 3 {
            n @ 0..12 => (Mode::Silk, [480, 960, 1920, 2880][usize::from(n % 4)]),
            n @ 12..16 => (Mode::Hybrid, 480 << (n % 2)),
            n => (Mode::Celt, 120 << (n % 4)),
        };
        let frames = match first & 3 {
            0 => 1,
            1 | 2 => 2,
            _ => packet.get(1).ok_or(Error::Truncated)? & 63,
        };
        let info = Self {
            mode,
            stereo: first & 4 != 0,
            frames,
            frame_samples,
        };
        match info.samples() as usize {
            1..=MAX_SAMPLES => Ok(info),
            _ => Err(Error::Range),
        }
    }

    /// Samples of the whole packet per channel at 48 kHz, at most 5760.
    pub fn samples(&self) -> u32 {
        u32::from(self.frames) * u32::from(self.frame_samples)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_survive_writing_and_reading() {
        let head = OpusHead {
            pre_skip: 312,
            input_sample_rate: 44_100,
            output_gain: -256,
            ..OpusHead::new(2).unwrap()
        };
        let bytes = b"OpusHead\x01\x02\x38\x01\x44\xac\0\0\0\xff\0";
        assert_eq!(head.write(), bytes);
        assert_eq!(OpusHead::read(bytes), Ok(head));
        let mut longer = bytes.to_vec();
        longer[8] = 15;
        longer.push(9);
        assert_eq!(OpusHead::read(&longer), Ok(head));
        for n in 0..bytes.len() {
            assert_eq!(OpusHead::read(&bytes[..n]), Err(Error::Truncated));
        }
        for (at, value, unsupported) in [
            (0, b'o', false),
            (8, 16, true),
            (9, 0, false),
            (9, 3, false),
            (18, 1, true),
        ] {
            let mut wrong = bytes.to_vec();
            wrong[at] = value;
            let error = OpusHead::read(&wrong).unwrap_err();
            assert_eq!(matches!(error, Error::Unsupported { .. }), unsupported);
            assert!(unsupported || error == Error::Range);
        }
        assert!(OpusHead::new(0).is_err() && OpusHead::new(3).is_err());
    }

    #[test]
    fn packets_tell_their_length() {
        for (packet, mode, stereo, frames, frame_samples) in [
            (&[0x18][..], Mode::Silk, false, 1, 2880),
            (&[0x7d], Mode::Hybrid, true, 2, 960),
            (&[0x82], Mode::Celt, false, 2, 120),
            (&[0xfc], Mode::Celt, true, 1, 960),
            // The two high bits of the count tell about padding and sizes.
            (&[0x83, 0xf0], Mode::Celt, false, 48, 120),
        ] {
            let info = PacketInfo {
                mode,
                stereo,
                frames,
                frame_samples,
            };
            assert_eq!(PacketInfo::read(packet), Ok(info), "{packet:02x?}");
        }
        for (packet, error) in [
            (&[][..], Error::Truncated),
            (&[0xff], Error::Truncated),
            (&[0xff, 0], Error::Range),
            (&[0xff, 7], Error::Range),
        ] {
            assert_eq!(PacketInfo::read(packet), Err(error), "{packet:02x?}");
        }
    }
}
