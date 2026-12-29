//! Drives the AAC decoder. `tools/bench.py audio dec aac` measures it.
use crate::Result;
use clap::{Args, Subcommand, ValueEnum};
use std::{
    fs,
    path::PathBuf,
    time::{Duration, Instant},
};
use wmedia_aac::{Aac, AudioSpecificConfig};
use wmedia_audio::aac::AacDecoder;
use wmedia_core::{
    Audio, Bytes, Decoder, Output, Packet, PacketFlags, PacketTiming, PcmBlock, Session,
    StreamDesc, SubmitError, TimeBase,
};

/// What to do with the decoder.
#[derive(Subcommand)]
pub enum Command {
    /// Decode a file and print what it took
    Run(Run),
    /// Decode a file and compare it with the right output
    Compare(Compare),
}

/// Who decodes.
#[derive(Clone, Copy, Default, Eq, PartialEq, ValueEnum)]
enum Backend {
    /// Our decoder
    #[default]
    Software,
    /// Decoder of Windows. It returns mono HE-AAC as stereo
    #[cfg(all(windows, target_pointer_width = "64"))]
    Mf,
}

/// What to decode.
#[derive(Args)]
pub struct Input {
    /// The AudioSpecificConfig and then the access units, each behind its
    /// length in four bytes, big-endian
    stream: PathBuf,
    /// Who decodes
    #[arg(long, value_enum, default_value = "software")]
    backend: Backend,
}

/// Settings of [Command::Run].
#[derive(Args)]
pub struct Run {
    #[command(flatten)]
    input: Input,
    /// Decode the file so many times, each from the start with the same decoder
    #[arg(long, default_value = "1")]
    times: u32,
}

/// Settings of [Command::Compare].
#[derive(Args)]
pub struct Compare {
    #[command(flatten)]
    input: Input,
    /// Interleaved samples with 24 bits, little-endian. It may leave out the
    /// start of the stream
    expected: PathBuf,
}

/// Run a command.
pub fn run(command: &Command) -> Result<()> {
    match command {
        Command::Run(run) => decode(&run.input, run.times, |_| ()),
        Command::Compare(compare) => run_compare(compare),
    }
}

fn split(mut file: &[u8]) -> Result<Vec<&[u8]>> {
    let mut parts = Vec::new();
    while !file.is_empty() {
        let part = file.split_first_chunk().and_then(|(length, rest)| {
            rest.split_at_checked(usize::try_from(u32::from_be_bytes(*length)).ok()?)
        });
        let (part, rest) = part.ok_or("the file ends inside a packet")?;
        parts.push(part);
        file = rest;
    }
    Ok(parts)
}

fn decode(input: &Input, times: u32, output: impl FnMut(&PcmBlock)) -> Result<()> {
    match input.backend {
        Backend::Software => play(&mut AacDecoder::new(), input, times, output),
        #[cfg(all(windows, target_pointer_width = "64"))]
        Backend::Mf => {
            use wmedia_hw::mf;
            let codecs = mf::probe()?;
            let codec = codecs
                .iter()
                .find(|c| c.kind == mf::CodecKind::AacDecoder)
                .ok_or("Windows has no AAC decoder")?;
            play(&mut mf::AacDecoder::new(codec)?, input, times, output)
        }
    }
}

fn play<D>(
    decoder: &mut D,
    input: &Input,
    times: u32,
    mut output: impl FnMut(&PcmBlock),
) -> Result<()>
where
    D: Decoder<Media = Audio, Frame = PcmBlock> + Session<Error: std::error::Error + 'static>,
{
    let file = fs::read(&input.stream)?;
    let parts = split(&file)?;
    let (config, units) = parts.split_first().ok_or("the file is empty")?;
    let config = AudioSpecificConfig::read(config)?;
    let time_base = TimeBase::from_sample_rate(config.media().sample_rate);
    let stream = StreamDesc::for_codec::<Aac>(&config, time_base);
    let (mut samples, mut media, mut inside) = (0, config.media(), Duration::ZERO);
    // After the last unit a decoder can have some sound left.
    let units: Vec<_> = units.iter().map(Some).chain([None]).collect();
    let all = (0..times).flat_map(|_| units.iter().enumerate());
    for (i, unit) in all {
        if i == 0 {
            // The end of a file does not fit in front of its start.
            decoder.reset()?;
        }
        let packet = unit.map(|unit| Packet {
            stream: stream.clone(),
            data: Bytes::copy_from_slice(unit),
            timing: PacketTiming::default(),
            flags: PacketFlags::default(),
        });
        let begin = Instant::now();
        match packet {
            Some(packet) => decoder.send(packet).map_err(|e| match e {
                SubmitError::Failed(_, e) => format!("packet {i} fails: {e}"),
                _ => format!("packet {i} is not taken"),
            })?,
            None => decoder.finish()?,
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
            media = block.media();
            output(&block);
        }
    }
    eprintln!("packets={}", (units.len() - 1) as u64 * u64::from(times));
    eprintln!("samples={samples}");
    eprintln!("sample_rate={}", media.sample_rate);
    eprintln!("channels={}", media.channels);
    eprintln!("codec_seconds={:.6}", inside.as_secs_f64());
    Ok(())
}

