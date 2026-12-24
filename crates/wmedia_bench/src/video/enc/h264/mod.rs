//! Drives the H.264 encoder. All reference tools run as separate processes.
mod track;

use crate::{Point, Result, bd_rate};
use std::{
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};
use wmedia_core::{Encoder, FramePool, Output, Session, TimeBase, Timestamp, Video};
use wmedia_h264_enc::{
    EncodingMode, H264Config, H264Encoder, PReferences, Profile, RateControl, SearchTuning, Tools,
};

/// Cumulative tool configurations used in the P2.2 probes and soak test,
/// each with the lowest profile that has them.
pub fn coding_tools(name: &str) -> Option<(Profile, Tools)> {
    let none = Tools::default();
    let subpel = Tools {
        subpixel: true,
        ..none
    };
    let modes = Tools {
        mode_decision: true,
        ..subpel
    };
    Some(match name {
        "baseline" => (Profile::Baseline, none),
        "cabac" => (Profile::Main, none),
        "subpel" => (Profile::Main, subpel),
        "modes" => (Profile::Main, modes),
        "aq" => (
            Profile::Main,
            Tools {
                spatial_aq: true,
                ..modes
            },
        ),
        _ => return None,
    })
}

const DEFAULT_WORKERS: u8 = if cfg!(all(feature = "rayon", not(target_arch = "wasm32"))) {
    4
} else {
    1
};

struct Run {
    dir: PathBuf,
    size: Video,
    interval: TimeBase,
    frames: u32,
    log: File,
    vmaf: bool,
    keyint: u32,
    profile: Profile,
    tools: Tools,
    track: EncodingMode,
    tuning: SearchTuning,
    live_budget: Option<std::time::Duration>,
    b_frames: u8,
    pyramid: bool,
    parallel_lookahead: bool,
    parallel_b: bool,
    frame_depth: u8,
    mb_tree: bool,
    rdo: bool,
    angular: bool,
    slices: Option<std::num::NonZeroU8>,
    workers: std::num::NonZeroU8,
    preset: String,
}

// FramePool stores exactly height rows per plane. A large contiguous
// read can go straight into the frame without staging each row in the
// BufReader. For cropped inputs the source has no stride padding.
fn read_plane(
    input: &mut impl Read,
    data: &mut [u8],
    stride: usize,
    width: usize,
) -> std::io::Result<()> {
    if stride == width {
        return input.read_exact(data);
    }
    for row in data.chunks_exact_mut(stride) {
        input.read_exact(&mut row[..width])?;
    }
    Ok(())
}

impl Run {
    fn planes(&self) -> [(usize, usize); 3] {
        let (w, h) = (
            self.size.width.get() as usize,
            self.size.height.get() as usize,
        );
        [(w, h), (w / 2, h / 2), (w / 2, h / 2)]
    }

    fn frame_len(&self) -> usize {
        self.planes().iter().map(|(w, h)| w * h).sum()
    }

    fn prepare(&mut self, source: Option<&Path>) -> Result<()> {
        let mut output = BufWriter::new(File::create(self.dir.join("source.yuv"))?);
        let mut input = source.map(File::open).transpose()?;
        let mut bytes = vec![0u8; self.frame_len()];
        let mut hash = 0xcbf29ce484222325u64;
        for t in 0..self.frames as usize {
            if let Some(f) = &mut input {
                f.read_exact(&mut bytes)?;
            } else {
                // Deterministic moving edges, chroma ramps and low-amplitude texture.
                let mut cursor = 0;
                for (p, (w, h)) in self.planes().into_iter().enumerate() {
                    for y in 0..h {
                        for x in 0..w {
                            let u = x.wrapping_add(t * 3);
                            let texture = ((u * 13) ^ (y * 23) ^ (u * y)) % 13;
                            bytes[cursor] = match p {
                                0 => {
                                    (16 + (u / 32 + y / 24) % 2 * 60 + (u + 2 * y) % 144 + texture)
                                        as u8
                                }
                                1 => (48 + (u + 2 * y) % 160) as u8,
                                _ => (80 + (u / 10 + y / 9) % 2 * 96) as u8,
                            };
                            cursor += 1;
                        }
                    }
                }
            }
            for b in &bytes {
                hash = (hash ^ u64::from(*b)).wrapping_mul(0x100000001b3);
            }
            output.write_all(&bytes)?;
        }
        output.flush()?;
        writeln!(
            self.log,
            "source={source:?} fnv1a64={hash:016x} size={:?} frames={} fps={}",
            self.size,
            self.frames,
            fps_text(self.interval)
        )?;
        Ok(())
    }

