//! Local H.264 visual checks through the public wmedia facade.
#![forbid(unsafe_code)]

mod input;
mod preset;

use std::{
    env,
    fs::{self, File},
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    time::{Duration, Instant},
};
use wmedia::{
    core::{Encoder, FramePool, Output, Session, Timestamp},
    format::{Container, Recording},
    h264_enc::{EncodingMode, RateControl},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const HELP: &str = "wmedia — experimental H.264 visual test tool (video only)

Usage: wmedia INPUT -o OUTPUT.mp4 [options]
       wmedia INPUT -o OUTPUT.h264 [options]

  --mode recording|live|zero   Default recording
  --crf 0..51                  Recording only, default 27 (lower for higher quality)
  --bitrate BPS                Live/zero only, default 4M (also accepts 2500k)
  --start SECONDS              Seek in a local video file
  --duration SECONDS           Limit a local video clip
  --raw WIDTHxHEIGHT@FPS       Read I420, e.g. 1920x1080@30000/1001
  -h, --help                   Print this help

Read .y4m and raw I420 directly, including '-' for stdin. Other local video
files need ffmpeg on PATH. Output must be a new file. No audio or subtitles.";

struct Args {
    input: PathBuf,
    output: PathBuf,
    raw: Option<input::Format>,
    start: Option<f64>,
    duration: Option<f64>,
    mode: EncodingMode,
    rate: RateControl,
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn bitrate(s: &str) -> Result<u32> {
    let (digits, scale) = if let Some(n) = s.strip_suffix(['k', 'K']) {
        (n, 1000)
    } else if let Some(n) = s.strip_suffix(['m', 'M']) {
        (n, 1_000_000)
    } else {
        (s, 1)
    };
    digits
        .parse::<u32>()?
        .checked_mul(scale)
        .filter(|n| *n > 0)
        .ok_or_else(|| "invalid bitrate".into())
}

fn parse() -> Result<Option<Args>> {
    let mut args = env::args_os().skip(1).peekable();
    if args.peek().is_none() {
        return Ok(None);
    }
    let (mut input, mut output, mut raw) = (None, None, None);
    let (mut start, mut duration, mut mode, mut crf, mut bps) = (None, None, None, None, None);
    while let Some(arg) = args.next() {
        let mut value = || -> Result<String> {
            args.next()
                .and_then(|s| s.into_string().ok())
                .ok_or_else(|| format!("expected value for {}", arg.to_string_lossy()).into())
        };
        match arg.to_str() {
            Some("-h" | "--help") => return Ok(None),
            Some("-o" | "--output") if output.is_none() => {
                output = Some(PathBuf::from(args.next().ok_or("missing output path")?));
            }
            Some("--raw") if raw.is_none() => raw = Some(input::Format::raw(&value()?)?),
            Some("--start") if start.is_none() => start = Some(value()?.parse::<f64>()?),
            Some("--duration") if duration.is_none() => duration = Some(value()?.parse::<f64>()?),
            Some("--mode") if mode.is_none() => {
                mode = Some(match value()?.as_str() {
                    "recording" => EncodingMode::Recording,
                    "live" => EncodingMode::Live,
                    "zero" => EncodingMode::ZeroLatency,
                    _ => return Err("expected --mode recording, live or zero".into()),
                })
            }
            Some("--crf") if crf.is_none() => crf = Some(value()?.parse::<u8>()?),
            Some("--bitrate") if bps.is_none() => bps = Some(bitrate(&value()?)?),
            Some(s) if s.starts_with('-') && s != "-" => {
                return Err(format!("unknown or repeated option {s}").into());
            }
            _ if input.is_none() => input = Some(PathBuf::from(arg)),
            _ if output.is_none() => output = Some(PathBuf::from(arg)),
            _ => return Err("unexpected argument".into()),
        }
    }
    if start.is_some_and(|x| !x.is_finite() || x < 0.)
        || duration.is_some_and(|x| !x.is_finite() || x <= 0.)
    {
        return Err("expected nonnegative start and positive duration in seconds".into());
    }
    let mode = mode.unwrap_or(EncodingMode::Recording);
    let rate = if mode == EncodingMode::Recording {
        if bps.is_some() || crf.is_some_and(|n| n > 51) {
            return Err("recording accepts --crf 0..51 only".into());
        }
        RateControl::Crf(crf.unwrap_or(27))
    } else {
        if crf.is_some() {
            return Err("live and zero accept --bitrate only".into());
        }
        let bitrate = bps.unwrap_or(4_000_000);
        RateControl::Abr {
            bitrate,
            vbv_buffer: bitrate,
        }
    };
    Ok(Some(Args {
        input: input.ok_or("missing input")?,
        output: output.ok_or("missing output (-o)")?,
        raw,
        start,
        duration,
        mode,
        rate,
    }))
}

struct Stats {
    frames: i64,
    seconds: f64,
    bytes: u64,
}

fn encode(
    args: &Args,
    mut src: input::Source<'_>,
    mut mux: Option<Recording>,
    out: &mut impl Write,
) -> Result<Stats> {
    let input::Format { size, interval } = src.format;
    let (den, num) = interval.ratio();
    eprintln!(
        "{}x{} @ {num}/{den} fps, mac-dev3 {:?} {:?}",
        size.width, size.height, args.mode, args.rate
    );
    let mut enc = preset::open(size, interval, args.mode, args.rate)?;
    let mut pool = FramePool::new(size, args.mode.lookahead() + 1).ok_or("invalid frame pool")?;
    let (mut sent, mut written) = (0, 0);
    let mut bytes = 0;
    let mut last_update = Instant::now();
    let mut draining = false;
    loop {
        if !draining {
            if let Some(mut frame) = src.next(&mut pool)? {
                frame.pts = Some(Timestamp {
                    ticks: sent,
                    time_base: interval,
                });
                enc.send(frame)
                    .map_err(|e| format!("frame {sent} rejected: {e:?}"))?;
                sent += 1;
            } else {
                if sent == 0 {
                    return Err("no input frames".into());
                }
                enc.finish()?;
                draining = true;
            }
        }
        match enc.receive()? {
            Output::Ready(packet) => {
                bytes += packet.data.len() as u64;
                if let Some(mux) = &mut mux {
                    out.write_all(&mux.video(&packet)?)?;
                } else {
                    out.write_all(&packet.data)?;
                }
                written += 1;
                if last_update.elapsed() >= Duration::from_secs(3) {
                    eprintln!("{written} frames encoded");
                    last_update = Instant::now();
                }
            }
            Output::NeedInput if !draining => continue,
            Output::End if draining && written == sent => break,
            _ => {
                return Err(
                    format!("unexpected encoder state after {written}/{sent} frames").into(),
                );
            }
        }
    }
    if let Some(mux) = mux {
        out.write_all(&mux.finish()?)?;
    }
    out.flush()?;
    Ok(Stats {
        frames: written,
        seconds: written as f64 * f64::from(den) / f64::from(num),
        bytes,
    })
}

fn run() -> Result<()> {
    let Some(args) = parse()? else {
        println!("{HELP}");
        return Ok(());
    };
    let mux = match extension(&args.output).as_str() {
        "mp4" => Some(Recording::new(Container::Mp4, None)?),
        "264" | "h264" => None,
        _ => return Err("output must end in .mp4, .264 or .h264".into()),
    };
    let file = File::create_new(&args.output)
        .map_err(|e| format!("cannot create {} ({e})", args.output.display()))?;
    let result = input::read(&args, |src| {
        encode(&args, src, mux, &mut BufWriter::new(file))
    });
    match result {
        Ok(stats) => eprintln!(
            "{} frames written to {} ({:.2} s, H.264 {:.0} kb/s)",
            stats.frames,
            args.output.display(),
            stats.seconds,
            stats.bytes as f64 * 0.008 / stats.seconds
        ),
        Err(e) => {
            fs::remove_file(&args.output)?;
            return Err(e);
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("wmedia: {e} (see --help)");
            ExitCode::FAILURE
        }
    }
}
