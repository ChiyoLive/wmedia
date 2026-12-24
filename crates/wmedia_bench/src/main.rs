//! Local benchmark driver. All reference tools run as separate processes.
#![forbid(unsafe_code)]
use std::{
    env,
    fs::{self, File},
    io::{BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};
use wmedia_bench::{Point, bd_rate};
use wmedia_core::{Encoder, FramePool, Output, Session, TimeBase, Timestamp, Video};
use wmedia_h264_enc::{CodingTools, EncodingMode, H264Encoder, RateControl};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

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
    tools: CodingTools,
    track: EncodingMode,
    tuning: wmedia_h264_enc::Tuning,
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
        let mut encoder = if let Some(count) = self.slices {
            let open = match self.tools.entropy {
                wmedia_h264_enc::Entropy::Cabac => H264Encoder::high,
                wmedia_h264_enc::Entropy::Cavlc => H264Encoder::with_slices,
            };
            open(self.size, base, base, self.keyint, mode, self.tools, count)?
        } else if self.keyint > 1 {
            H264Encoder::with_tools(self.size, base, base, self.keyint, mode, self.tools)?
        } else {
            let RateControl::Cqp(qp) = mode else {
                return Err("intra requires CQP".into());
            };
            H264Encoder::new(self.size, base, base, qp)?
        };
        #[cfg(not(all(feature = "rayon", not(target_arch = "wasm32"))))]
        if needs_bounded_pool(self) {
            return Err("a bounded pool requires a native build with the rayon feature".into());
        }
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
            encoder.set_slice_pool(Some(std::sync::Arc::new(pool)));
        }
        encoder.set_encoding_mode(self.track)?;
        if self.angular {
            encoder.set_directional_intra(true)?;
        }
        if self.rdo {
            encoder.set_rdo(true)?;
        }
        if self.mb_tree {
            encoder.set_mb_tree(true)?;
        }
        if self.b_frames > 0 {
            encoder.set_max_b_frames(self.b_frames)?;
            encoder.set_b_pyramid(self.pyramid)?;
        }
        encoder.set_tuning(self.tuning)?;
        if self.tuning.motion.older_threshold.is_some() {
            encoder.set_p_references(wmedia_h264_enc::PReferences::Two)?;
        }
        if self.parallel_b || self.parallel_lookahead || self.frame_depth > 0 {
            #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
            {
                encoder.set_parallel_lookahead(self.parallel_lookahead)?;
                encoder.set_parallel_b_frames(self.parallel_b)?;
                if self.frame_depth > 0 {
                    encoder.set_frame_pipeline(self.frame_depth)?;
                }
            }
            #[cfg(not(all(feature = "rayon", not(target_arch = "wasm32"))))]
            return Err("parallel input requires native rayon".into());
        }
        if self.live_budget.is_some() {
            encoder.set_live_search_budget(self.live_budget)?;
        }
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

fn compare(reference: &[Sample], candidate: &[Sample], quality: fn(&Sample) -> f64) -> String {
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
        let err = read_plane(&mut &packed[..5], &mut padded[..2 * stride], stride, 3).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    }
}

// Bare heights retain the fixed 60 Hz comparison protocol.
fn track_format(value: &str) -> Result<(u32, u32, TimeBase)> {
    let (size, fps) = match value {
        "720" => ("1280x720", "60"),
        "1080" => ("1920x1080", "60"),
        _ => value.split_once('@').ok_or("expected WIDTHxHEIGHT@FPS")?,
    };
    let (width, height) = size.split_once('x').ok_or("expected WIDTHxHEIGHT@FPS")?;
    let (w, h) = (width.parse::<u32>()?, height.parse::<u32>()?);
    if !(2..=4096).contains(&w) || !(64..=2160).contains(&h) || w % 2 != 0 || h % 2 != 0 {
        return Err("expected even I420 dimensions".into());
    }
    Ok((w, h, frame_interval(fps)?))
}

#[test]
fn zero_presets_require_immediate_output() {
    for preset in ["zero-realtime", "zero-fast"] {
        for mode in ["live", "recording"] {
            let args = [mode, preset, "24", "720", "120", "unused.yuv"];
            let err = track(args.into_iter().map(Into::into).collect()).unwrap_err();
            assert_eq!(
                err.to_string(),
                format!("{preset} requires the ZeroLatency track")
            );
        }
    }
}

#[test]
fn track_formats_preserve_legacy_inputs_and_native_crops() {
    for (input, w, h, rate) in [
        ("1080", 1920, 1080, "60"),
        ("720", 1280, 720, "60"),
        ("2340x1080@30", 2340, 1080, "30"),
        ("1280x590@30", 1280, 590, "30"),
        ("1920x804@24000/1001", 1920, 804, "24000/1001"),
        ("1280x720@25", 1280, 720, "25"),
        ("1920x1080@60000/2002", 1920, 1080, "30000/1001"),
    ] {
        let (width, height, base) = track_format(input).unwrap();
        assert_eq!((width, height, fps_text(base).as_str()), (w, h, rate));
    }
    assert_eq!(frame_interval("30000/1001").unwrap().ratio(), (1001, 30000));
    for bad in [
        "590",
        "1280x590",
        "1921x1080@30",
        "1920x1079@30",
        "0x0@60",
        "1920x1080@0",
        "1920x1080@30000/0",
        "1920x1080@29.97",
        "1920x1080@2147483648",
        "1920x1080@30/1/2",
    ] {
        assert!(track_format(bad).is_err());
    }
}