    fn command(&mut self, program: &str, args: &[&str]) -> Result<String> {
        writeln!(self.log, "{program} {args:?}")?;
        let out = Command::new(program)
            .args(args)
            .current_dir(&self.dir)
            .output()
            .map_err(|e| format!("cannot launch {program}: {e}"))?;
        let log = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        writeln!(self.log, "{log}")?;
        if !out.status.success() {
            return Err(format!("{program} failed: {log}").into());
        }
        Ok(log)
    }

    fn encode(
        &self,
        mode: RateControl,
        path: &str,
        direct: Option<&Path>,
        verify: bool,
    ) -> Result<f64> {
        let base = self.interval;
        if self.keyint == 1 && !matches!(mode, RateControl::Cqp(_)) {
            return Err("intra requires CQP".into());
        }
        #[cfg(not(all(feature = "rayon", not(target_arch = "wasm32"))))]
        {
            if needs_bounded_pool(self) {
                return Err("a bounded pool requires a native build with the rayon feature".into());
            }
            if self.parallel_b || self.parallel_lookahead {
                return Err("parallel input requires native rayon".into());
            }
        }
        let mut config = H264Config {
            mode: self.track,
            // Independent slices use High where the tool set has CABAC.
            profile: match self.profile {
                Profile::Main if self.slices.is_some() => Profile::High,
                profile => profile,
            },
            keyframe_interval: Some(self.keyint),
            slices: self.slices.map_or(1, |n| n.get()),
            tools: Tools {
                directional_intra: self.angular,
                rdo: self.rdo,
                temporal_aq: self.mb_tree,
                deblocking: self.keyint > 1 || self.slices.is_some(),
                ..self.tools
            },
            b_frames: self.b_frames,
            b_pyramid: self.b_frames > 0 && self.pyramid,
            p_references: if self.tuning.motion.older_threshold.is_some() {
                PReferences::Two
            } else {
                PReferences::Auto
            },
            search: self.tuning,
            search_budget: self.live_budget,
            parallel_lookahead: self.parallel_lookahead,
            parallel_b_frames: self.parallel_b,
            ..H264Config::basic(mode)
        };
        config.threads.pictures = Some(self.frame_depth);
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        if !matches!(mode, RateControl::Cqp(_))
            && self.slices.is_some_and(|n| {
                n.get() > 1
                    || self.workers.get() > 1
                    || self.parallel_b
                    || self.parallel_lookahead
                    || self.frame_depth > 0
            })
        {
            let workers = usize::from(self.workers.get());
            let pool = rayon_core::ThreadPoolBuilder::new()
                .num_threads(workers)
                .build()?;
            if pool.current_num_threads() != workers {
                return Err("unexpected slice pool size".into());
            }
            config.threads.pool = Some(pool.into());
        }
        let mut encoder = H264Encoder::new(config, self.size, base, base)?;
        let depth = self.track.lookahead();
        if direct.is_some() {
            eprintln!(
                "track workers={} slices={} lookahead={depth} keyint={}",
                self.workers,
                self.slices.map_or(1, |n| n.get()),
                self.keyint
            );
        }
        let mut submitted = std::collections::VecDeque::with_capacity(depth + 1);
        let mut pool = FramePool::new(self.size, depth + 1).ok_or("cannot allocate input")?;
        let source = self.dir.join("source.yuv");
        let mut input = BufReader::new(File::open(direct.unwrap_or(&source))?);
        let mut file = BufWriter::new(File::create(self.dir.join(path))?);
        let mut recon = if verify {
            Some(BufWriter::new(File::create(self.dir.join("recon.yuv"))?))
        } else {
            None
        };
        let name = match mode {
            RateControl::Cqp(qp) => format!("latency_{qp}.csv"),
            _ => "latency.csv".into(),
        };
        let mut timings = BufWriter::new(File::create(self.dir.join(name))?);
        if depth == 0 {
            writeln!(timings, "frame,encode_ns,packet_bytes,pts,dts,idr,slice_qp")?;
        } else {
            writeln!(
                timings,
                "frame,encode_ns,packet_bytes,pts,dts,idr,latency_ns,in_flight,slice_qp"
            )?;
        }
        let mut elapsed = std::time::Duration::ZERO;
        let mut t = 0;
        let mut last_idr = 0;
        let mut reduced_search = 0u32;
        for n in 0..u64::from(self.frames) + depth.min(self.frames as usize) as u64 {
            let sending = n < u64::from(self.frames);
            let start;
            if sending {
                let mut frame = pool.try_acquire().ok_or("pool exhausted")?;
                for (i, (width, _)) in self.planes().into_iter().enumerate() {
                    let (data, stride) = frame.plane_mut(i).ok_or("missing plane")?;
                    read_plane(&mut input, data, stride, width)?;
                }
                let mut frame = frame.freeze();
                frame.pts = Some(Timestamp {
                    ticks: n as i64,
                    time_base: base,
                });
                start = Instant::now();
                encoder
                    .send(frame)
                    .map_err(|e| format!("input rejected: {e:?}"))?;
                submitted.push_back((n as i64, start));
            } else {
                start = Instant::now();
                if n == u64::from(self.frames) {
                    encoder.finish()?;
                }
            }
            let pending = encoder.in_flight();
            let reduced = self.live_budget.is_some()
                && encoder.effective_motion_tuning().diamond_iterations
                    < self.tuning.motion.diamond_iterations;
            let output = encoder.receive()?;
            let duration = start.elapsed();
            elapsed += duration;
            let Output::Ready(packet) = output else {
                if sending && n < depth as u64 && matches!(output, Output::NeedInput) {
                    continue;
                }
                return Err("unexpected output or drain state".into());
            };
            reduced_search += u32::from(reduced);
            let pts = packet.timing.pts.ok_or("missing PTS")?;
            let index = submitted
                .iter()
                .position(|&(p, _)| p == pts)
                .ok_or("duplicate or unknown output PTS")?;
            let latency = submitted.remove(index).unwrap().1.elapsed();
            let dts = packet.timing.dts.ok_or("missing DTS")?;
            #[cfg(feature = "residual-stats")]
            if let Some([intra, small, large, chroma]) = encoder.residual_bits_q8() {
                eprintln!("residual_q8,{t},{pts},{intra},{small},{large},{chroma}");
            }
            let idr = packet.flags.random_access;
            let required = t == 0 || t - last_idr >= self.keyint;
            if pts.abs_diff(i64::from(t)) > u64::from(self.b_frames)
                || (idr && pts != i64::from(t))
                || dts != i64::from(t) - i64::from(self.b_frames > 0) - i64::from(self.pyramid)
                || (required && !idr)
                || (depth == 0 && idr != required)
            {
                return Err(format!("unexpected timing or access flag at frame {t}").into());
            }
            if idr {
                last_idr = t;
            }
            write!(
                timings,
                "{t},{},{},{pts},{dts},{idr}",
                duration.as_nanos(),
                packet.data.len()
            )?;
            if depth > 0 {
                write!(timings, ",{},{pending}", latency.as_nanos())?;
            }
            let qp = encoder.last_qp().ok_or("missing slice QP")?;
            #[cfg(feature = "residual-stats")]
            {
                let s = encoder.picture_stats().ok_or("missing diagnostics")?;
                let kind = match (idr, s.bidirectional, s.reference) {
                    (true, _, _) => "I",
                    (_, true, true) => "Bref",
                    (_, true, false) => "B",
                    (_, false, true) => "P",
                    _ => "D",
                };
                let [intra, small, large, chroma] = s.residual_q8;
                eprintln!(
                    "picture,{t},{pts},{kind},{},{qp},{},{},{},{},{},{},{},{},{},{},{},{intra},{small},{large},{chroma}",
                    s.initial_qp,
                    s.retries,
                    packet.data.len(),
                    s.blocks,
                    s.skips,
                    s.intra,
                    s.coded,
                    s.large,
                    s.searches,
                    s.rounds,
                    s.improvements,
                    s.refinements,
                );
            }
            writeln!(timings, ",{qp}")?;
            t += 1;
            file.write_all(&packet.data)?;
            let Some(recon) = &mut recon else { continue };
            if self.b_frames > 0 {
                use std::io::{Seek, SeekFrom};
                recon.seek(SeekFrom::Start(pts as u64 * self.frame_len() as u64))?;
            }
            for (p, (width, _)) in encoder
                .reconstruction()
                .ok_or("missing reconstruction")?
                .iter()
                .zip(self.planes())
            {
                for row in p.data.chunks_exact(p.stride) {
                    recon.write_all(&row[..width])?;
                }
            }
        }
        encoder.finish()?;
        if t != self.frames || !submitted.is_empty() || !matches!(encoder.receive()?, Output::End) {
            return Err("encoder did not drain".into());
        }
        if let Some(target) = self.live_budget {
            eprintln!(
                "live_budget_us={} reduced_search_pictures={reduced_search}",
                target.as_micros()
            );
        }
        if let Some(mut recon) = recon {
            recon.flush()?;
        }
        file.flush()?;
        timings.flush()?;
        Ok(f64::from(self.frames) / elapsed.as_secs_f64())
    }

