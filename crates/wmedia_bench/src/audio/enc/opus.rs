//! Opus packet output and end-to-end measurements of the two wmedia sessions.
mod measure;

use super::encode;
use crate::{Result, audio::opus};
use clap::{Args, Subcommand, ValueEnum};
use std::{num::NonZeroU32, path::PathBuf, time::Instant};
use wmedia_core::Audio;
use wmedia_opus::{BitrateMode, Fec, FrameDuration, OpusEncoder, OpusEncoderConfig};

/// What to do with the encoder.
#[derive(Subcommand)]
pub enum Command {
    /// Encode a file once and print what it took
    Run(Run),
    /// Measure round-trip SNR, compression and speed with optional packet loss
    Measure(measure::Measure),
}

#[derive(Clone, Copy, ValueEnum)]
enum Application {
    LowDelay,
    Audio,
    Voip,
}

#[derive(Clone, Copy, ValueEnum)]
enum RateControl {
    Vbr,
    Constrained,
    Cbr,
}

/// Settings of [Command::Run].
#[derive(Args)]
pub struct Run {
    #[command(flatten)]
    input: Input,
    /// Write a new file of packets with length and final range, both big-endian
    #[arg(long)]
    output: Option<PathBuf>,
}

#[derive(Args)]
struct Input {
    /// Interleaved little-endian f32 samples at 48 kHz
    input: PathBuf,
    /// One or two
    #[arg(long, default_value = "2")]
    channels: NonZeroU32,
    /// Target in bit/s
    #[arg(long)]
    bitrate: u32,
    /// Low delay uses CELT. VoIP favors speech
    #[arg(long, value_enum, default_value = "low-delay")]
    application: Application,
    /// Packet duration in milliseconds
    #[arg(long, value_parser=duration,default_value="20")]
    frame_ms: FrameDuration,
    /// How packet size follows the target
    #[arg(long, value_enum, default_value = "constrained")]
    rate_control: RateControl,
    /// Encoding effort from 0 to 10
    #[arg(long, default_value = "10")]
    complexity: u8,
    /// Request speech redundancy when the loss estimate and bitrate allow it
    #[arg(long)]
    fec: bool,
    /// Estimated packet loss percentage reported to the encoder
    #[arg(long, default_value = "0")]
    expected_loss: u8,
    /// Allow short packets during silence
    #[arg(long)]
    dtx: bool,
    /// Maximum payload bytes per packet, excluding transport headers
    #[arg(long)]
    max_packet_bytes: Option<u16>,
}

fn duration(value: &str) -> std::result::Result<FrameDuration, String> {
    use FrameDuration::*;
    Ok(match value {
        "2.5" => Ms2_5,
        "5" => Ms5,
        "10" => Ms10,
        "20" => Ms20,
        "40" => Ms40,
        "60" => Ms60,
        "80" => Ms80,
        "100" => Ms100,
        "120" => Ms120,
        _ => return Err("expected 2.5, 5, 10, 20, 40, 60, 80, 100 or 120 ms".into()),
    })
}

impl Input {
    fn encoder(&self) -> Result<OpusEncoder> {
        let media = Audio {
            sample_rate: NonZeroU32::new(48_000).ok_or("no sample rate")?,
            channels: self.channels,
        };
        let mut config = match self.application {
            Application::LowDelay => OpusEncoderConfig::low_delay(self.bitrate),
            Application::Audio => OpusEncoderConfig::audio(self.bitrate),
            Application::Voip => OpusEncoderConfig::voice(self.bitrate),
        };
        config.frame_duration = self.frame_ms;
        config.complexity = self.complexity;
        config.bitrate_mode = match self.rate_control {
            RateControl::Vbr => BitrateMode::Variable,
            RateControl::Constrained => BitrateMode::Constrained,
            RateControl::Cbr => BitrateMode::Constant,
        };
        config.packet_loss_percent = self.expected_loss;
        config.dtx = self.dtx;
        config.max_packet_bytes = self.max_packet_bytes;
        if self.fec {
            config.fec = Fec::On;
        }
        Ok(OpusEncoder::with_config(media, config)?)
    }
}

/// Run a command.
pub fn run(command: &Command) -> Result<()> {
    match command {
        Command::Measure(args) => measure::run(args),
        Command::Run(run) => {
            let start = Instant::now();
            let mut encoder = run.input.encoder()?;
            eprintln!("lookahead={}", encoder.lookahead());
            encode(
                &mut encoder,
                start,
                &run.input.input,
                run.input.frame_ms.samples() as usize,
                run.output.as_deref(),
                |output, packet, encoder| {
                    Ok(opus::write(output, &packet.data, encoder.final_range())?)
                },
            )
        }
    }
}