fn track(mut args: Vec<std::ffi::OsString>) -> Result<()> {
    let verify = args.len() > 6 && args.last().is_some_and(|v| v == "--verify");
    if verify {
        args.pop();
    }
    let legacy = args.len() == 7 && args[6] == "--legacy-gop";
    if args.len() != 6 && !legacy {
        return Err(
            "--track MODE TOOLS POINT HEIGHT|WIDTHxHEIGHT@FPS FRAMES INPUT [--legacy-gop] [--verify]".into(),
        );
    }
    let arg = |i: usize| args[i].to_str().ok_or("invalid argument");
    let preset = arg(1)?;
    let live_policy = match preset {
        "live-balanced" => Some(wmedia_h264_enc::Tuning::live_balanced()),
        "live-refined" => Some(wmedia_h264_enc::Tuning::live_refined()),
        _ => None,
    };
    let zero = matches!(preset, "zero-realtime" | "zero-fast");
    let name = if zero {
        "modes"
    } else if live_policy.is_some() {
        "aq-b-rdo-angles"
    } else {
        preset
    };
    let angular = name.ends_with("-angles");
    let name = name.strip_suffix("-angles").unwrap_or(name);
    let rdo = name.ends_with("-rdo");
    let name = name.strip_suffix("-rdo").unwrap_or(name);
    let (name, b_frames) = if let Some(n) = name.strip_suffix("-b3") {
        (n, 3)
    } else if let Some(n) = name.strip_suffix("-b2") {
        (n, 2)
    } else if let Some(n) = name.strip_suffix("-b") {
        (n, 1)
    } else {
        (name, 0)
    };
    let mb_tree = name == "aq-tree";
    let mut tools =
        wmedia_bench::coding_tools(if mb_tree { "aq" } else { name }).ok_or("unknown tool set")?;
    let (width, height, interval) = track_format(arg(3)?)?;
    let frames = arg(4)?.parse::<u32>()?;
    if frames == 0 {
        return Err("invalid geometry or frame count".into());
    }
    let ip = matches!(arg(0)?, "ip-base" | "ip-high");
    if ip && arg(1)? != "modes" {
        return Err("single-slice I/P diagnostics require the modes tool set".into());
    }
    let track = match arg(0)? {
        "zero" | "ip-base" => {
            tools.entropy = wmedia_h264_enc::Entropy::Cavlc;
            EncodingMode::ZeroLatency
        }
        "ip-high" => EncodingMode::ZeroLatency,
        "live" => EncodingMode::Live,
        "recording" => EncodingMode::Recording,
        _ => return Err("unsupported encoding mode".into()),
    };
    if track != EncodingMode::ZeroLatency && tools.entropy != wmedia_h264_enc::Entropy::Cabac {
        return Err("buffered tracks require CABAC".into());
    }
    let mode = match track {
        EncodingMode::ZeroLatency if ip && arg(2)?.starts_with("qp=") => {
            RateControl::Cqp(arg(2)?[3..].parse()?)
        }
        EncodingMode::ZeroLatency | EncodingMode::Live => {
            let bitrate = arg(2)?.parse()?;
            RateControl::Abr {
                bitrate,
                vbv_buffer: bitrate,
            }
        }
        EncodingMode::Recording => RateControl::Crf(arg(2)?.parse()?),
    };
    // Consume every override so a misspelling or retired experiment cannot
    // silently produce a benchmark of the defaults.
    let mut options = env::vars_os()
        .filter_map(|(key, value)| {
            let key = key.to_str()?;
            #[cfg(windows)]
            let key = key.to_ascii_uppercase();
            key.starts_with("WMEDIA_BENCH_")
                .then(|| (key.to_owned(), value))
        })
        .collect::<std::collections::BTreeMap<_, _>>();
    if live_policy.is_some() && track != EncodingMode::Live {
        return Err(format!("{preset} requires the Live track").into());
    }
    let mut tuning = if zero {
        if track != EncodingMode::ZeroLatency {
            return Err(format!("{preset} requires the ZeroLatency track").into());
        }
        if preset == "zero-fast" {
            wmedia_h264_enc::Tuning::zero_fast()
        } else {
            wmedia_h264_enc::Tuning::zero_realtime()
        }
    } else {
        live_policy.unwrap_or_default()
    };
    if let Some(v) = options.remove("WMEDIA_BENCH_DIRECT_SKIP") {
        if b_frames == 0 {
            return Err("direct skip requires B pictures".into());
        }
        tuning.b_prediction.direct_skip = v.to_str().ok_or("invalid direct skip scale")?.parse()?;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_INTRA_SATD") {
        if !angular || v != "1" {
            return Err("expected WMEDIA_BENCH_INTRA_SATD=1 with -angles".into());
        }
        tuning.intra_satd = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_BALANCE_SLICES") {
        if v != "1" {
            return Err("expected WMEDIA_BENCH_BALANCE_SLICES=1".into());
        }
        tuning.balance_slices = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_MERGE_SKIPPED_SLICES") {
        if v != "1" {
            return Err("expected WMEDIA_BENCH_MERGE_SKIPPED_SLICES=1".into());
        }
        tuning.merge_skipped_slices = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_CONTRAST_AQ") {
        if !tools.variance_aq || v != "1" {
            return Err("expected WMEDIA_BENCH_CONTRAST_AQ=1 with variance AQ".into());
        }
        tuning.contrast_aq = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_INTRA_PROBE") {
        let mut policy = wmedia_h264_enc::tuning::IntraProbe::default();
        let value = v.to_str().ok_or("invalid intra probe")?;
        let value = if let Some(value) = value.strip_suffix(",rdo") {
            if !rdo {
                return Err("intra probe comparison requires High RDO".into());
            }
            policy.rdo = true;
            value
        } else {
            value
        };
        let mut fields = value.split(',');
        policy.bits = fields.next().ok_or("missing intra probe cost")?.parse()?;
        if let Some(percent) = fields.next() {
            policy.change_percent = percent.parse()?;
        }
        if let Some(change) = fields.next() {
            if track != EncodingMode::Live {
                return Err("cadence detection requires Live".into());
            }
            policy.cadence_min_change = Some(change.parse()?);
        }
        if fields.next().is_some() {
            return Err("expected bits[,change_percent[,cadence_min_change]][,rdo]".into());
        }
        if !(rdo
            || tools.entropy == wmedia_h264_enc::Entropy::Cavlc
                && tools.mode_decision
                && policy.change_percent == 0)
        {
            return Err(
                "intra probe requires RDO or CAVLC mode decision with change_percent=0".into(),
            );
        }
        tuning.motion.intra_probe = Some(policy);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_SCROLL") {
        let mut policy = wmedia_h264_enc::tuning::ScrollSearch::default();
        policy.distance = v.to_str().ok_or("invalid scroll distance")?.parse()?;
        tuning.motion.scroll = Some(policy);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_P_SUB") {
        if !rdo {
            return Err("P subpartitions require RDO".into());
        }
        tuning.motion.subpartition_cost =
            Some(v.to_str().ok_or("invalid subpartition cost")?.parse()?);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_DEBLOCK") {
        if b_frames == 0 || v != "1" {
            return Err("expected WMEDIA_BENCH_B_DEBLOCK=1 with B pictures".into());
        }
        tuning.b_prediction.deblock = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_TRELLIS") {
        if !rdo || b_frames == 0 || v != "1" {
            return Err("expected WMEDIA_BENCH_B_TRELLIS=1 with B pictures and RDO".into());
        }
        tuning.b_prediction.inter_trellis = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_INTRA") {
        if !rdo || b_frames == 0 || v != "1" {
            return Err("expected WMEDIA_BENCH_B_INTRA=1 with B pictures and RDO".into());
        }
        tuning.b_prediction.intra8x8 = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_LIVE_MIDPOINT") {
        if track != EncodingMode::Live || !rdo || b_frames == 0 || v != "1" {
            return Err(
                "expected WMEDIA_BENCH_LIVE_MIDPOINT=1 with Live B pictures and RDO".into(),
            );
        }
        tuning.b_prediction.live_midpoint = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_TEMPORAL") {
        if !rdo || b_frames == 0 {
            return Err("temporal direct prediction requires B pictures and RDO".into());
        }
        tuning.b_prediction.temporal_direct_min_qp =
            Some(v.to_str().ok_or("invalid temporal direct QP")?.parse()?);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_TEMPORAL_8X8") {
        if v != "1" || tuning.b_prediction.temporal_direct_min_qp.is_none() {
            return Err(
                "expected WMEDIA_BENCH_B_TEMPORAL_8X8=1 with WMEDIA_BENCH_B_TEMPORAL".into(),
            );
        }
        tuning.b_prediction.temporal_8x8 = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_TEMPORAL_COVERAGE") {
        if tuning.b_prediction.temporal_direct_min_qp.is_none() {
            return Err("temporal coverage requires WMEDIA_BENCH_B_TEMPORAL".into());
        }
        tuning.b_prediction.temporal_min_coverage =
            Some(v.to_str().ok_or("invalid temporal coverage")?.parse()?);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_SPATIAL_PROBE") {
        if !rdo || b_frames == 0 {
            return Err("spatial direct probe requires B pictures and RDO".into());
        }
        tuning.b_prediction.spatial_probe_percent = Some(
            v.to_str()
                .ok_or("invalid spatial probe percentage")?
                .parse()?,
        );
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_CHALLENGERS") {
        use wmedia_h264_enc::tuning::BChallengers;
        if !rdo || b_frames == 0 {
            return Err("B challengers require B pictures and RDO".into());
        }
        tuning.b_prediction.challengers = match v.to_str() {
            Some("intra") => BChallengers::Intra,
            Some("all") => BChallengers::All,
            _ => return Err("expected WMEDIA_BENCH_B_CHALLENGERS=intra or all".into()),
        };
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_INTRA_CLUSTERS") {
        if !rdo {
            return Err("intra clusters require RDO".into());
        }
        let values = v
            .to_str()
            .ok_or("invalid intra clusters")?
            .split(',')
            .map(str::parse::<u8>)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let [neighbours, max_qp, max_percent] = values[..] else {
            return Err("expected neighbours,qp,percent for intra clusters".into());
        };
        tuning.motion.intra_clusters = Some(wmedia_h264_enc::tuning::IntraClusters {
            neighbours,
            max_qp,
            max_percent,
        });
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_PAIR_QP") {
        if track != EncodingMode::Live || b_frames == 0 {
            return Err("pair QP limits require Live with B pictures".into());
        }
        let (regular, moving) = v
            .to_str()
            .and_then(|s| s.split_once(','))
            .ok_or("expected regular,moving pair QP limits")?;
        tuning.groups.pair_qp = [regular.parse()?, moving.parse()?];
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_PARTITION") {
        if b_frames == 0 {
            return Err("B partitions require B pictures".into());
        }
        tuning.b_prediction.partition_cost =
            Some(v.to_str().ok_or("invalid partition cost")?.parse()?);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_DISPOSABLE_REPEAT") {
        if track != EncodingMode::Recording || !rdo || b_frames == 0 {
            return Err("disposable repeats require reordered Recording RDO".into());
        }
        let (change, delta) = v
            .to_str()
            .and_then(|s| s.split_once(','))
            .ok_or("expected min_change,qp_delta")?;
        let mut policy = wmedia_h264_enc::tuning::DisposableRepeat::default();
        policy.min_change = change.parse()?;
        policy.qp_delta = delta.parse()?;
        tuning.disposable_repeat = Some(policy);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_LIVE_MOTION_RUN") {
        if track != EncodingMode::Live || !rdo || b_frames == 0 {
            return Err("motion runs require Live with reordered RDO".into());
        }
        tuning.groups.live_motion_run = Some(v.to_str().ok_or("invalid motion run")?.parse()?);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_MOTION_FLOOR") {
        if !rdo || b_frames == 0 {
            return Err("B motion floor requires reordered RDO".into());
        }
        tuning.groups.motion_floor = v.to_str().ok_or("invalid motion floor")?.parse()?;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_REPEAT_FEEDBACK") {
        if track != EncodingMode::Live || !rdo {
            return Err("repeat feedback requires Live RDO".into());
        }
        let mut policy = wmedia_h264_enc::tuning::RepeatFeedback::default();
        let mut fields = v.to_str().ok_or("invalid repeat policy")?.split(',');
        policy.min_change = fields.next().ok_or("missing minimum change")?.parse()?;
        policy.repeat_qp = fields.next().ok_or("missing repeat QP")?.parse()?;
        policy.recovery_frames = fields.next().ok_or("missing recovery interval")?.parse()?;
        policy.disposable = match (fields.next(), fields.next()) {
            (None, None) => false,
            (Some("disposable"), None) => true,
            _ => return Err("expected min_change,repeat_qp,recovery_frames[,disposable]".into()),
        };
        tuning.repeat_feedback = Some(policy);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_LIVE_STILL_MISSES") {
        if track != EncodingMode::Live || !rdo || b_frames == 0 {
            return Err("expected reordered Live RDO for still band tuning".into());
        }
        tuning.live_still_misses = Some(v.to_str().ok_or("invalid still band threshold")?.parse()?);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_LIVE_TRANSITIONS") {
        if track != EncodingMode::Live || !rdo || (v != "1" && v != "credit") {
            return Err("expected WMEDIA_BENCH_LIVE_TRANSITIONS=1 or credit with Live RDO".into());
        }
        tuning.live_transitions = true;
        tuning.live_transition_credit = v == "credit";
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_LIVE_IDR_BUDGET") {
        if track != EncodingMode::Live || !rdo || (v != "1" && v != "measured") {
            return Err("expected WMEDIA_BENCH_LIVE_IDR_BUDGET=1|measured with Live RDO".into());
        }
        tuning.live_idr_budget = true;
        tuning.live_idr_recheck = v == "measured";
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_LIVE_STARTUP") {
        if track != EncodingMode::Live || !rdo {
            return Err("motion-aware startup requires Live RDO".into());
        }
        let mut policy = wmedia_h264_enc::tuning::LiveStartup::default();
        let (change, delta) = v
            .to_str()
            .and_then(|s| s.split_once(','))
            .ok_or("expected min_change,max_qp_delta[,detail_percent]")?;
        policy.min_change = change.parse()?;
        if let Some((delta, detail)) = delta.split_once(',') {
            policy.max_qp_delta = delta.parse()?;
            policy.detail_percent = detail.parse()?;
        } else {
            policy.max_qp_delta = delta.parse()?;
        }
        tuning.live_startup = Some(policy);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_LIVE_RESIDUAL") {
        if v != "1" || !mb_tree {
            return Err("expected WMEDIA_BENCH_LIVE_RESIDUAL=1 with temporal AQ".into());
        }
        tuning
            .live_startup
            .as_mut()
            .ok_or("expected WMEDIA_BENCH_LIVE_STARTUP")?
            .residual = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_VBV_SKIP") {
        if !matches!(mode, RateControl::Abr { .. }) {
            return Err("VBV skip requires ABR".into());
        }
        let mut policy = wmedia_h264_enc::tuning::VbvSkip::default();
        let mut values = v.to_str().ok_or("invalid VBV skip policy")?.split(',');
        policy.credit_percent = values.next().ok_or("missing credit threshold")?.parse()?;
        policy.first_qp = values.next().ok_or("missing first QP")?.parse()?;
        policy.max_rmse = values.next().ok_or("missing maximum RMSE")?.parse()?;
        match (values.next(), values.next()) {
            (None, None) => (),
            (Some("retry"), None) => policy.after_overflow = true,
            (Some("reserve"), None) => policy.reserve_idr = true,
            _ => return Err("expected credit_percent,first_qp,max_rmse[,retry|reserve]".into()),
        }
        tuning.vbv_skip = Some(policy);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_P_VECTOR_RATE") {
        tuning.motion.p_vector_rate = v.to_str().ok_or("invalid P vector price")?.parse()?;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_OLDER_SEARCH") {
        if !rdo || track == EncodingMode::ZeroLatency {
            return Err("older P search requires buffered RDO".into());
        }
        let (threshold, bits) = v
            .to_str()
            .and_then(|s| s.split_once(','))
            .ok_or("expected WMEDIA_BENCH_OLDER_SEARCH=threshold,bits")?;
        tuning.motion.older_threshold = Some(threshold.parse()?);
        tuning.motion.older_reference_bits = bits.parse()?;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_CAVLC_I16") {
        if track != EncodingMode::ZeroLatency || !tools.mode_decision {
            return Err("CAVLC intra16 requires ZeroLatency modes".into());
        }
        tuning.motion.cavlc_intra16 = Some(v.to_str().ok_or("invalid intra16 threshold")?.parse()?);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_TEMPORAL_SEED") {
        if !mb_tree || (v != "1" && v != "3") {
            return Err("expected WMEDIA_BENCH_TEMPORAL_SEED=1 or 3 with temporal AQ".into());
        }
        tuning.motion.temporal_seed = true;
        tuning.motion.temporal_neighbors = v == "3";
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_STRUCTURAL_RDO") {
        if !rdo {
            return Err("structural distortion requires RDO".into());
        }
        tuning.structural_rdo = v.to_str().ok_or("invalid structural RDO weight")?.parse()?;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_INTER4_RDO") {
        use wmedia_h264_enc::tuning::Inter4Rdo;
        if !rdo || track != EncodingMode::Recording {
            return Err("4x4 coefficient search requires Recording with RDO".into());
        }
        tuning.inter4_rdo = match v.to_str() {
            Some("full") => Inter4Rdo::Full,
            Some("incremental") => Inter4Rdo::Incremental,
            _ => return Err("expected WMEDIA_BENCH_INTER4_RDO=full or incremental".into()),
        };
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_ZERO_MVD_QP") {
        tuning.motion.zero_mvd_min_qp = Some(v.to_str().ok_or("invalid zero MVD QP")?.parse()?);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_SATD_REFINEMENT") {
        tuning.motion.satd_refinement = Some(v.to_str().ok_or("invalid SATD refinement")?.parse()?);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_SKIP_RDO") {
        if !rdo {
            return Err("skip comparison requires RDO".into());
        }
        let mut fields = v.to_str().ok_or("invalid skip comparison")?.split(',');
        let rate = fields.next().ok_or("expected rate,mse[,min_qp]")?;
        let mse = fields.next().ok_or("expected rate,mse[,min_qp]")?;
        tuning.motion.skip_rdo_min_qp = fields.next().unwrap_or("0").parse()?;
        if fields.next().is_some() {
            return Err("expected rate,mse[,min_qp]".into());
        }
        tuning.motion.skip_rdo = Some(wmedia_h264_enc::tuning::SkipRdo {
            rate: rate.parse()?,
            mse: mse.parse()?,
        });
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_INTER8_RATE") {
        if !rdo {
            return Err("8x8 coefficient pricing requires RDO".into());
        }
        let text = v.to_str().ok_or("invalid coefficient price")?;
        let weight = if let Some(weight) = text.strip_suffix(",local") {
            tuning.local_trellis = true;
            weight
        } else {
            text
        };
        tuning.inter8_rate = weight.parse()?;
        if tuning.local_trellis && tuning.inter8_rate == 0 {
            return Err("local coefficient pricing needs a nonzero INTER8_RATE".into());
        }
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_INTRA_TRELLIS") {
        if v != "1" || !rdo {
            return Err("expected WMEDIA_BENCH_INTRA_TRELLIS=1 with RDO".into());
        }
        tuning.intra_trellis = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_INTER4_TRELLIS") {
        if v != "1" || !rdo || tuning.inter8_rate == 0 {
            return Err("expected WMEDIA_BENCH_INTER4_TRELLIS=1 with INTER8_RATE and RDO".into());
        }
        tuning.inter4_trellis = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_ABR") {
        if !matches!(mode, RateControl::Abr { .. }) {
            return Err("expected ABR control".into());
        }
        let mut p = tuning.abr.unwrap_or_default();
        let mut fields = v.to_str().ok_or("invalid ABR policy")?.split(',');
        let mut next = || {
            fields
                .next()
                .ok_or("expected soft_qp,release,step,recovery")
        };
        p.soft_qp = next()?.parse()?;
        p.release_percent = next()?.parse()?;
        p.step_percent = next()?.parse()?;
        p.recovery_frames = next()?.parse()?;
        use wmedia_h264_enc::tuning::AbrResponse;
        p.response = match (fields.next(), fields.next()) {
            (None, None) => AbrResponse::Steps,
            (Some("qstep"), None) => AbrResponse::Qstep,
            (Some("overshoot"), None) => AbrResponse::Overshoot,
            (Some(drop), None) => {
                p.floor_drop = drop.parse()?;
                AbrResponse::Steps
            }
            _ => {
                return Err(
                    "expected soft_qp,release,step,recovery[,floor_drop|qstep|overshoot]".into(),
                );
            }
        };
        tuning.abr = Some(p);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_INTER_SEARCH") {
        use wmedia_h264_enc::tuning::MotionSearch;
        tuning.motion.strategy = match v.to_str() {
            Some("independent") => MotionSearch::Independent,
            Some("coupled") => MotionSearch::Coupled,
            Some("projected") => MotionSearch::Projected,
            Some("thorough") => MotionSearch::Thorough,
            Some("hierarchical") => MotionSearch::Hierarchical,
            _ => {
                return Err(
                    "expected independent, projected, coupled, hierarchical or thorough inter search".into(),
                );
            }
        };
    }
    for (name, enabled) in [
        ("WMEDIA_BENCH_SPARSE_HINTS", &mut tuning.motion.sparse_hints),
        (
            "WMEDIA_BENCH_PARTITION_NEIGHBORS",
            &mut tuning.motion.partition_neighbors,
        ),
    ] {
        if let Some(v) = options.remove(name) {
            if v != "1" {
                return Err(format!("expected {name}=1").into());
            }
            *enabled = true;
        }
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_DC_PENALTY") {
        tuning.motion.dc_penalty = match v.to_str() {
            Some("0") => false,
            Some("1") => true,
            _ => return Err("expected WMEDIA_BENCH_DC_PENALTY=0 or 1".into()),
        };
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_PROJECTED") {
        tuning.motion.gradient_refinement = match v.to_str() {
            Some("1") => false,
            Some("gradient") => true,
            _ => return Err("expected WMEDIA_BENCH_PROJECTED=1 or gradient".into()),
        };
        tuning.motion.projected_refinement = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_PARTITION_FLOW") {
        let mut fields = v.to_str().ok_or("invalid partition flow")?.split(',');
        let mut next = || fields.next().ok_or("expected gain,limit,threshold");
        tuning.motion.partition_flow = Some(wmedia_h264_enc::tuning::PartitionFlow {
            gain: next()?.parse()?,
            limit: next()?.parse()?,
            threshold: next()?.parse()?,
        });
        if fields.next().is_some() {
            return Err("expected gain,limit,threshold".into());
        }
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_PARTITION_PROBE") {
        let mut fields = v.to_str().ok_or("invalid partition probe")?.split(',');
        let mut next = || fields.next().ok_or("expected threshold,floor,contrast");
        tuning.motion.partition_probe = Some(wmedia_h264_enc::tuning::PartitionProbe {
            threshold: next()?.parse()?,
            floor: next()?.parse()?,
            contrast: next()?.parse()?,
        });
        if fields.next().is_some() {
            return Err("expected threshold,floor,contrast".into());
        }
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_MOVING_SKIP") {
        if track != EncodingMode::ZeroLatency {
            return Err("moving skip requires ZeroLatency".into());
        }
        let mut fields = v.to_str().ok_or("invalid moving skip")?.split(',');
        let mut next = || fields.next().ok_or("expected luma,peak,energy,chroma");
        tuning.motion.moving_skip = Some(wmedia_h264_enc::tuning::MovingSkip {
            luma: next()?.parse()?,
            peak: next()?.parse()?,
            energy: next()?.parse()?,
            chroma: next()?.parse()?,
        });
        if fields.next().is_some() {
            return Err("expected luma,peak,energy,chroma".into());
        }
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_RESIDUAL_SKIP") {
        if v != "1" || track != EncodingMode::ZeroLatency {
            return Err("expected WMEDIA_BENCH_RESIDUAL_SKIP=1 with ZeroLatency".into());
        }
        tuning.motion.residual_skip = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_PAIRED_RMS") {
        if v != "1" || !rdo || b_frames == 0 {
            return Err("paired RMS requires 1 and buffered RDO with B pictures".into());
        }
        tuning.motion.paired_rms = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_PAIRED_SEARCH_QP") {
        if !rdo || b_frames == 0 {
            return Err("paired P search requires buffered RDO with B pictures".into());
        }
        tuning.motion.paired_search_min_qp =
            Some(v.to_str().ok_or("invalid refinement QP")?.parse()?);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_FAST_SEARCH_QP") {
        if track != EncodingMode::ZeroLatency {
            return Err("CAVLC search tiers require ZeroLatency".into());
        }
        tuning.motion.fast_search_max_qp = Some(v.to_str().ok_or("invalid search QP")?.parse()?);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_QUIET") {
        if track != EncodingMode::ZeroLatency {
            return Err("quiet search requires ZeroLatency".into());
        }
        let mut p = wmedia_h264_enc::tuning::QuietSearch::default();
        p.min_exact = v.to_str().ok_or("invalid quiet threshold")?.parse()?;
        tuning.motion.quiet = Some(p);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_COARSE") {
        if track != EncodingMode::ZeroLatency {
            return Err("coarse search requires ZeroLatency".into());
        }
        let (cap, growth) = v
            .to_str()
            .and_then(|s| s.split_once(','))
            .ok_or("expected cap,growth")?;
        let mut p = wmedia_h264_enc::tuning::CoarseSearch::default();
        p.vector_price_cap = cap.parse()?;
        p.skip_growth = growth.parse()?;
        tuning.motion.coarse = Some(p);
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_INTER_PRICES") {
        let text = v.to_str().ok_or("invalid inter prices")?;
        let mut fields = text.split(',');
        let mut next = || fields.next().ok_or("expected discount,cap,price");
        tuning.motion.simple_skip_discount = next()?.parse()?;
        tuning.motion.vector_price_cap = next()?.parse()?;
        tuning.motion.inter4_price = next()?.parse()?;
        if fields.next().is_some() {
            return Err("expected discount,cap,price".into());
        }
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_SEARCH") {
        let text = v.to_str().ok_or("invalid search parameters")?;
        let mut values = text.split(',');
        tuning.motion.diamond_iterations = values.next().ok_or("missing iterations")?.parse()?;
        tuning.motion.early_exit_divisor = values.next().ok_or("missing exit divisor")?.parse()?;
        tuning.motion.partition_threshold = values
            .next()
            .ok_or("missing partition threshold")?
            .parse()?;
        if values.next().is_some() {
            return Err("expected iterations,divisor,threshold".into());
        }
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_PAN") {
        if !mb_tree || b_frames == 0 {
            return Err("B displacement limits require temporal AQ and B pictures".into());
        }
        use wmedia_h264_enc::tuning::{PanLimit, StepLimit};
        let text = v.to_str().ok_or("invalid pan limit")?;
        tuning.groups.pan_limit = Some(match text.split(',').collect::<Vec<_>>().as_slice() {
            [percent] => PanLimit::PerStep {
                percent: percent.parse()?,
            },
            [percent, pixels] => PanLimit::AnchorPath {
                percent: percent.parse()?,
                pixels: pixels.parse()?,
            },
            [steps, distance, percent, pixels] => {
                tuning.groups.step_limit = Some(StepLimit {
                    percent: steps.parse()?,
                    pixels: distance.parse()?,
                });
                PanLimit::AnchorPath {
                    percent: percent.parse()?,
                    pixels: pixels.parse()?,
                }
            }
            _ => return Err("expected percent, percent,pixels or two percent,pixels pairs".into()),
        });
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_TREE_ALLOCATION") {
        use wmedia_h264_enc::tuning::TemporalModel;
        tuning.temporal_model = match v.to_str() {
            Some("log") if mb_tree => TemporalModel::Logarithmic,
            Some("visibility") if mb_tree => TemporalModel::Visibility,
            _ => {
                return Err(
                    "expected WMEDIA_BENCH_TREE_ALLOCATION=log or visibility with temporal AQ"
                        .into(),
                );
            }
        };
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_DEPENDENCY") {
        if !mb_tree || b_frames == 0 {
            return Err("scheduled B dependencies require temporal AQ and B pictures".into());
        }
        tuning.b_dependency_strength = v.to_str().ok_or("invalid strength")?.parse()?;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_ZERO_PENALTY") {
        tuning.motion.zero_penalty = v.to_str().ok_or("invalid zero penalty")?.parse()?;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_QP") {
        if b_frames == 0 {
            return Err("B QP override requires B pictures".into());
        }
        let (base, outer) = v
            .to_str()
            .and_then(|s| s.split_once(','))
            .filter(|(_, outer)| !outer.contains(','))
            .ok_or("expected WMEDIA_BENCH_B_QP=base,outer")?;
        tuning.qp.disposable_b = base.parse()?;
        tuning.qp.outer_b_delta = outer.parse()?;
    }
    let pyramid = if let Some(v) = options.remove("WMEDIA_BENCH_B_PYRAMID") {
        if b_frames != 3 {
            return Err("reference B requires -b3".into());
        }
        let value = v.to_str().ok_or("invalid reference B QP")?;
        let qp = if let Some(qp) = value.strip_suffix(",adaptive") {
            if !mb_tree {
                return Err("adaptive B pyramid requires temporal AQ".into());
            }
            tuning.groups.adaptive_pyramid = true;
            qp
        } else {
            value
        };
        tuning.qp.reference_b = qp.parse()?;
        true
    } else {
        false
    };
    if let Some(v) = options.remove("WMEDIA_BENCH_B_FULL_SPAN") {
        if v != "1" || b_frames == 0 {
            return Err("full-span groups require B pictures and a value of 1".into());
        }
        tuning.groups.full_span = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_SPARSE_GROUPS") {
        if v != "1" || !mb_tree || b_frames == 0 {
            return Err("sparse groups require temporal AQ, B pictures and a value of 1".into());
        }
        tuning.groups.sparse_groups = true;
    }
    if let Some(v) = options.remove("WMEDIA_BENCH_B_ANCHORS") {
        if !mb_tree || b_frames != 3 || track != EncodingMode::Recording || !rdo {
            return Err("anchor prices require Recording with aq-tree-b3-rdo".into());
        }
        let values = v
            .to_str()
            .ok_or("invalid group costs")?
            .split(',')
            .map(str::parse::<u8>)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        tuning.groups.anchor_tenths = values.try_into().map_err(|_| "expected four group costs")?;
    }
    let frame_depth = if let Some(value) = options.remove("WMEDIA_BENCH_FRAME_DEPTH") {
        let depth = value
            .to_str()
            .ok_or("invalid pipeline depth")?
            .parse::<u8>()?;
        if depth == 0 || b_frames == 0 || usize::from(depth) > track.lookahead() {
            return Err(
                "frame pipeline requires B pictures and a depth within the lookahead".into(),
            );
        }
        depth
    } else {
        0
    };
    let parallel_b = match options.remove("WMEDIA_BENCH_PARALLEL_B") {
        None => false,
        Some(v) if v == "1" && b_frames >= 1 => true,
        _ => return Err("expected WMEDIA_BENCH_PARALLEL_B=1 with B pictures".into()),
    };
    let parallel_lookahead = match options.remove("WMEDIA_BENCH_OVERLAP") {
        None => false,
        Some(v) if v == "1" && mb_tree => true,
        _ => return Err("expected WMEDIA_BENCH_OVERLAP=1 with temporal AQ".into()),
    };
    let live_budget = options
        .remove("WMEDIA_BENCH_LIVE_BUDGET_US")
        .map(|v| -> Result<_> {
            let micros = v.to_str().ok_or("invalid search budget")?.parse()?;
            Ok(std::time::Duration::from_micros(micros))
        })
        .transpose()?;
    let mut count = |key: &str, default: u8| -> Result<std::num::NonZeroU8> {
        let Some(v) = options.remove(key) else {
            return Ok(default.try_into()?);
        };
        if ip {
            return Err("the I/P diagnostic uses one slice and one worker".into());
        }
        Ok(v.to_str().ok_or("invalid count")?.parse()?)
    };
    let slices = count("WMEDIA_BENCH_SLICES", if ip { 1 } else { 4 })?;
    let workers = count("WMEDIA_BENCH_WORKERS", if ip { 1 } else { DEFAULT_WORKERS })?;
    if let Some(key) = options.keys().next() {
        return Err(format!("unknown benchmark option {key}").into());
    }
    if frame_depth > 0
        || parallel_b
        || parallel_lookahead
        || pyramid
        || tuning != Default::default()
        || live_budget.is_some()
    {
        eprintln!(
            "track tuning={tuning:?} pyramid={pyramid} frame_depth={frame_depth} parallel_lookahead={parallel_lookahead} parallel_b={parallel_b} live_budget={live_budget:?}"
        );
    }
    let run = Run {
        tuning,
        live_budget,
        dir: PathBuf::from("."),
        size: Video {
            width: width.try_into()?,
            height: height.try_into()?,
        },
        interval,
        frames,
        log: File::create("run.log")?,
        vmaf: false,
        keyint: if ip || legacy {
            60
        } else {
            track
                .recommended_keyframe_interval(interval)
                .ok_or("frame rate cannot represent the keyframe interval")?
        },
        tools,
        track,
        b_frames,
        pyramid,
        parallel_lookahead,
        parallel_b,
        frame_depth,
        mb_tree,
        rdo,
        angular,
        slices: Some(slices),
        workers,
        preset: String::new(),
    };
    let fps = run.encode(mode, "stream.264", Some(Path::new(&args[5])), verify)?;
    println!("encode_fps={fps:.3}");
    Ok(())
}

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1).peekable();
    if args.next_if(|s| s == "--track").is_some() {
        return track(args.collect());
    }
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
    let tools = if probe || (inter && args.next_if(|s| s == "--tools").is_some()) {
        let name = args.next().ok_or("missing tool set")?;
        wmedia_bench::coding_tools(name.to_str().ok_or("invalid tool set")?)
            .ok_or("unknown tool set")?
    } else {
        CodingTools::default()
    };
    if high.is_some() && (!inter || tools.entropy != wmedia_h264_enc::Entropy::Cabac) {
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
            "usage: wmedia_bench [--high N [--preset PRESET]] [--inter [--tools TOOLS] [--qps Q1,Q2,...] | --probe TOOLS QP | --encode-only TOOLS QP] NEW_DIR WIDTH HEIGHT FPS FRAMES [INPUT.yuv]".into(),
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
    H264Encoder::new(size, interval, interval, 26)?;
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
        "{tools:?} high_slices={high:?} preset={}",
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
    let psnr = compare(&reference, &ours, |s| s.psnr);
    let ssim = compare(&reference, &ours, |s| -10. * (1. - s.ssim).log10());
    let vmaf = compare(&reference, &ours, |s| {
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
            && env::var_os("WMEDIA_BENCH_WORKERS").is_some())
}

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