    fn verify(&self, ours: bool) -> Result<()> {
        let path = self.dir.join("decoded.yuv");
        let len = u64::from(self.frames) * self.frame_len() as u64;
        if fs::metadata(&path)?.len() != len {
            return Err("decoded size mismatch".into());
        }
        if ours {
            let mut decoded = File::open(path)?;
            let mut recon = File::open(self.dir.join("recon.yuv"))?;
            let mut a = vec![0; self.frame_len()];
            let mut b = a.clone();
            for t in 0..self.frames {
                decoded.read_exact(&mut a)?;
                recon.read_exact(&mut b)?;
                if let Some(i) = a.iter().zip(&b).position(|(a, b)| a != b) {
                    return Err(format!("reconstruction mismatch at frame {t}, byte {i}").into());
                }
            }
        }
        Ok(())
    }

    fn measure(&mut self, qp: u8, ours: bool) -> Result<Sample> {
        let size = format!("{}x{}", self.size.width, self.size.height);
        let rate = fps_text(self.interval);
        let name = if ours { "wmedia" } else { "x264" };
        let path = format!("{name}_{qp}.264");
        let fps = if ours {
            self.encode(RateControl::Cqp(qp), &path, None, true)?
        } else {
            let threads = self.slices.map_or(1, |n| n.get()).to_string();
            let preset = self.preset.clone();
            let log = self.command(
                "x264",
                &[
                    "--preset",
                    &preset,
                    "--tune",
                    "zerolatency",
                    "--profile",
                    if self.slices.is_some() {
                        "high"
                    } else {
                        "baseline"
                    },
                    "--keyint",
                    &self.keyint.to_string(),
                    "--threads",
                    &threads,
                    "--qp",
                    &qp.to_string(),
                    "--ipratio",
                    "1",
                    if self.keyint > 1 {
                        "--no-scenecut"
                    } else {
                        "--no-deblock"
                    },
                    "--fps",
                    &rate,
                    "--input-res",
                    &size,
                    "--input-csp",
                    "i420",
                    "--no-progress",
                    "-o",
                    &path,
                    "source.yuv",
                ],
            )?;
            log.rsplit_once(" fps,")
                .and_then(|(s, _)| s.split_whitespace().last())
                .ok_or("missing x264 speed")?
                .parse()?
        };
        let (ticks, scale) = self.interval.ratio();
        let kbps = fs::metadata(self.dir.join(&path))?.len() as f64 * 8. * f64::from(scale)
            / f64::from(ticks)
            / 1000.
            / f64::from(self.frames);
        self.command(
            "ffmpeg",
            &[
                "-v",
                "error",
                "-xerror",
                "-err_detect",
                "explode",
                "-f",
                "h264",
                "-i",
                &path,
                "-fps_mode",
                "passthrough",
                "-pix_fmt",
                "yuv420p",
                "-f",
                "rawvideo",
                "-y",
                "decoded.yuv",
            ],
        )?;
        self.verify(ours)?;
        let filters = if self.vmaf && self.slices.is_some() {
            "[0:v]split=3[d0][d1][d2];[1:v]split=3[r0][r1][r2];[d0][r0]psnr;[d1][r1]ssim;[d2][r2]libvmaf=n_threads=4"
        } else if self.vmaf {
            "[0:v]split=3[d0][d1][d2];[1:v]split=3[r0][r1][r2];[d0][r0]psnr;[d1][r1]ssim;[d2][r2]libvmaf"
        } else {
            "[0:v]split[d0][d1];[1:v]split[r0][r1];[d0][r0]psnr;[d1][r1]ssim"
        };
        let log = self.command(
            "ffmpeg",
            &[
                "-nostats",
                "-hide_banner",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "yuv420p",
                "-s",
                &size,
                "-framerate",
                &rate,
                "-i",
                "decoded.yuv",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "yuv420p",
                "-s",
                &size,
                "-framerate",
                &rate,
                "-i",
                "source.yuv",
                "-filter_complex",
                filters,
                "-f",
                "null",
                "-",
            ],
        )?;
        let metric = |key: &str| -> Result<f64> {
            Ok(log
                .rsplit_once(key)
                .and_then(|(_, v)| v.split_whitespace().next())
                .ok_or_else(|| format!("missing {key}"))?
                .parse()?)
        };
        Ok(Sample {
            fps,
            kbps,
            psnr: metric("average:")?,
            ssim: metric("All:")?,
            vmaf: if self.vmaf {
                Some(metric("VMAF score:")?)
            } else {
                None
            },
        })
    }
}

