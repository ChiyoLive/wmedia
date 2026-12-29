//! Drives the AAC encoder. `tools/bench.py audio enc aac` measures the process.
use super::encode;
use crate::Result;
use clap::{Args, Subcommand, ValueEnum};
use std::{io::Write, num::NonZeroU32, path::PathBuf, time::Instant};
use wmedia_audio::aac::AacEncoder;
use wmedia_core::{Audio, Encoder, PcmBlock, Session};

/// What to do with the encoder.
#[derive(Subcommand)]
pub enum Command {
    /// Encode a file once and print what it took
    Run(Run),
}

/// Who encodes.
#[derive(Clone, Copy, Default, ValueEnum)]
enum Backend {
    /// Our encoder
    #[default]
    Software,
    /// Encoder of Windows
    #[cfg(all(windows, target_pointer_width = "64"))]
    Mf,
}

/// Settings of [Command::Run].
#[derive(Args)]
pub struct Run {
    /// Interleaved little-endian f32 samples
    input: PathBuf,
    /// Samples per second, 44100 or 48000
    #[arg(long, default_value = "48000")]
    rate: NonZeroU32,
    /// One or two
    #[arg(long, default_value = "2")]
    channels: NonZeroU32,
    /// Bit/s on average
    #[arg(long)]
    bitrate: u32,
    /// Who encodes
    #[arg(long, value_enum, default_value = "software")]
    backend: Backend,
    /// Write the packets with ADTS headers to a new file
    #[arg(long)]
    output: Option<PathBuf>,
}

/// Run a command.
pub fn run(command: &Command) -> Result<()> {
    let Command::Run(run) = command;
    let media = Audio {
        sample_rate: run.rate,
        channels: run.channels,
    };
    let start = Instant::now();
    match run.backend {
        Backend::Software => write(run, start, &mut AacEncoder::new(media, run.bitrate)?),
        #[cfg(all(windows, target_pointer_width = "64"))]
        Backend::Mf => {
            use wmedia_hw::mf;
            let codecs = mf::probe()?;
            let codec = codecs
                .iter()
                .find(|c| c.kind == mf::CodecKind::AacEncoder)
                .ok_or("Windows has no AAC encoder")?;
            let mut encoder = mf::AacEncoder::new(codec, media, run.bitrate)?;
            write(run, start, &mut encoder)
        }
    }
}

fn write<E>(run: &Run, start: Instant, encoder: &mut E) -> Result<()>
where
    E: Encoder<Input = PcmBlock, Media = Audio> + Session<Error: std::error::Error + 'static>,
{
    let media = encoder.stream().media;
    let output = run.output.as_deref();
    encode(
        encoder,
        start,
        &run.input,
        1024,
        output,
        |output, packet, _| {
            output.write_all(&adts(media, packet.data.len()))?;
            Ok(output.write_all(&packet.data)?)
        },
    )
}

// AAC-LC without a checksum.
fn adts(media: Audio, size: usize) -> [u8; 7] {
    let rate = if media.sample_rate.get() == 48_000 {
        3
    } else {
        4
    };
    let channels = media.channels.get() as u8;
    let size = size + 7;
    [
        0xff,
        0xf1,
        0x40 | rate << 2 | channels >> 2,
        channels << 6 | (size >> 11) as u8,
        (size >> 3) as u8,
        (size as u8) << 5 | 0x1f,
        0xfc,
    ]
}
