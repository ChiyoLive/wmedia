//! Deterministic live-control and local-motion diagnostic.
//! Run with a fresh output directory. See the benchmark README for decoding.
use clap::Parser;
use std::{
    fs::{self, File},
    io::{BufWriter, Write},
    num::NonZeroU8,
    path::PathBuf,
    time::Instant,
};
use wmedia_core::{Encoder, FramePool, Output, TimeBase, Timestamp, Video};
use wmedia_h264_enc::{H264Config, H264Encoder, Profile, RateControl};

const W: usize = 640;
const H: usize = 360;
const FPS: u32 = 30;

// A high-contrast pattern with line breaks and a neutral background.
fn texture(x: usize, y: usize) -> u8 {
    let mut n = (x as u32).wrapping_mul(0x9e3779b9) ^ (y as u32).wrapping_mul(0x85ebca6b);
    n = (n ^ (n >> 16)).wrapping_mul(0x7feb352d);
    if x % 9 < 7 && y % 19 < 13 && n >> 30 == 0 {
        28
    } else {
        224
    }
}

/// Encode local motion, cuts and bitrate changes, and keep the reconstruction
#[derive(Parser)]
struct Args {
    /// Directory for the results. It must not exist
    #[arg(value_name = "NEW_DIR")]
    dir: PathBuf,
    /// High profile with this number of slices
    slices: Option<NonZeroU8>,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let Args { dir, slices } = Args::parse();
    fs::create_dir(&dir)?;
    let size = Video {
        width: (W as u32).try_into()?,
        height: (H as u32).try_into()?,
    };
    let tb = TimeBase::new(1, FPS).unwrap();
    let mut pool = FramePool::new(size, 1).unwrap();
    let mut csv = BufWriter::new(File::create(dir.join("frames.csv"))?);
    writeln!(csv, "case,frame,idr,qp,bytes,encode_us,y_psnr")?;
    for case in ["local", "cut", "idr", "drop"] {
        let mut stream = BufWriter::new(File::create(dir.join(format!("{case}.264")))?);
        let mut recon = BufWriter::new(File::create(dir.join(format!("{case}.yuv")))?);
        let mode = match case {
            "local" => RateControl::Cqp(26),
            "cut" => RateControl::Cbr {
                bitrate: 3_000_000,
                vbv_size: 480_000,
            },
            _ => RateControl::Cbr {
                bitrate: 2_000_000,
                vbv_size: 2_000_000,
            },
        };
        let (mut bitrate, capacity) = match mode {
            RateControl::Cbr { bitrate, vbv_size } => (u64::from(bitrate), u64::from(vbv_size)),
            _ => (0, 0),
        };
        let mut credit = capacity;
        let mut fraction = 0;
        let mut config = H264Config {
            keyframe_interval: Some(60),
            ..H264Config::basic(mode)
        };
        if let Some(count) = slices {
            config.profile = Profile::High;
            (_, config.tools) = wmedia_bench::video::enc::h264::coding_tools("aq").unwrap();
            config.slices = count.get();
        }
        let mut encoder = H264Encoder::new(config, size, tb, tb)?;
        for t in 0..30 {
            let mut image = pool.try_acquire().unwrap();
            let (plane, stride) = image.plane_mut(0).unwrap();
            for y in 0..H {
                for x in 0..W {
                    plane[y * stride + x] = match case {
                        "local" if (128..448).contains(&x) && (64..288).contains(&y) => {
                            let k = if t < 15 { t } else { 29 - t };
                            texture(x + 11 * k, y + 7 * k)
                        }
                        "local" => 128,
                        "cut" if t < 20 => 128,
                        "cut" => texture(x, y),
                        _ => texture(x, y + 3 * t),
                    };
                }
            }
            for i in [1, 2] {
                image.plane_mut(i).unwrap().0.fill(128);
            }
            let mut frame = image.freeze();
            frame.pts = Some(Timestamp {
                time_base: tb,
                ticks: t as i64,
            });
            if t == 12 && matches!(case, "drop" | "idr") {
                encoder.request_idr();
                if case == "drop" {
                    encoder.set_bitrate(1_000_000)?;
                    bitrate = 1_000_000;
                }
            }
            let source = frame.clone();
            let start = Instant::now();
            encoder
                .send(frame)
                .map_err(|e| format!("{case} frame {t}: {e:?}"))?;
            let Output::Ready(packet) = encoder.receive()? else {
                return Err("expected immediate packet".into());
            };
            let us = start.elapsed().as_micros();
            assert_eq!(packet.timing.pts, Some(t as i64));
            assert_eq!(packet.timing.dts, packet.timing.pts);
            assert_eq!(
                packet.flags.random_access,
                t == 0 || (t == 12 && matches!(case, "drop" | "idr"))
            );
            if capacity != 0 {
                let bits = packet.data.len() as u64 * 8;
                assert!(bits <= credit, "{case} frame {t} over budget");
                fraction += bitrate;
                credit = (credit - bits + fraction / u64::from(FPS)).min(capacity);
                fraction %= u64::from(FPS);
            }
            stream.write_all(&packet.data)?;
            let mut error = 0u64;
            for (p, plane) in encoder.reconstruction().unwrap().iter().enumerate() {
                let width = if p == 0 { W } else { W / 2 };
                for (row, data) in plane.data.chunks_exact(plane.stride).enumerate() {
                    recon.write_all(&data[..width])?;
                    if p == 0 {
                        let original = source.view().plane(0).unwrap();
                        error += data[..width]
                            .iter()
                            .zip(&original.data[row * original.stride..][..width])
                            .map(|(&a, &b)| u64::from(a.abs_diff(b)).pow(2))
                            .sum::<u64>();
                    }
                }
            }
            let psnr = 10. * (255. * 255. * (W * H) as f64 / error as f64).log10();
            writeln!(
                csv,
                "{case},{t},{},{},{},{us},{psnr:.3}",
                packet.flags.random_access,
                encoder.last_qp().unwrap(),
                packet.data.len()
            )?;
        }
        stream.flush()?;
        recon.flush()?;
    }
    csv.flush()?;
    Ok(())
}
