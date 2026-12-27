// Adapted from kodecs-opus 0.3.1 (libopus 1.6.1). See LICENSE-Opus and NOTICE.
//! The SILK decoder, ported from libopus 1.6.1's non-ML fixed-point decode path, with its
//! resampler, packet loss concealment, and comfort noise generation.
//! Copyright (c) 2006-2011 Skype Limited.

mod channel;
mod cng;
pub(super) mod encoder;
pub(super) mod fixed;
mod lpc;
mod nlsf;
mod plc;
mod pulses;
mod resampler;
mod stereo;
mod tables;

use super::Error;
use super::range;
use channel::{Channel, Coding, SignalType};
use tables::{LBRR_FLAGS_2_ICDF, LBRR_FLAGS_3_ICDF};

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

/// How the Opus layer asks for the next SILK frame.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Control {
    /// Output channels, 1 or 2.
    pub api_channels: usize,
    /// Coded channels, 1 or 2.
    pub internal_channels: usize,
    /// The output rate in Hz: 8, 12, 16, 24, or 48 kHz.
    pub api_rate: i32,
    /// The coded rate in Hz: 8, 12, or 16 kHz.
    pub internal_rate: i32,
    /// The packet's duration: 10, 20, 40, or 60 ms.
    pub payload_ms: u32,
}

/// The mid/side to left/right conversion state.
#[derive(Clone, Copy, Debug, Default)]
struct Stereo {
    pred_prev_q13: [i16; 2],
    mid: [i16; 2],
    side: [i16; 2],
}

/// A SILK decoder for up to two channels.
#[derive(Clone, Debug)]
pub(crate) struct Decoder {
    channels: Box<[Channel; 2]>,
    stereo: Stereo,
    api_channels: usize,
    internal_channels: usize,
    prev_decode_only_middle: bool,
}

impl Decoder {
    /// A decoder that has decoded nothing yet.
    pub fn new() -> Result<Self, Error> {
        Ok(Self {
            channels: super::heap_array(Channel::new)?,
            stereo: Stereo::default(),
            api_channels: 0,
            internal_channels: 0,
            prev_decode_only_middle: false,
        })
    }

    /// Forget all history, keeping the channel counts.
    pub fn reset(&mut self) {
        self.channels.fill_with(Channel::new);
        self.stereo = Stereo::default();
        self.prev_decode_only_middle = false;
    }

