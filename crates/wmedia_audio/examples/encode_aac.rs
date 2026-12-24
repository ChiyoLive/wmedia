//! Encode interleaved little-endian f32 PCM to an ADTS file.
//!
//! `cargo run --release --example encode_aac -- in.f32 out.aac RATE CHANNELS BITRATE`
use std::{env, error::Error, fs, time::Instant};
use wmedia_audio::aac::AacEncoder;
use wmedia_core::{Audio, Encoder, Output, PcmBlock, Session};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    let [input, output, rate, channels, bitrate] = &args[..] else {
        return Err("expected IN OUT RATE CHANNELS BITRATE".into());
    };
    let media = Audio {
        sample_rate: rate.parse()?,
        channels: channels.parse()?,
    };
    let n = media.channels.get() as usize;
    let pcm: Vec<f32> = fs::read(input)?
        .as_chunks()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect();
    let mut encoder = AacEncoder::new(media, bitrate.parse()?)?;
    let index = if media.sample_rate.get() == 48_000 {
        3
    } else {
        4
    };
    let mut blocks = pcm.chunks(1024 * n);
    let (mut adts, mut bytes, mut packets) = (Vec::new(), 0, 0u64);
    let start = Instant::now();
    loop {
        match encoder.receive()? {
            Output::Ready(p) => {
                bytes += p.data.len();
                packets += 1;
                let len = p.data.len() + 7;
                adts.extend_from_slice(&[
                    0xff,
                    0xf1,
                    0x40 | index << 2 | (n >> 2) as u8,
                    (n as u8 & 3) << 6 | (len >> 11) as u8,
                    (len >> 3) as u8,
                    (len as u8) << 5 | 0x1f,
                    0xfc,
                ]);
                adts.extend_from_slice(&p.data);
            }
            Output::NeedInput => match blocks.next() {
                Some(b) => {
                    let block = PcmBlock::from_interleaved(media, b).ok_or("partial frame")?;
                    if encoder.send(block).is_err() {
                        return Err("block refused".into());
                    }
                }
                None => encoder.finish()?,
            },
            Output::Pending => return Err("unexpected wait".into()),
            Output::End => break,
        }
    }
    let spent = start.elapsed().as_secs_f64();
    let seconds = packets as f64 * 1024. / f64::from(media.sample_rate.get());
    println!(
        "{seconds:.1} s, {:.1} kbit/s, {:.0} x realtime",
        bytes as f64 * 8. / seconds / 1000.,
        seconds / spent
    );
    fs::write(output, adts)?;
    Ok(())
}