struct Sample {
    fps: f64,
    kbps: f64,
    psnr: f64,
    ssim: f64,
    vmaf: Option<f64>,
}

fn bd_text(reference: &[Sample], candidate: &[Sample], quality: fn(&Sample) -> f64) -> String {
    let curve = |samples: &[Sample]| {
        samples
            .iter()
            .map(|s| Point {
                rate: s.kbps,
                quality: quality(s),
            })
            .collect::<Vec<_>>()
    };
    bd_rate(&curve(reference), &curve(candidate))
        .map_or_else(|| "n/a".into(), |d| format!("{d:+.3}"))
}

fn parse_qps(list: &str) -> Result<Vec<u8>> {
    let qps = list
        .split(',')
        .map(str::parse::<u8>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    // x264 lossless QP 0 is incompatible with the Baseline reference.
    if qps.len() < 4
        || qps.iter().any(|qp| !(1..=51).contains(qp))
        || qps.windows(2).any(|p| p[0] >= p[1])
    {
        return Err("expected at least four increasing QPs in 1..=51".into());
    }
    Ok(qps)
}

// One tick per frame. Invert FPS only at the CLI boundary.
fn frame_interval(value: &str) -> Result<TimeBase> {
    let (num, den) = value.split_once('/').unwrap_or((value, "1"));
    let component = |s: &str| -> Result<u32> {
        if s.starts_with('0') || !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err("expected positive FPS or NUM/DEN".into());
        }
        Ok(s.parse()?)
    };
    let interval = TimeBase::new(component(den)?, component(num)?).ok_or("invalid rate")?;
    if interval.ratio().1 > u32::MAX / 2 {
        return Err("frame rate exceeds H.264 timing range".into());
    }
    Ok(interval)
}