    /// Decode one 10 or 20 ms frame of the packet `range` reads, or conceal one if `range`
    /// is `None`, into `out`, interleaved by `control.api_channels`, returning the samples
    /// per channel written.
    ///
    /// `new_packet` marks the first frame of a packet.
    pub fn decode(
        &mut self,
        control: &Control,
        new_packet: bool,
        recover: bool,
        mut range: Option<&mut range::Decoder<'_>>,
        out: &mut [f32],
    ) -> Result<usize, Error> {
        let internal = control.internal_channels;
        if !(1..=2).contains(&internal) || !(1..=2).contains(&control.api_channels) {
            return Err(Error::BadArg);
        }
        if ![8000, 12000, 16000, 24000, 48000].contains(&control.api_rate) {
            return Err(Error::BadArg);
        }

        if new_packet {
            for channel in &mut self.channels[..internal] {
                channel.frames_decoded = 0;
            }
        }
        // A mono to stereo switch starts the second channel afresh.
        if internal > self.internal_channels {
            self.channels[1] = Channel::new();
        }
        let stereo_to_mono = internal == 1
            && self.internal_channels == 2
            && Some(control.internal_rate) == self.channels[0].rate.map(Rate::hz);

        if self.channels[0].frames_decoded == 0 {
            let (frames_per_packet, nb_subfr) = match control.payload_ms {
                10 => (1, 2),
                20 => (1, 4),
                40 => (2, 4),
                60 => (3, 4),
                _ => return Err(Error::BadArg),
            };
            let rate = match (control.internal_rate >> 10) + 1 {
                8 => Rate::Khz8,
                12 => Rate::Khz12,
                16 => Rate::Khz16,
                _ => return Err(Error::BadArg),
            };
            for channel in &mut self.channels[..internal] {
                channel.frames_per_packet = frames_per_packet;
                channel.nb_subfr = nb_subfr;
                channel.set_rate(rate, control.api_rate);
            }
        }

        if control.api_channels == 2
            && internal == 2
            && (self.api_channels == 1 || self.internal_channels == 1)
        {
            self.stereo.pred_prev_q13 = [0; 2];
            self.stereo.side = [0; 2];
            self.channels[1].resampler = self.channels[0].resampler.clone();
        }
        self.api_channels = control.api_channels;
        self.internal_channels = internal;

        let mut ms_pred_q13 = [0i32; 2];
        let mut decode_only_middle = false;
        if let Some(range) = range.as_deref_mut()
            && self.channels[0].frames_decoded == 0
        {
            self.decode_flags(range, internal, recover);
        }

        // RFC 6716 §4.2.4. LBRR can cover only some frames of a
        // 40/60 ms packet, and mid and side have separate presence masks.
        let index = self.channels[0].frames_decoded;
        let mid_copy = recover && self.channels[0].lbrr_flags[index];
        let side_copy = recover && internal == 2 && self.channels[1].lbrr_flags[index];
        if internal == 2 {
            if let Some(range) = range.as_deref_mut().filter(|_| !recover || mid_copy) {
                ms_pred_q13 = stereo::decode_pred(range);
                let side_active = if recover {
                    side_copy
                } else {
                    self.channels[1].vad_flags[index]
                };
                if !side_active {
                    decode_only_middle = stereo::decode_mid_only(range);
                }
            } else {
                ms_pred_q13 = self.stereo.pred_prev_q13.map(i32::from);
            }
        }

        // The first frame with side coding after mid-only frames starts the side afresh.
        if internal == 2 && !decode_only_middle && self.prev_decode_only_middle {
            let side = &mut self.channels[1];
            side.out_buf.fill(0);
            side.slpc_q14_buf = [0; MAX_LPC_ORDER];
            side.lag_prev = 100;
            side.last_gain_index = 10;
            side.prev_signal_type = SignalType::Inactive;
            side.first_frame_after_reset = true;
        }

        let has_side = if range.is_some() && !recover {
            !decode_only_middle
        } else {
            !self.prev_decode_only_middle || side_copy
        };

        // Each channel's frame, with two samples of history in front for the stereo filter.
        let mut frames = [[0i16; MAX_FRAME_LENGTH + 2]; 2];
        let mut samples = 0;
        for (n, frame) in frames.iter_mut().enumerate().take(internal) {
            if n == 0 || has_side {
                let channel = &mut self.channels[n];
                let coding = if index == 0 || (recover && !channel.lbrr_flags[index - 1]) {
                    Coding::Independent
                } else if !recover && n > 0 && self.prev_decode_only_middle {
                    Coding::IndependentNoLtpScaling
                } else {
                    Coding::Conditional
                };
                // An absent copy runs the ordinary PLC for that subframe.
                let data = range
                    .as_deref_mut()
                    .filter(|_| !recover || channel.lbrr_flags[index]);
                samples = channel.decode_frame(data, &mut frame[2..], coding, recover);
            } else {
                frame[2..2 + samples].fill(0);
            }
            self.channels[n].frames_decoded += 1;
        }

        let rate = self.channels[0].rate.expect("decoding configures the rate");
        if control.api_channels == 2 && internal == 2 {
            let [mid, side] = &mut frames;
            stereo::ms_to_lr(&mut self.stereo, mid, side, &ms_pred_q13, rate, samples);
        } else {
            frames[0][..2].copy_from_slice(&self.stereo.mid);
            self.stereo
                .mid
                .copy_from_slice(&frames[0][samples..samples + 2]);
        }

        let out_samples = samples * control.api_rate as usize / (rate.khz() * 1000);
        if out.len() < out_samples * control.api_channels {
            return Err(Error::BufferTooSmall);
        }
        let mut resampled = [0i16; MAX_API_FRAME_LENGTH];
        let resampled = &mut resampled[..out_samples];
        let api = control.api_channels;
        for (n, (channel, frame)) in self
            .channels
            .iter_mut()
            .zip(&frames)
            .enumerate()
            .take(api.min(internal))
        {
            channel.resample(resampled, &frame[1..1 + samples]);
            for (out, &sample) in out.iter_mut().skip(n).step_by(api).zip(resampled.iter()) {
                *out = to_float(sample);
            }
        }

        // A mono stream to stereo output.
        if api == 2 && internal == 1 {
            if stereo_to_mono {
                // Resample the right channel too, in case the stereo stream had not collapsed.
                self.channels[1].resample(resampled, &frames[0][1..1 + samples]);
                for (out, &sample) in out.iter_mut().skip(1).step_by(2).zip(resampled.iter()) {
                    *out = to_float(sample);
                }
            } else {
                for pair in out[..2 * out_samples].as_chunks_mut::<2>().0 {
                    pair[1] = pair[0];
                }
            }
        }

        if range.is_none() {
            // Lift the gain clamping after a loss, so the energy cannot bounce back.
            for channel in &mut self.channels[..self.internal_channels] {
                channel.last_gain_index = 10;
            }
        } else {
            self.prev_decode_only_middle = decode_only_middle;
        }
        Ok(out_samples)
    }

    /// Decode the voice activity and redundancy flags at the start of a packet.
    /// Skip redundant frames only when reading the main signal.
    fn decode_flags(&mut self, range: &mut range::Decoder<'_>, internal: usize, recover: bool) {
        for channel in &mut self.channels[..internal] {
            for flag in &mut channel.vad_flags[..channel.frames_per_packet] {
                *flag = range.bit_logp(1);
            }
            channel.lbrr_flag = range.bit_logp(1);
        }
        for channel in &mut self.channels[..internal] {
            channel.lbrr_flags = [false; MAX_FRAMES_PER_PACKET];
            if !channel.lbrr_flag {
                continue;
            }
            if channel.frames_per_packet == 1 {
                channel.lbrr_flags[0] = true;
            } else {
                let icdf: &[u8] = if channel.frames_per_packet == 2 {
                    &LBRR_FLAGS_2_ICDF
                } else {
                    &LBRR_FLAGS_3_ICDF
                };
                let symbol = range.icdf(icdf, 8) + 1;
                for (i, flag) in channel.lbrr_flags[..channel.frames_per_packet]
                    .iter_mut()
                    .enumerate()
                {
                    *flag = (symbol >> i) & 1 != 0;
                }
            }
        }

        if recover {
            return;
        }

        // Regular decoding skips the redundant frames.
        for i in 0..self.channels[0].frames_per_packet {
            for n in 0..internal {
                if !self.channels[n].lbrr_flags[i] {
                    continue;
                }
                if internal == 2 && n == 0 {
                    stereo::decode_pred(range);
                    if !self.channels[1].lbrr_flags[i] {
                        stereo::decode_mid_only(range);
                    }
                }
                let coding = if i > 0 && self.channels[n].lbrr_flags[i - 1] {
                    Coding::Conditional
                } else {
                    Coding::Independent
                };
                self.channels[n].skip_redundant_frame(range, i, coding);
            }
        }
    }
}

/// libopus's `INT16TORES` for float output.
fn to_float(sample: i16) -> f32 {
    f32::from(sample) * (1.0 / 32768.0)
}
