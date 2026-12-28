//! Single-threaded integration probes. Write complete outputs only in check mode.
use std::{
    hint::black_box,
    io::{self, Write},
    time::Instant,
};
use wmedia_audio::aac::{AacDecoder, AacEncoder};
use wmedia_core::{
    Audio, Decoder, Encoder, Output, Packet, PcmBlock, PixelFormat, Plane, PlaneMut, Session, Video,
};
use wmedia_opus::{OpusEncoder, OpusEncoderConfig};
use wmedia_scale::{Image, Plan};

fn time<T>(check: bool, name: &str, count: usize, mut run: impl FnMut() -> T) -> T {
    let output = run();
    if !check {
        let start = Instant::now();
        for _ in 0..count {
            black_box(run());
        }
        println!(
            "{name} {}",
            start.elapsed().as_nanos() as f64 / count as f64
        );
    }
    output
}

fn frame(check: bool, width: u32, height: u32, pack: bool) {
    let size = Video::new(width, height).unwrap();
    let n = (width * height) as usize;
    let w = width as usize;
    let y: Vec<u8> = (0..n).map(|i| (i * 31 + i / 19) as u8).collect();
    let a = Image::new(size, PixelFormat::Yuv420p);
    let b = Image::new(size, PixelFormat::Nv12);
    let (src, dst) = if pack { (a, b) } else { (b, a) };
    let plan = Plan::new(src, dst, Default::default()).unwrap();
    let mut out = vec![0; 3 * n / 2];
    let (luma, chroma) = out.split_at_mut(n);
    let mut input = vec![Plane {
        data: &y,
        stride: w,
    }];
    let mut targets = vec![PlaneMut {
        data: luma,
        stride: w,
    }];
    if pack {
        input.push(Plane {
            data: &y[..n / 4],
            stride: w / 2,
        });
        input.push(Plane {
            data: &y[n / 4..n / 2],
            stride: w / 2,
        });
        targets.push(PlaneMut {
            data: chroma,
            stride: w,
        });
    } else {
        input.push(Plane {
            data: &y[..n / 2],
            stride: w,
        });
        let (u, v) = chroma.split_at_mut(n / 4);
        targets.push(PlaneMut {
            data: u,
            stride: w / 2,
        });
        targets.push(PlaneMut {
            data: v,
            stride: w / 2,
        });
    }
    let name = if pack { "pack" } else { "split" };
    time(check, &format!("{name}-{height}p"), 400, || {
        plan.convert(black_box(&input), black_box(&mut targets))
            .unwrap()
    });
    if check {
        io::stdout().write_all(&out).unwrap();
    }
}

fn encode<E: Encoder<Input = PcmBlock, Media = Audio>>(
    mut e: E,
    pcm: &[f32],
    block: usize,
) -> Vec<Packet<Audio>>
where
    E::Error: std::fmt::Debug,
{
    let media = e.stream().media;
    let mut input = pcm.chunks(block * media.channels.get() as usize);
    let mut out = Vec::new();
    loop {
        match e.receive().unwrap() {
            Output::Ready(p) => out.push(p),
            Output::NeedInput => match input.next() {
                Some(b) => e
                    .send(PcmBlock::from_interleaved(media, b).unwrap())
                    .unwrap(),
                None => e.finish().unwrap(),
            },
            Output::End => return out,
            Output::Pending => unreachable!(),
        }
    }
}

fn decode(packets: &[Packet<Audio>]) -> Vec<PcmBlock> {
    let mut d = AacDecoder::new();
    let mut input = packets.iter();
    let mut out = vec![];
    loop {
        match d.receive().unwrap() {
            Output::Ready(p) => out.push(p),
            Output::NeedInput => match input.next() {
                Some(p) => d.send(p.clone()).unwrap(),
                None => d.finish().unwrap(),
            },
            Output::End => return out,
            Output::Pending => unreachable!(),
        }
    }
}

fn save(packets: &[Packet<Audio>]) {
    assert!(!packets.is_empty());
    let mut out = io::stdout().lock();
    for p in packets {
        out.write_all(&(p.data.len() as u32).to_le_bytes()).unwrap();
        out.write_all(&p.data).unwrap();
    }
}

fn check_analysis(format: Audio, mut config: OpusEncoderConfig, pcm: &[f32]) {
    use wmedia_opus::FrameDuration::*;
    for duration in [Ms2_5, Ms5, Ms10, Ms20, Ms40, Ms60, Ms80, Ms100, Ms120] {
        config.frame_duration = duration;
        let samples = duration.samples() as usize;
        let size = samples * format.channels.get() as usize;
        let complete = pcm.len() / size * size;
        // Six bypasses the analysis. Seven enables it. Ten is the default.
        for complexity in [6, 7, 10] {
            config.complexity = complexity;
            let encoder = OpusEncoder::with_config(format, config).unwrap();
            let priming = encoder.lookahead() as usize;
            let packets = encode(encoder, &pcm[..complete], samples);
            assert_eq!(packets.len(), complete / size + priming.div_ceil(samples));
            save(&packets);
        }
    }
}

fn main() {
    let mode = std::env::args().nth(1).unwrap();
    let check = mode == "check";
    if mode != "opus-check" {
        for (w, h) in [(1280, 720), (1920, 1080)] {
            frame(check, w, h, true);
            frame(check, w, h, false);
        }
    }
    for channels in [1u32, 2] {
        let format = Audio {
            sample_rate: 48000.try_into().unwrap(),
            channels: channels.try_into().unwrap(),
        };
        // Deterministic pulse train with varying period and noise bursts.
        let mut seed = 91u32;
        let pcm: Vec<_> = (0..96000 * channels)
            .map(|i| {
                let t = i / channels;
                let period = 180 + (t / 1200) % 40 + i % channels * 17;
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let noise = seed as i32 as f32 / 2147483648.;
                (t % period) as f32 / period as f32 * 0.6 - 0.3
                    + noise * if t % 7000 < 500 { 0.35 } else { 0.015 }
            })
            .collect();
        let (config, name) = if channels == 1 {
            (OpusEncoderConfig::voice(24000), "opus-voice")
        } else {
            (OpusEncoderConfig::audio(128000), "opus-audio")
        };
        if mode == "opus-check" {
            check_analysis(format, config, &pcm);
            continue;
        }
        let packets = time(check, name, 4, || {
            encode(OpusEncoder::with_config(format, config).unwrap(), &pcm, 960)
        });
        if check {
            save(&packets);
        }
        if channels == 2 {
            let packets = time(check, "aac-encode", 3, || {
                encode(AacEncoder::new(format, 128000).unwrap(), &pcm, 1024)
            });
            let blocks = time(check, "aac-decode", 15, || decode(&packets));
            if check {
                save(&packets);
                assert!(!blocks.is_empty());
                let mut out = io::BufWriter::new(io::stdout().lock());
                for block in blocks {
                    for c in 0..2 {
                        for sample in block.channel(c).unwrap() {
                            out.write_all(&sample.to_le_bytes()).unwrap();
                        }
                    }
                }
                out.flush().unwrap();
            }
        }
    }
}
