//! Drives the AAC encoder. `tools/bench.py audio enc aac` measures the process.
use crate::Result;
use clap::{Args, Subcommand};
use std::{
    fs::File,
    io::{BufReader, BufWriter, Read, Write},
    num::NonZeroU32,
    path::PathBuf,
    time::Instant,
};
use wmedia_audio::aac::AacEncoder;
use wmedia_core::{Audio, Encoder, Output, PcmBlock, Session};

/// What to do with the encoder.
#[derive(Subcommand)]
pub enum Command {
    /// Encode a file once and print what it took
    Run(Run),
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
    /// Write the packets with ADTS headers to this file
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
    let mut input = BufReader::new(File::open(&run.input)?);
    let mut output = run.output.as_ref().map(File::create).transpose()?;
    let mut output = output.as_mut().map(BufWriter::new);
    let start = Instant::now();
    let mut encoder = AacEncoder::new(media, run.bitrate)?;
    let mut block = vec![0; 1024 * media.channels.get() as usize * 4];
    let (mut packets, mut bytes) = (0u64, 0);
    loop {
        match encoder.receive()? {
            Output::Ready(packet) => {
                packets += 1;
                bytes += packet.data.len();
                if let Some(output) = &mut output {
                    output.write_all(&adts(media, packet.data.len()))?;
                    output.write_all(&packet.data)?;
                }
            }
            Output::NeedInput => {
                let size = read(&mut input, &mut block)?;
                if size == 0 {
                    encoder.finish()?;
                    continue;
                }
                let (samples, []) = block[..size].as_chunks() else {
                    return Err("the file ends inside a sample".into());
                };
                let samples: Vec<_> = samples.iter().map(|b| f32::from_le_bytes(*b)).collect();
                let pcm = PcmBlock::from_interleaved(media, &samples)
                    .ok_or("the file ends between the channels")?;
                encoder
                    .send(pcm)
                    .map_err(|_| "the encoder needs input, but rejects it")?;
            }
            Output::Pending => return Err("unexpected wait".into()),
            Output::End => break,
        }
    }
    if let Some(output) = &mut output {
        output.flush()?;
    }
    eprintln!("packets={packets}");
    eprintln!("bytes={bytes}");
    eprintln!("seconds={:.6}", start.elapsed().as_secs_f64());
    Ok(())
}

/// Fill the block unless the input ends.
fn read(input: &mut impl Read, block: &mut [u8]) -> std::io::Result<usize> {
    let mut size = 0;
    while size < block.len() {
        match input.read(&mut block[size..])? {
            0 => break,
            n => size += n,
        }
    }
    Ok(size)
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
