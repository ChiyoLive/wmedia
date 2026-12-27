//! One module per format, and what drives them all.
//!
//! `tools/bench.py audio enc` runs these commands and measures the process.
pub mod aac;
pub mod opus;

use crate::Result;
use std::{
    fs::File,
    io::{BufReader, BufWriter, Read, Write},
    path::Path,
    time::{Duration, Instant},
};
use wmedia_core::{Audio, Encoder, Output, Packet, PcmBlock, Session};

/// Encode a file of interleaved little-endian f32 samples. `start` is from
/// before opening the encoder, and `write` puts a packet into the output.
fn encode<E>(
    encoder: &mut E,
    start: Instant,
    input: &Path,
    frame: usize,
    output: Option<&Path>,
    write: impl Fn(&mut BufWriter<File>, &Packet<Audio>, &E) -> Result<()>,
) -> Result<()>
where
    E: Encoder<Input = PcmBlock, Media = Audio> + Session<Error: std::error::Error + 'static>,
{
    let media = encoder.stream().media;
    let mut input = BufReader::new(File::open(input)?);
    // A misspelled destination can alias the input, even through a link.
    let mut output = output
        .map(File::create_new)
        .transpose()?
        .map(BufWriter::new);
    let mut block = vec![0; frame * media.channels.get() as usize * 4];
    let (mut packets, mut bytes, mut inside) = (0u64, 0, Duration::ZERO);
    loop {
        let begin = Instant::now();
        let received = encoder.receive()?;
        inside += begin.elapsed();
        match received {
            Output::Ready(packet) => {
                packets += 1;
                bytes += packet.data.len();
                if let Some(output) = &mut output {
                    write(output, &packet, encoder)?;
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
                let begin = Instant::now();
                encoder
                    .send(pcm)
                    .map_err(|_| "the encoder needs input, but rejects it")?;
                inside += begin.elapsed();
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
    eprintln!("codec_seconds={:.6}", inside.as_secs_f64());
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
