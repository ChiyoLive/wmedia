//! Local H.264 visual checks through the public wmedia facade.
#![forbid(unsafe_code)]

mod cli;
mod input;
mod preset;

use cli::Args;
use std::{
    fs::{self, File},
    io::{BufWriter, Write},
    path::Path,
    process::ExitCode,
    time::{Duration, Instant},
};
use wmedia::{
    core::{Encoder, FramePool, Output, Session, Timestamp},
    format::{Container, Recording},
    h264_enc::{EncodingMode, RateControl},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

struct Stats {
    frames: i64,
    seconds: f64,
    bytes: u64,
}

fn encode(
    mode: EncodingMode,
    rate: RateControl,
    mut src: input::Source<'_>,
    mut mux: Option<Recording>,
    out: &mut impl Write,
) -> Result<Stats> {
    let input::Format { size, interval } = src.format;
    let (den, num) = interval.ratio();
    let keyint = mode
        .recommended_keyframe_interval(interval)
        .ok_or("frame rate cannot represent the keyframe interval")?;
    eprintln!(
        "{}x{} @ {num}/{den} fps, mac-dev3 {:?} {:?}, max GOP {keyint} frames",
        size.width, size.height, mode, rate
    );
    let mut enc = preset::open(size, interval, mode, rate, keyint)?;
    let mut pool = FramePool::new(size, mode.lookahead() + 1).ok_or("invalid frame pool")?;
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
    let Some(args) = cli::parse()? else {
        return Ok(());
    };
    let (mode, rate) = args.encoding();
    let output = args.output();
    let mux = match extension(output).as_str() {
        "mp4" => Some(Recording::new(Container::Mp4, None)?),
        "264" | "h264" => None,
        _ => return Err("output must end in .mp4, .264 or .h264".into()),
    };
    let file = File::create_new(output)
        .map_err(|e| format!("cannot create {} ({e})", output.display()))?;
    let result = input::read(&args, |src| {
        encode(mode, rate, src, mux, &mut BufWriter::new(file))
    });
    match result {
        Ok(stats) => eprintln!(
            "{} frames written to {} ({:.2} s, H.264 {:.0} kb/s)",
            stats.frames,
            output.display(),
            stats.seconds,
            stats.bytes as f64 * 0.008 / stats.seconds
        ),
        Err(e) => {
            fs::remove_file(output)?;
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