fn run_compare(compare: &Compare) -> Result<()> {
    let expected = fs::read(&compare.expected)?;
    let (expected, []) = expected.as_chunks::<3>() else {
        return Err("the right output ends inside a sample".into());
    };
    let mut ours = Vec::<Vec<f32>>::new();
    decode(&compare.input, 1, |block| {
        // Parametric stereo can begin inside a stream. Until then both sides
        // are the same.
        let channels = block.media().channels.get() as usize;
        while ours.len() < channels {
            ours.push(ours.first().cloned().unwrap_or_default());
        }
        for (i, side) in ours.iter_mut().enumerate() {
            side.extend_from_slice(block.channel(i.min(channels - 1)).unwrap_or_default());
        }
    })?;
    // One channel twice, as the decoder of Windows returns it.
    if compare.input.backend != Backend::Software
        && let [left, right] = &ours[..]
        && left == right
        && expected.len() <= left.len()
    {
        ours.pop();
    }
    let channels = ours.len();
    if channels == 0 || expected.is_empty() || !expected.len().is_multiple_of(channels) {
        return Err(format!("the right output does not have {channels} channels").into());
    }
    let missing = ours[0]
        .len()
        .checked_sub(expected.len() / channels)
        .ok_or("the right output is longer")?;
    // On the scale of 16 bits.
    let (mut signal, mut noise) = (0f64, 0f64);
    let (mut largest, mut rms, mut bands) = (0f64, 0f64, 0f64);
    for (channel, side) in ours.iter().enumerate() {
        let right: Vec<_> = expected[channel..].iter().step_by(channels).collect();
        let right = right
            .iter()
            .map(|&&[a, b, c]| f64::from(i32::from_le_bytes([0, a, b, c])) / f64::from(1 << 16));
        let right: Vec<_> = right.collect();
        // The right output has a limited range.
        let side = side[missing..].iter();
        let side: Vec<_> = side
            .map(|&v| (f64::from(v) * 32768.).clamp(-32768., 32768. - 1. / 256.))
            .collect();
        let mut sum = 0.;
        for (a, b) in side.iter().zip(&right) {
            signal += b * b;
            sum += (a - b).powi(2);
            largest = largest.max((a - b).abs());
        }
        noise += sum;
        rms = rms.max((sum / right.len() as f64).sqrt());
        for (a, b) in octaves(side).into_iter().zip(octaves(right)) {
            bands = bands.max((10. * ((a + 1.) / (b + 1.)).log10()).abs());
        }
    }
    eprintln!("missing={missing}");
    eprintln!("snr_db={:.2}", 10. * (signal / noise.max(1e-9)).log10());
    eprintln!("largest={largest:.4}");
    eprintln!("rms={rms:.4}");
    eprintln!("bands_db={bands:.3}");
    Ok(())
}

/// Mean energy in seven bands, each an octave below the one before. Two
/// decoders can only agree on this where a stream asks for random noise.
fn octaves(mut samples: Vec<f64>) -> [f64; 7] {
    let count = samples.len().max(1) as f64;
    std::array::from_fn(|band| {
        let (pairs, _) = samples.as_chunks::<2>();
        let high = pairs.iter().map(|[a, b]| (a - b).powi(2) / 2.).sum::<f64>();
        let low: Vec<_> = pairs.iter().map(|[a, b]| (a + b) / 2f64.sqrt()).collect();
        let rest = samples.iter().map(|v| v * v).sum::<f64>();
        samples = low;
        // The last band has all that is left.
        (if band == 6 { rest } else { high }) / count
    })
}

#[test]
fn files_split_into_packets() {
    let file = [0, 0, 0, 2, 7, 8, 0, 0, 0, 0, 0, 0, 0, 1, 9];
    assert_eq!(split(&file).unwrap(), [&[7, 8][..], &[], &[9]]);
    for cut in [1, 5, 13, 14] {
        assert!(split(&file[..cut]).is_err());
    }
}

#[test]
fn bands_keep_all_energy() {
    let noise: Vec<_> = (0..4096).map(|i| f64::from(i * i % 97) - 48.).collect();
    let energy = noise.iter().map(|v| v * v).sum::<f64>() / 4096.;
    assert!((octaves(noise).iter().sum::<f64>() / energy - 1.).abs() < 1e-9);
}
