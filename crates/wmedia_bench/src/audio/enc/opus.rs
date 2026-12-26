//! Drives the Opus encoder. `tools/bench.py audio enc opus` measures it.
use super::encode;
use crate::{Result, audio::opus};
use clap::{Args, Subcommand};
use std::{num::NonZeroU32, path::PathBuf, time::Instant};
use wmedia_core::Audio;
use wmedia_opus::OpusEncoder;

/// What to do with the encoder.
#[derive(Subcommand)]
pub enum Command {
    /// Encode a file once and print what it took
    Run(Run),
}

/// Settings of [Command::Run].
#[derive(Args)]
pub struct Run {
    /// Interleaved little-endian f32 samples at 48 kHz
    input: PathBuf,
    /// One or two
    #[arg(long, default_value = "2")]
    channels: NonZeroU32,
    /// Target in bit/s
    #[arg(long)]
    bitrate: u32,
    /// Write the packets to this file, each behind its length
    #[arg(long)]
    output: Option<PathBuf>,
}

/// Run a command.
pub fn run(command: &Command) -> Result<()> {
    let Command::Run(run) = command;
    let media = Audio {
        sample_rate: NonZeroU32::new(48_000).ok_or("no sample rate")?,
        channels: run.channels,
    };
    let start = Instant::now();
    let mut encoder = OpusEncoder::new(media, run.bitrate)?;
    let output = run.output.as_deref();
    encode(
        &mut encoder,
        start,
        &run.input,
        960,
        output,
        |output, packet| Ok(opus::write(output, &packet.data)?),
    )
}
