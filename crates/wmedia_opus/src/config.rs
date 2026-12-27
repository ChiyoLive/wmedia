//! Settings common to the stream description, framing and encoder.

use crate::{Bandwidth, Error, PRIMING};

/// The application determines the algorithmic delay of the stream.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Application {
    /// CELT only. The delay is 120 samples at 48 kHz.
    LowDelay,
    /// Let the encoder choose the mode for mixed audio. Delay is 312 samples.
    Audio,
    /// Optimize speech intelligibility. Delay is 312 samples.
    Voip,
}

/// Hint for speech classification and bit allocation.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Signal {
    /// Estimate the signal type from the samples.
    #[default]
    Auto,
    /// Favor speech.
    Voice,
    /// Favor music.
    Music,
}

/// How the encoder can vary packet size.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BitrateMode {
    /// Vary the rate with the content.
    Variable,
    /// Limit short-term variation in CELT.
    Constrained,
    /// Round the target to whole bytes per packet and pad to that size.
    /// DTX still emits short packets during silence.
    Constant,
}

/// Policy for SILK in-band forward error correction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fec {
    /// Spend no bits on redundant speech.
    Off,
    /// Favor modes that can protect a lost frame.
    On,
    /// Allow music to remain in CELT even when there is loss.
    VoiceOnly,
}

/// Channels coded inside the packet. The input and output layouts stay fixed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChannelMode {
    /// Allow stereo input to switch to mono at low rates.
    Auto,
    /// Downmix stereo input.
    Mono,
    /// Keep two channels. Requires stereo input.
    Stereo,
}

/// Samples per channel in an outgoing packet, on the 48 kHz RTP clock.
/// Durations over 20 ms can use multiple compressed frames.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u16)]
pub enum FrameDuration {
    /// 2.5 ms, CELT only.
    Ms2_5 = 120,
    /// 5 ms, CELT only.
    Ms5 = 240,
    /// 10 ms.
    Ms10 = 480,
    /// 20 ms.
    Ms20 = 960,
    /// 40 ms.
    Ms40 = 1920,
    /// 60 ms.
    Ms60 = 2880,
    /// 80 ms.
    Ms80 = 3840,
    /// 100 ms.
    Ms100 = 4800,
    /// 120 ms.
    Ms120 = 5760,
}

impl FrameDuration {
    /// The RTP timestamp increment for one packet.
    pub const fn samples(self) -> u32 {
        self as u32
    }
}

/// Settings for [OpusEncoder::with_config](crate::OpusEncoder::with_config).
///
/// Start with [Self::voice], [Self::audio] or [Self::low_delay]. A loss
/// estimate lets the encoder trade audio quality for resilience. Whether a
/// particular packet has a copy depends on speech activity and the bit budget.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct OpusEncoderConfig {
    /// Application and delay. Fixed while the session exists.
    pub application: Application,
    /// Total target in bits per second, 6,000 through 510,000.
    pub bitrate: u32,
    /// Duration of each packet.
    pub frame_duration: FrameDuration,
    /// Policy for changing the packet size.
    pub bitrate_mode: BitrateMode,
    /// Encoding effort, from 0 to 10.
    pub complexity: u8,
    /// Hint for the mode decision.
    pub signal: Signal,
    /// Upper limit on the coded bandwidth.
    pub max_bandwidth: Bandwidth,
    /// Prefer a particular bandwidth. By default the encoder chooses.
    pub bandwidth: Option<Bandwidth>,
    /// Channel selection for stereo input.
    pub channels: ChannelMode,
    /// Estimated packet loss percentage from 0 to 100.
    pub packet_loss_percent: u8,
    /// In-band forward error correction for packets of 10 ms or longer.
    pub fec: Fec,
    /// Allow discontinuous transmission during silence.
    pub dtx: bool,
    /// Limit the encoded RTP payload, in bytes, excluding transport headers.
    /// A limit takes priority over the bitrate target.
    pub max_packet_bytes: Option<u16>,
    /// Allow prediction across packets. Disable to reduce error propagation.
    pub prediction: bool,
    /// Allow phase inversion for coded stereo bands.
    pub phase_inversion: bool,
    /// Significant bits of the input for silence detection and allocation, 8 to 24.
    pub lsb_depth: u8,
}

impl OpusEncoderConfig {
    /// Speech for calls, 20 ms, constrained VBR. FEC and DTX start off.
    pub fn voice(bitrate: u32) -> Self {
        Self {
            application: Application::Voip,
            signal: Signal::Voice,
            ..Self::audio(bitrate)
        }
    }

    /// Mixed audio, 20 ms, constrained VBR and automatic mode selection.
    pub fn audio(bitrate: u32) -> Self {
        Self {
            application: Application::Audio,
            bitrate,
            frame_duration: FrameDuration::Ms20,
            bitrate_mode: BitrateMode::Constrained,
            complexity: 10,
            signal: Signal::Auto,
            max_bandwidth: Bandwidth::Full,
            bandwidth: None,
            channels: ChannelMode::Auto,
            packet_loss_percent: 0,
            fec: Fec::Off,
            dtx: false,
            max_packet_bytes: None,
            prediction: true,
            phase_inversion: true,
            lsb_depth: 24,
        }
    }

    /// CELT only, 20 ms with the original [PRIMING] delay.
    pub fn low_delay(bitrate: u32) -> Self {
        Self {
            application: Application::LowDelay,
            ..Self::audio(bitrate)
        }
    }

    /// The algorithmic delay in 48 kHz samples, also stored in the Opus header.
    pub fn lookahead(&self) -> u32 {
        match self.application {
            Application::LowDelay => PRIMING,
            Application::Audio | Application::Voip => PRIMING + 192,
        }
    }

    pub(crate) fn packet_capacity(&self) -> usize {
        let frames = self.frame_duration.samples().div_ceil(960) as usize;
        usize::from(self.max_packet_bytes.unwrap_or(u16::MAX)).min(1276 * frames)
    }

    pub(crate) fn save_silence(&self) -> bool {
        self.application == Application::LowDelay && self.bitrate_mode == BitrateMode::Constrained
    }

    pub(crate) fn validate(&self, channels: u32) -> Result<(), Error> {
        let invalid = |setting, reason| Err(Error::Invalid { setting, reason });
        if !(6_000..=510_000).contains(&self.bitrate) {
            return invalid("bitrate", "must be from 6 to 510 kbit/s");
        }
        if self.complexity > 10 {
            return invalid("complexity", "must be from 0 to 10");
        }
        if !(8..=24).contains(&self.lsb_depth) {
            return invalid("lsb_depth", "must be from 8 to 24");
        }
        if self.packet_loss_percent > 100 {
            return invalid("packet_loss_percent", "must be from 0 to 100");
        }
        if self.channels == ChannelMode::Stereo && channels != 2 {
            return invalid("stereo coding", "requires two input channels");
        }
        if self.bandwidth.is_some_and(|bw| bw > self.max_bandwidth) {
            return invalid("bandwidth", "cannot exceed max_bandwidth");
        }
        let samples = self.frame_duration.samples();
        if self.fec != Fec::Off && (self.application == Application::LowDelay || samples < 480) {
            return invalid("in-band FEC", "needs voice or audio and at least 10 ms");
        }
        if self.bitrate * samples < 3 * 8 * 48_000 {
            return invalid("bitrate", "leaves fewer than three bytes per packet");
        }
        if self.packet_capacity() < (samples.div_ceil(960) * 4) as usize {
            return invalid(
                "max_packet_bytes",
                "must allow four bytes per 20 ms or shorter frame",
            );
        }
        Ok(())
    }
}