fn fps_text(interval: TimeBase) -> String {
    match interval.ratio() {
        (1, fps) => fps.to_string(),
        (den, num) => format!("{num}/{den}"),
    }
}

/// Run `track` or `compare` with the arguments that follow it.
pub fn run(args: impl IntoIterator<Item = OsString>) -> Result<()> {
    let mut args = args.into_iter();
    match args.next().as_deref().and_then(OsStr::to_str) {
        Some("track") => track::track(args.collect()),
        Some("compare") => compare(args),
        _ => Err("expected enc h264 track or enc h264 compare".into()),
    }
}

/// Fixed QP points against x264, every stream decoded and measured by FFmpeg.
fn compare(args: impl Iterator<Item = OsString>) -> Result<()> {
    let mut args = args.peekable();
    let high: Option<std::num::NonZeroU8> = if args.next_if(|s| s == "--high").is_some() {
        Some(
            args.next()
                .ok_or("missing slice count")?
                .to_str()
                .ok_or("invalid slice count")?
                .parse()?,
        )
    } else {
        None
    };
    let preset = if high.is_some() && args.next_if(|s| s == "--preset").is_some() {
        let p = args
            .next()
            .ok_or("missing preset")?
            .into_string()
            .map_err(|_| "invalid preset")?;
        if !matches!(p.as_str(), "superfast" | "veryfast" | "faster") {
            return Err("invalid preset".into());
        }
        p
    } else {
        "veryfast".into()
    };
    let direct = args.next_if(|s| s == "--encode-only").is_some();
    let probe = direct || args.next_if(|s| s == "--probe").is_some();
    let inter = probe || args.next_if(|s| s == "--inter").is_some();
    let (profile, tools) = if probe || (inter && args.next_if(|s| s == "--tools").is_some()) {
        let name = args.next().ok_or("missing tool set")?;
        coding_tools(name.to_str().ok_or("invalid tool set")?).ok_or("unknown tool set")?
    } else {
        Default::default()
    };
    if high.is_some() && (!inter || profile == Profile::Baseline) {
        return Err("High requires a CABAC tool set".into());
    }
    let qps = if probe {
        let qp = args.next().ok_or("missing probe QP")?;
        let qp = qp.to_str().ok_or("invalid QP")?.parse::<u8>()?;
        if qp > 51 {
            return Err("QP must be in 0..=51".into());
        }
        vec![qp]
    } else if args.next_if(|s| s == "--qps").is_some() {
        let list = args.next().ok_or("missing QP list")?;
        parse_qps(list.to_str().ok_or("invalid QP list")?)?
    } else {
        vec![18, 24, 30, 36, 42]
    };
    let args = args.collect::<Vec<_>>();
    if !(5..=6).contains(&args.len()) {
        return Err(
            "usage: wmedia_bench enc h264 compare [--high N [--preset PRESET]] [--inter [--tools TOOLS] [--qps Q1,Q2,...] | --probe TOOLS QP | --encode-only TOOLS QP] NEW_DIR WIDTH HEIGHT FPS FRAMES [INPUT.yuv]".into(),
        );
    }
    let num = |i: usize| -> Result<u32> { Ok(args[i].to_str().ok_or("invalid number")?.parse()?) };
    let size = Video {
        width: num(1)?.try_into()?,
        height: num(2)?.try_into()?,
    };
    let fps = args[3].to_str().ok_or("invalid rate")?;
    let interval = frame_interval(fps)?;
    let frames = num(4)?;
    if frames == 0 {
        return Err("frame count must be positive".into());
    }
    // Refuse sizes and rates outside the supported levels before creating files.
    let smallest = H264Config {
        keyframe_interval: Some(1),
        ..H264Config::basic(RateControl::Cqp(26))
    };
    H264Encoder::new(smallest, size, interval, interval)?;
    let input = args.get(5).map(Path::new);
    if direct && input.is_none() {
        return Err("--encode-only requires an I420 input file".into());
    }
    let dir = PathBuf::from(&args[0]);
    fs::create_dir(&dir)?;
    let log = File::create(dir.join("run.log"))?;
    let mut run = Run {
        dir,
        size,
        interval,
        frames,
        log,
        vmaf: false,
        keyint: if inter { 60 } else { 1 },
        profile,
        tools,
        track: EncodingMode::ZeroLatency,
        tuning: Default::default(),
        live_budget: None,
        b_frames: 0,
        pyramid: false,
        parallel_lookahead: false,
        parallel_b: false,
        frame_depth: 0,
        mb_tree: false,
        rdo: false,
        angular: false,
        slices: high,
        workers: DEFAULT_WORKERS.try_into()?,
        preset,
    };
    writeln!(
        run.log,
        "{profile:?} {tools:?} high_slices={high:?} preset={}",
        run.preset
    )?;
    if direct {
        let qp = qps[0];
        writeln!(
            run.log,
            "input={input:?} size={size:?} frames={frames} fps={fps} qp={qp}"
        )?;
        let throughput = run.encode(
            RateControl::Cqp(qp),
            &format!("wmedia_{qp}.264"),
            input,
            false,
        )?;
        println!("encode_fps={throughput:.3}");
        return Ok(());
    }
    if !probe {
        run.command("x264", &["--version"])?;
    }
    run.command("ffmpeg", &["-version"])?;
    run.vmaf = run
        .command("ffmpeg", &["-hide_banner", "-filters"])?
        .contains(" libvmaf ");
    run.prepare(input)?;
    let mut csv = File::create(run.dir.join("points.csv"))?;
    let mut ours = Vec::new();
    let mut reference = Vec::new();
    let header = "encoder,qp,kbps,fps,psnr,ssim,vmaf";
    println!("{header}");
    writeln!(csv, "{header}")?;
    for qp in qps {
        for (name, samples) in [("wmedia", &mut ours), ("x264", &mut reference)] {
            if probe && name == "x264" {
                continue;
            }
            let s = run.measure(qp, name == "wmedia")?;
            let vmaf = s.vmaf.map_or_else(|| "n/a".into(), |v| v.to_string());
            let row = format!(
                "{name},{qp},{:.6},{:.3},{},{},{vmaf}",
                s.kbps, s.fps, s.psnr, s.ssim
            );
            println!("{row}");
            writeln!(csv, "{row}")?;
            samples.push(s);
        }
    }
    if probe {
        return Ok(());
    }
    let psnr = bd_text(&reference, &ours, |s| s.psnr);
    let ssim = bd_text(&reference, &ours, |s| -10. * (1. - s.ssim).log10());
    let vmaf = bd_text(&reference, &ours, |s| {
        -10. * (1. - s.vmaf.unwrap_or(f64::NAN) / 100.).log10()
    });
    let mode = if inter { "IDR/P" } else { "Intra-only" };
    println!("{mode} BD-rate (%) vs x264: PSNR {psnr}, SSIM {ssim}, VMAF {vmaf}");
    fs::write(
        run.dir.join("bd_rate.csv"),
        format!("psnr_percent,ssim_percent,vmaf_percent\n{psnr},{ssim},{vmaf}\n"),
    )?;
    Ok(())
}

