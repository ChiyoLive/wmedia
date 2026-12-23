//! Local H.264 visual checks through the public wmedia facade.
#![cfg_attr(all(target_os = "windows", target_arch = "x86_64"), deny(unsafe_code))]
#![cfg_attr(
    not(all(target_os = "windows", target_arch = "x86_64")),
    forbid(unsafe_code)
)]

mod cli;
#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
mod hybrid;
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
    core::{Encoder, FramePool, Output, Session, TimeBase, Timestamp},
    format::{Container, Recording},
    h264_enc::PreparedFrame,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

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
    args: &Args,
    mut src: input::Source<'_>,
    mux: Option<Recording>,
    out: &mut (impl Write + Send),
) -> Result<Stats> {
    let (mode, rate) = args.encoding();
    let input::Format { size, interval } = src.format;
    let (den, num) = interval.ratio();
    let keyint = mode
        .recommended_keyframe_interval(interval)
        .ok_or("frame rate cannot represent the keyframe interval")?;
    let preset = if args.game_detail() {
        "recording (tune game)"
    } else if mode == wmedia::h264_enc::EncodingMode::Recording {
        "recording"
    } else if preset::APPLE {
        "mac-dev4"
    } else {
        "mac-dev3"
    };
    eprintln!(
        "{}x{} @ {num}/{den} fps, {preset} {:?} {:?}, max GOP {keyint} frames",
        size.width, size.height, mode, rate
    );
    let session = preset::open(size, interval, mode, rate, keyint, args)?;
    let capacity = mode.lookahead() + 1;
    #[cfg(not(target_arch = "wasm32"))]
    if src.prefetch
        && mode.lookahead() > 0
        && let Some(workers) = session.pool
    {
        // Keep the caller reading and the encoder on its own slice pool.
        // A rendezvous bounds read-ahead to one additional pooled frame.
        let mut pool = FramePool::new(size, capacity + 1).ok_or("invalid frame pool")?;
        let decoder = src.decoder.take();
        let mut analyzer = session.encoder.input_analyzer();
        let mut result = None;
        let slot = &mut result;
        workers.in_place_scope(move |scope| {
            let (tx, rx) = std::sync::mpsc::sync_channel(0);
            scope.spawn(move |_| {
                let encoded = drain(session.encoder, interval, mux, out, || rx.recv()?);
                if encoded.is_err()
                    && let Some(child) = decoder
                {
                    // Release a reader blocked in the decoder's stdout.
                    let _ = child.kill();
                }
                *slot = Some(encoded);
            });
            loop {
                let frame = src.next(&mut pool).map(|input| {
                    input.map(|frame| match &mut analyzer {
                        Some(a) => a.prepare(frame),
                        None => frame.into(),
                    })
                });
                let done = !matches!(frame, Ok(Some(_)));
                if tx.send(frame).is_err() || done {
                    break;
                }
            }
        });
        return result.expect("encoder task completed");
    }
    let mut pool = FramePool::new(size, capacity).ok_or("invalid frame pool")?;
    drain(session.encoder, interval, mux, out, || {
        Ok(src.next(&mut pool)?.map(Into::into))
    })
}

fn drain(
    mut enc: wmedia::h264_enc::H264Encoder,
    interval: TimeBase,
    mut mux: Option<Recording>,
    out: &mut impl Write,
    mut next: impl FnMut() -> Result<Option<PreparedFrame>>,
) -> Result<Stats> {
    let (den, num) = interval.ratio();
    let (mut sent, mut written) = (0, 0);
    let mut bytes = 0;
    let mut last_update = Instant::now();
    let mut draining = false;
    loop {
        if !draining {
            if let Some(mut frame) = next()? {
                frame.set_pts(Some(Timestamp {
                    ticks: sent,
                    time_base: interval,
                }));
                enc.send_prepared(frame)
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
    let output = args.output();
    let mux = match extension(output).as_str() {
        "mp4" => Some(Recording::new(Container::Mp4, None)?),
        "264" | "h264" => None,
        _ => return Err("output must end in .mp4, .264 or .h264".into()),
    };
    let file = File::create_new(output)
        .map_err(|e| format!("cannot create {} ({e})", output.display()))?;
    let result = input::read(&args, |src| {
        encode(&args, src, mux, &mut BufWriter::new(file))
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
