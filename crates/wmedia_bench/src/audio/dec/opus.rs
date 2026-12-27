//! Drives the Opus decoder. `tools/bench.py audio dec opus` measures it.
use crate::{Result, audio::opus};
use clap::{Args, Subcommand};
use std::{
    fs::{self, File},
    io::{BufReader, BufWriter, Write},
    num::NonZeroU32,
    path::PathBuf,
    time::{Duration, Instant},
};
use wmedia_core::{
    Audio, Decoder, Output, Packet, PacketFlags, PacketTiming, PcmBlock, Session, StreamDesc,
    TimeBase,
};
use wmedia_opus::{Opus, OpusDecoder, OpusHead, PacketInfo};

/// What to do with the decoder.
#[derive(Subcommand)]
pub enum Command {
    /// Decode a file and print what it took
    Run(Run),
    /// Decode a file and compare it with the right output
    Compare(Compare),
}

/// What to decode.
#[derive(Args)]
pub struct Input {
    /// Packets, each behind its length and the state of the range coder
    stream: PathBuf,
    /// Channels of the output, one or two
    #[arg(long, default_value = "2")]
    channels: NonZeroU32,
    /// Verify every entropy range, including zero. Requires genuine reference values
    #[arg(long)]
    check_final_range: bool,
}

/// Settings of [Command::Run].
#[derive(Args)]
pub struct Run {
    #[command(flatten)]
    input: Input,
    /// Decode the file so many times, each from the start with the same decoder
    #[arg(long, default_value = "1")]
    times: u32,
    /// Write signed little-endian 16-bit PCM for opus_compare
    #[arg(long)]
    output_s16: Option<PathBuf>,
}

/// Settings of [Command::Compare].
#[derive(Args)]
pub struct Compare {
    #[command(flatten)]
    input: Input,
    /// Interleaved stereo samples with 16 bits, little-endian. For mono the
    /// average of both sides counts
    expected: PathBuf,
}

/// Run a command.
pub fn run(command: &Command) -> Result<()> {
    match command {
        Command::Run(run) => {
            let Some(path) = &run.output_s16 else {
                return decode(&run.input, run.times, |_| Ok(()));
            };
            let mut file = BufWriter::new(File::create_new(path)?);
            decode(&run.input, run.times, |block| {
                for i in 0..block.frames() {
                    for channel in 0..block.media().channels.get() as usize {
                        let value = block.channel(channel).ok_or("missing decoded channel")?[i];
                        let sample = (value * 32768.).round_ties_even() as i16;
                        file.write_all(&sample.to_le_bytes())?;
                    }
                }
                Ok(())
            })?;
            Ok(file.flush()?)
        }
        Command::Compare(compare) => run_compare(compare),
    }
}

fn decode(
    input: &Input,
    times: u32,
    mut output: impl FnMut(&PcmBlock) -> Result<()>,
) -> Result<()> {
    let mut decoder = OpusDecoder::new(Audio {
        sample_rate: NonZeroU32::new(48_000).ok_or("no sample rate")?,
        channels: input.channels,
    })?;
    let head = OpusHead::new(2)?;
    let stream =
        StreamDesc::for_codec::<Opus>(&head, TimeBase::from_sample_rate(head.media().sample_rate));
    let (mut packets, mut samples, mut inside) = (0u64, 0, Duration::ZERO);
    for _ in 0..times {
        let mut length = 0;
        decoder.reset()?;
        let mut file = BufReader::new(File::open(&input.stream)?);
        while let Some((data, expected)) = opus::read(&mut file)? {
            packets += 1;
            // The suite marks a lost packet by an empty one.
            let packet = match data.is_empty() {
                true => None,
                false => {
                    length = PacketInfo::read(&data)?.samples();
                    Some(Packet {
                        stream: stream.clone(),
                        data: data.into(),
                        timing: PacketTiming::default(),
                        flags: PacketFlags::default(),
                    })
                }
            };
            let begin = Instant::now();
            match packet {
                Some(packet) => decoder
                    .send(packet)
                    .map_err(|e| format!("packet {packets} fails: {e:?}"))?,
                None => decoder.lost(length)?,
            }
            inside += begin.elapsed();
            loop {
                let begin = Instant::now();
                let received = decoder.receive()?;
                inside += begin.elapsed();
                let Output::Ready(block) = received else {
                    break;
                };
                samples += block.frames();
                output(&block)?;
            }
            if input.check_final_range && decoder.final_range() != expected {
                return Err(format!(
                    "packet {packets} has range {:08x}, expected {expected:08x}",
                    decoder.final_range()
                )
                .into());
            }
        }
    }
    eprintln!("packets={packets}");
    eprintln!("samples={samples}");
    eprintln!("sample_rate=48000");
    eprintln!("channels={}", input.channels);
    eprintln!("codec_seconds={:.6}", inside.as_secs_f64());
    Ok(())
}

fn run_compare(compare: &Compare) -> Result<()> {
    let expected = fs::read(&compare.expected)?;
    let (expected, []) = expected.as_chunks::<4>() else {
        return Err("the right output ends inside a sample".into());
    };
    let mut rest = expected.iter();
    // Sums of squares, and the largest difference on the scale of 16 bits.
    let (mut signal, mut noise, mut largest) = (0f64, 0f64, 0f64);
    let mut missing = 0;
    decode(&compare.input, 1, |block| {
        for i in 0..block.frames() {
            let Some(&[a, b, c, d]) = rest.next() else {
                missing += 1;
                continue;
            };
            let sides = [[a, b], [c, d]].map(|v| f64::from(i16::from_le_bytes(v)));
            let mut check = |channel: usize, right: f64| -> Result<()> {
                let ours = block.channel(channel).unwrap_or_default()[i];
                if !ours.is_finite() {
                    return Err("non-finite Opus decoder output".into());
                }
                // As the program that wrote the right output does it.
                let ours = (f64::from(ours) * 32768.).clamp(-32768., 32767.);
                signal += right * right;
                noise += (ours - right).powi(2);
                largest = largest.max((ours - right).abs());
                Ok(())
            };
            if block.media().channels.get() == 1 {
                check(0, (sides[0] + sides[1]) / 2.)?;
            } else {
                check(0, sides[0])?;
                check(1, sides[1])?;
            }
        }
        Ok(())
    })?;
    if missing > 0 || rest.len() > 0 {
        return Err(format!("{missing} samples too many and {} missing", rest.len()).into());
    }
    eprintln!("snr_db={:.2}", 10. * (signal / noise.max(1e-9)).log10());
    // The harness applies a hard threshold in sample steps. Rounding here
    // can turn a small failure into an apparent pass.
    eprintln!("largest={largest}");
    Ok(())
}