// Without Rayon the native fallback spawns one scoped worker per additional
// slice. An explicit one-worker budget cannot be honored by that fallback.
#[cfg(not(all(feature = "rayon", not(target_arch = "wasm32"))))]
fn needs_bounded_pool(run: &Run) -> bool {
    run.frame_depth > 0
        || run.workers.get() > 1
        || (run.slices.is_some_and(|n| n.get() > 1)
            && std::env::var_os("WMEDIA_BENCH_WORKERS").is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plane_reads_preserve_plane_boundaries_and_stride_padding() {
        // Switch from a padded plane to a packed plane with bytes buffered.
        let packed = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        let mut input = BufReader::with_capacity(4, &packed[..]);
        let mut padded = [99; 8];
        read_plane(&mut input, &mut padded, 4, 3).unwrap();
        assert_eq!(padded, [1, 2, 3, 99, 4, 5, 6, 99]);
        let mut next = [0; 6];
        read_plane(&mut input, &mut next, 3, 3).unwrap();
        assert_eq!(next, [7, 8, 9, 10, 11, 12]);
        for stride in [3, 4] {
            let err =
                read_plane(&mut &packed[..5], &mut padded[..2 * stride], stride, 3).unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
        }
    }

    // Bare heights retain the fixed 60 Hz comparison protocol.

    #[test]
    fn requires_a_comparable_qp_grid() {
        assert_eq!(parse_qps("1,22,30,51").unwrap(), [1, 22, 30, 51]);
        for list in [
            "0,10,20,30",
            "10,20,30,52",
            "10,20,30",
            "10,20,20,30",
            "10,30,20,40",
            "10,20,,40",
        ] {
            assert!(parse_qps(list).is_err(), "{list}");
        }
    }
}
