//! Five minutes of continuous CBR. Replay ten seconds of CIF I420 at 30 fps.
mod cif;
use cif::{FPS, FRAME_BYTES, W};
use clap::Parser;
use std::{
    fs::{self, File},
    io::{BufWriter, Write},
    path::PathBuf,
    time::Instant,
};
use wmedia_bench::video::enc::h264::coding_tools;
use wmedia_core::{Encoder, FramePool, Output, TimeBase};
use wmedia_h264::nal::split_annex_b;
use wmedia_h264_enc::{H264Config, H264Encoder, Profile, RateControl, Tools};

const STAGE: usize = 75;
const RATES: [u32; 4] = [1_500_000, 750_000, 500_000, 1_200_000];
const VBV: u32 = 1_500_000;

/// Encode five minutes with a changing bitrate
#[derive(Parser)]
struct Args {
    /// Directory for the results. It must not exist
    #[arg(value_name = "NEW_DIR")]
    dir: PathBuf,
    /// 300 frames of packed 352x288 I420
    input: PathBuf,
    /// Coding tools: baseline, cabac, subpel, modes or aq
    #[arg(value_parser = coding_tools)]
    tools: Option<(Profile, Tools)>,
    /// High profile with this number of slices
    slices: Option<u8>,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let Args {
        dir,
        input,
        tools,
        slices,
    } = Args::parse();
    let source = cif::read(input)?;
    let size = cif::size();
    let tb = TimeBase::new(1, FPS as u32).unwrap();
    let mut pool = FramePool::new(size, 1).unwrap();
    let mode = RateControl::Cbr {
        bitrate: RATES[0],
        vbv_size: VBV,
    };
    let (profile, tools) = tools.unwrap_or_default();
    let mut config = H264Config {
        profile,
        keyframe_interval: Some(60),
        tools,
        ..H264Config::basic(mode)
    };
    if let Some(slices) = slices {
        config.profile = Profile::High;
        config.slices = slices;
    }
    let mut encoder = H264Encoder::new(config, size, tb, tb)?;
    fs::create_dir(&dir)?;
    let mut stream = BufWriter::new(File::create(dir.join("stream.264"))?);
    let mut recon = BufWriter::new(File::create(dir.join("recon.yuv"))?);
    let mut latency = BufWriter::new(File::create(dir.join("latency.csv"))?);
    writeln!(latency, "frame,encode_ns,packet_bytes,idr,rate_step")?;
    let mut csv = BufWriter::new(File::create(dir.join("seconds.csv"))?);
    writeln!(
        csv,
        "second,target_bps,bits,filler_bits,min_credit_bits,end_credit_bits"
    )?;
    let mut inputs = source.as_chunks::<FRAME_BYTES>().0.iter().cycle();
    let (mut credit, mut fraction) = (u64::from(VBV), 0);
    println!(
        "target_bps,mean_bps,mean_without_filler_bps,last_10s_bps,min_credit_bits,windows_within_5pct,windows"
    );
    for (stage, bitrate) in RATES.into_iter().enumerate() {
        if stage != 0 {
            encoder.set_bitrate(bitrate)?;
            encoder.request_idr();
        }
        let mut totals = [0u64; STAGE];
        let mut filler = 0;
        let mut minimum = credit;
        for (sec, total) in totals.iter_mut().enumerate() {
            let second = stage * STAGE + sec;
            let mut padding = 0;
            let mut low = credit;
            for f in 0..FPS {
                let t = (second * FPS + f) as i64;
                let frame = cif::frame(&mut pool, inputs.next().unwrap(), t);
                let begin = Instant::now();
                encoder
                    .send(frame)
                    .map_err(|e| format!("frame {t}: {e:?}"))?;
                let Output::Ready(packet) = encoder.receive()? else {
                    return Err("expected immediate packet".into());
                };
                let ns = begin.elapsed().as_nanos();
                writeln!(
                    latency,
                    "{t},{ns},{},{},{}",
                    packet.data.len(),
                    packet.flags.random_access,
                    stage != 0 && sec == 0 && f == 0
                )?;
                assert_eq!(packet.timing.pts, Some(t));
                assert_eq!(packet.timing.dts, Some(t));
                assert_eq!(
                    packet.flags.random_access,
                    (sec * FPS + f).is_multiple_of(60)
                );
                let bits = packet.data.len() as u64 * 8;
                assert!(bits <= credit, "frame {t} exceeds VBV budget");
                credit -= bits;
                low = low.min(credit);
                fraction += u64::from(bitrate);
                credit = (credit + fraction / FPS as u64).min(u64::from(VBV));
                fraction %= FPS as u64;
                *total += bits;
                for nal in split_annex_b(&packet.data)? {
                    if nal[0] & 31 == 12 {
                        // Include the encoder's four-byte Annex B start code.
                        padding += (nal.len() as u64 + 4) * 8;
                    }
                }
                stream.write_all(&packet.data)?;
                for (p, width) in encoder
                    .reconstruction()
                    .unwrap()
                    .iter()
                    .zip([W, W / 2, W / 2])
                {
                    for row in p.data.chunks_exact(p.stride) {
                        recon.write_all(&row[..width])?;
                    }
                }
            }
            minimum = minimum.min(low);
            filler += padding;
            writeln!(csv, "{second},{bitrate},{total},{padding},{low},{credit}")?;
        }
        let sum = totals.iter().sum::<u64>();
        let target = u64::from(bitrate) * 10;
        let within = totals
            .windows(10)
            .filter(|w| w.iter().sum::<u64>().abs_diff(target) * 20 <= target)
            .count();
        println!(
            "{bitrate},{:.1},{:.1},{:.1},{minimum},{within},{}",
            sum as f64 / STAGE as f64,
            (sum - filler) as f64 / STAGE as f64,
            totals[STAGE - 10..].iter().sum::<u64>() as f64 / 10.,
            STAGE - 9
        );
    }
    latency.flush()?;
    csv.flush()?;
    stream.flush()?;
    recon.flush()?;
    Ok(())
}
