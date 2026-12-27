//! Load test input before timing. Keep the loss schedule identical across
//! rounds, and separate transport loss from the encoder's estimate of it.

use super::Input;
use crate::Result;
use clap::Args;
use std::{
    fs::{self, File},
    io::{BufWriter, Write},
    num::NonZeroU32,
    path::PathBuf,
    time::{Duration, Instant},
};
use wmedia_core::{Audio, Decoder, Encoder, Output, Packet, PcmBlock, Session};
use wmedia_opus::{DecodeSource, Mode, OpusDecoder, OpusEncoder, OpusPacket};

/// Settings for a single-thread round-trip measurement.
#[derive(Args)]
pub struct Measure {
    #[command(flatten)]
    input: Input,
    /// Repeat the same input and report the median time for each direction
    #[arg(long, default_value = "3")]
    rounds: NonZeroU32,
    /// Percentage of packets to drop after encoding
    #[arg(long, default_value="0", value_parser=clap::value_parser!(u8).range(0..=100))]
    simulate_loss: u8,
    /// Drop groups of this many consecutive packets at a time
    #[arg(long, default_value = "1")]
    burst: NonZeroU32,
    /// Reproducible loss schedule
    #[arg(long, default_value = "6716")]
    seed: u64,
    /// Conceal losses immediately without waiting for a possible FEC copy
    #[arg(long)]
    plc_only: bool,
    /// Estimated overhead per generated packet, including short DTX packets
    #[arg(long, default_value = "0")]
    header_bytes: u16,
    /// Save aligned interleaved f32 PCM at 48 kHz to a new file
    #[arg(long)]
    decoded: Option<PathBuf>,
}

struct Coded {
    packet: Packet<Audio>,
    range: u32,
    dtx: bool,
}

fn encode(encoder: &mut OpusEncoder, input: &[PcmBlock]) -> Result<(Vec<Coded>, Duration)> {
    encoder.reset()?;
    let mut elapsed = Duration::ZERO;
    let mut packets = Vec::with_capacity(input.len() + 3);
    let mut blocks = input.iter();
    loop {
        let start = Instant::now();
        let step = encoder.receive()?;
        elapsed += start.elapsed();
        match step {
            Output::Ready(packet) => packets.push(Coded {
                packet,
                range: encoder.final_range(),
                dtx: encoder.in_dtx(),
            }),
            Output::NeedInput => {
                if let Some(block) = blocks.next() {
                    let block = block.clone();
                    let start = Instant::now();
                    encoder
                        .send(block)
                        .map_err(|_| "Opus encoder rejected PCM")?;
                    elapsed += start.elapsed();
                } else {
                    encoder.finish()?;
                }
            }
            Output::End => return Ok((packets, elapsed)),
            Output::Pending => return Err("unexpected wait for Opus encoder".into()),
        }
    }
}

fn losses(count: usize, percent: u8, burst: usize, seed: u64) -> Vec<bool> {
    let mut loss = vec![false; count];
    let mut groups: Vec<_> = (0..count).step_by(burst).collect();
    let erased = (groups.len() * usize::from(percent) + 50) / 100;
    // A partial Fisher–Yates shuffle chooses a fixed number of groups.
    let mut state = seed;
    for i in 0..erased {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let j = i + (state >> 32) as usize % (groups.len() - i);
        groups.swap(i, j);
        let start = groups[i];
        loss[start..start.saturating_add(burst).min(count)].fill(true);
    }
    loss
}

#[derive(Default)]
struct Decoded {
    blocks: Vec<PcmBlock>,
    fec_attempts: usize,
    fec_samples: usize,
    plc_samples: usize,
}

fn decode(
    decoder: &mut OpusDecoder,
    packets: &[Coded],
    dropped: &[bool],
    plc_only: bool,
) -> Result<(Decoded, Duration)> {
    decoder.reset()?;
    let mut elapsed = Duration::ZERO;
    let mut decoded = Decoded {
        blocks: Vec::with_capacity(packets.len()),
        ..Decoded::default()
    };
    for (i, coded) in packets.iter().enumerate() {
        if dropped[i] {
            let samples = coded.packet.timing.duration.ok_or("no duration")?;
            let start = Instant::now();
            decoder.lost(u32::try_from(samples)?)?;
            elapsed += start.elapsed();
            if !plc_only {
                continue;
            }
        } else {
            let packet = coded.packet.clone();
            let start = Instant::now();
            decoder
                .send(packet)
                .map_err(|_| format!("Opus decoder rejected packet {i}"))?;
            elapsed += start.elapsed();
        }
        drain(decoder, &mut elapsed, &mut decoded)?;
        if !dropped[i] && decoder.final_range() != coded.range {
            return Err(format!("range mismatch at packet {i}").into());
        }
    }
    decoder.finish()?;
    drain(decoder, &mut elapsed, &mut decoded)?;
    Ok((decoded, elapsed))
}

fn drain(decoder: &mut OpusDecoder, elapsed: &mut Duration, decoded: &mut Decoded) -> Result<()> {
    loop {
        let start = Instant::now();
        let step = decoder.receive()?;
        *elapsed += start.elapsed();
        match step {
            Output::Ready(b) => {
                match decoder.last_source() {
                    Some(DecodeSource::Fec) => {
                        decoded.fec_attempts += 1;
                        decoded.fec_samples += b.frames();
                    }
                    Some(DecodeSource::Plc) => decoded.plc_samples += b.frames(),
                    Some(DecodeSource::Packet) => {}
                    _ => return Err("missing Opus playout source".into()),
                }
                decoded.blocks.push(b);
            }
            Output::NeedInput | Output::End => return Ok(()),
            Output::Pending => return Err("unexpected wait for Opus decoder".into()),
        }
    }
}

fn interleave(blocks: &[PcmBlock], channels: usize) -> Result<Vec<f32>> {
    let mut out = Vec::new();
    for b in blocks {
        let left = b.channel(0).ok_or("missing channel")?;
        if channels == 1 {
            out.extend_from_slice(left);
        } else {
            let right = b.channel(1).ok_or("missing channel")?;
            out.extend(left.iter().zip(right).flat_map(|(&l, &r)| [l, r]));
        }
    }
    if out.iter().any(|v| !v.is_finite()) {
        return Err("non-finite PCM".into());
    }
    Ok(out)
}

fn snr(x: &[f32], y: &[f32], channels: usize) -> (Option<f64>, Option<f64>) {
    let (mut signal, mut error) = (0., 0.);
    let mut active = Vec::new();
    // Fixed 20 ms windows keep the percentile comparable across packet sizes.
    for (a, b) in x.chunks(960 * channels).zip(y.chunks(960 * channels)) {
        let (mut power, mut noise) = (0., 0.);
        for (&s, &t) in a.iter().zip(b) {
            let (s, t) = (f64::from(s), f64::from(t));
            power += s * s;
            noise += (s - t) * (s - t);
        }
        signal += power;
        error += noise;
        if a.len() == 960 * channels && power > a.len() as f64 * 10f64.powf(-4.5) {
            active.push(10. * (power / noise).log10());
        }
    }
    active.sort_unstable_by(f64::total_cmp);
    let p05 = active
        .get(active.len().div_ceil(20).saturating_sub(1))
        .copied();
    ((signal > 0.).then(|| 10. * (signal / error).log10()), p05)
}

fn median(times: &mut [Duration]) -> f64 {
    times.sort_unstable();
    (times[times.len() / 2].as_secs_f64() + times[(times.len() - 1) / 2].as_secs_f64()) * 0.5
}

/// Print a reproducible measurement. All size figures count payloads before loss.
pub(super) fn run(args: &Measure) -> Result<()> {
    let mut encoder = args.input.encoder()?;
    let media = encoder.stream().media;
    let mut decoder = OpusDecoder::new(media)?;
    let channels = media.channels.get() as usize;
    let n = args.input.frame_ms.samples() as usize;
    let source = fs::read(&args.input.input)?;
    if source.is_empty() || !source.len().is_multiple_of(4 * channels) {
        return Err("expected a nonempty whole number of interleaved frames".into());
    }
    let samples: Vec<_> = source
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&x| f32::from_le_bytes(x))
        .collect();
    drop(source);
    if samples.iter().any(|x| !x.is_finite()) {
        return Err("non-finite input".into());
    }
    let input = samples
        .chunks(n * channels)
        .map(|chunk| PcmBlock::from_interleaved(media, chunk).ok_or("invalid input"))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mut enc = Vec::new();
    let mut dec = Vec::new();
    let mut result = None;
    for round in 1..=args.rounds.get() {
        let (packets, spent) = encode(&mut encoder, &input)?;
        enc.push(spent);
        let dropped = losses(
            packets.len(),
            args.simulate_loss,
            args.burst.get() as usize,
            args.seed,
        );
        let (playout, spent) = decode(&mut decoder, &packets, &dropped, args.plc_only)?;
        dec.push(spent);
        if round == args.rounds.get() {
            result = Some((packets, dropped, playout));
        }
    }
    let (packets, dropped, playout) = result.ok_or("no measurement")?;
    let decoded = interleave(&playout.blocks, channels)?;
    let skip = encoder.lookahead() as usize * channels;
    if decoded.len() != packets.len() * n * channels
        || decoded.len() < skip + samples.len()
        || decoded.len() >= skip + samples.len() + n * channels
    {
        return Err("unexpected decoded duration".into());
    }
    let aligned = &decoded[skip..skip + samples.len()];
    let (total, p05) = snr(&samples, aligned, channels);
    let mut sizes = Vec::with_capacity(packets.len());
    let (mut lbrr, mut dtx, mut silk, mut hybrid, mut celt) = (0, 0, 0, 0, 0);
    let mut copies = 0;
    for (i, coded) in packets.iter().enumerate() {
        let view = OpusPacket::parse(&coded.packet.data)?;
        if view.info().samples() as usize != n {
            return Err("wrong packet duration".into());
        }
        sizes.push(coded.packet.data.len());
        if view.has_fec() {
            lbrr += 1;
            copies += usize::from(i > 0 && dropped[i - 1] && !dropped[i]);
        }
        dtx += usize::from(coded.dtx && view.frames().all(|frame| frame.is_empty()));
        match view.info().mode {
            Mode::Celt => celt += 1,
            Mode::Silk => silk += 1,
            Mode::Hybrid => hybrid += 1,
        }
    }
    if let Some(path) = &args.decoded {
        let mut writer = BufWriter::new(File::create_new(path)?);
        for value in aligned {
            writer.write_all(&value.to_le_bytes())?;
        }
        writer.flush()?;
    }
    let seconds = samples.len() as f64 / channels as f64 / 48000.;
    sizes.sort_unstable();
    let bytes = sizes.iter().sum::<usize>();
    let max = sizes.last().ok_or("encoder produced no packets")?;
    let p95 = sizes[sizes.len() - 1 - sizes.len() / 20];
    let sent = bytes as f64 + f64::from(args.header_bytes) * packets.len() as f64;
    let lost = dropped.iter().filter(|&&d| d).count();
    if playout.fec_samples + playout.plc_samples != lost * n || playout.fec_attempts > copies {
        return Err("inconsistent Opus loss accounting".into());
    }
    let value = |v: Option<f64>| v.map_or_else(|| "n/a".to_owned(), |db| format!("{db:.3}"));
    println!("source_seconds={seconds:.6}");
    println!("lookahead={}", encoder.lookahead());
    println!("packets={}", packets.len());
    println!("bytes={bytes}");
    println!("payload_kbps={:.3}", bytes as f64 * 0.008 / seconds);
    println!("max_payload_bytes={max}\np95_payload_bytes={p95}");
    println!("header_bytes={}", args.header_bytes);
    println!("estimated_kbps={:.3}", sent * 0.008 / seconds);
    println!(
        "pcm16_ratio={:.3}",
        samples.len() as f64 * 2. / bytes as f64
    );
    println!("silk_packets={silk}\nhybrid_packets={hybrid}\ncelt_packets={celt}");
    println!("fec_packets={lbrr}\ndtx_packets={dtx}\nlost_packets={lost}");
    println!("received_fec_after_loss={copies}");
    println!("fec_attempts={}", playout.fec_attempts);
    println!("fec_attempt_samples={}", playout.fec_samples);
    println!("plc_samples={}", playout.plc_samples);
    println!(
        "loss_percent={:.3}",
        100. * lost as f64 / packets.len() as f64
    );
    println!("snr_db={}", value(total));
    println!("active_p05_db={}", value(p05));
    let encode = median(&mut enc);
    let decode = median(&mut dec);
    println!("encode_seconds={encode:.6}\ndecode_seconds={decode:.6}");
    println!("encode_realtime={:.2}", seconds / encode);
    println!("decode_realtime={:.2}", seconds / decode);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_seed_and_bursts() {
        let schedule = losses(300, 10, 3, 71);
        assert_eq!(schedule, losses(300, 10, 3, 71));
        assert_ne!(schedule, losses(300, 10, 3, 72));
        assert_eq!(schedule.iter().filter(|&&v| v).count(), 30);
        assert!(
            schedule
                .as_chunks::<3>()
                .0
                .iter()
                .all(|[a, b, c]| a == b && b == c)
        );
        assert_eq!(losses(5, 100, 3, 4), vec![true; 5]);
        assert_eq!(losses(5, 0, 1, 4), vec![false; 5]);
    }

    #[test]
    fn silent_windows_do_not_improve_the_percentile() {
        let x = [vec![0.; 960], vec![1.; 960]].concat();
        let y = [vec![0.; 960], vec![0.5; 960]].concat();
        let (total, p05) = snr(&x, &y, 1);
        assert!((total.unwrap() - 6.0206).abs() < 1e-4);
        assert_eq!(total, p05);
        assert_eq!(snr(&[0.; 960], &[0.; 960], 1), (None, None));
    }
}
