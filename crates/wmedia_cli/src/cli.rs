//! Keep command-line conventions separate from the encoder and input reader.
use super::input::Format;
use clap::{Command, arg, error::ErrorKind, value_parser};
use std::{env, path::PathBuf};
use wmedia::h264_enc::{EncodingMode, RateControl};

pub struct Args {
    pub input: PathBuf,
    pub output: PathBuf,
    pub raw: Option<Format>,
    pub start: Option<f64>,
    pub duration: Option<f64>,
    pub mode: EncodingMode,
    pub rate: RateControl,
}

fn bitrate(s: &str) -> Result<u32, &'static str> {
    let (digits, scale) = if let Some(n) = s.strip_suffix(['k', 'K']) {
        (n, 1000)
    } else if let Some(n) = s.strip_suffix(['m', 'M']) {
        (n, 1_000_000)
    } else {
        (s, 1)
    };
    digits
        .parse::<u32>()
        .ok()
        .and_then(|n| n.checked_mul(scale))
        .filter(|n| *n > 0)
        .ok_or("expected positive bps, e.g. 2500k or 4M")
}

fn command() -> Command {
    Command::new("wmedia")
        .about("Experimental H.264 visual test tool (video only)")
        .override_usage("wmedia [OPTIONS] <INPUT> (-o <FILE> | <OUTPUT>)")
        .args([
            arg!(<INPUT> "Local video via ffmpeg, .y4m or raw I420 ('-' for Y4M/I420 stdin)")
                .value_parser(value_parser!(PathBuf)),
            arg!([OUTPUT] "New .mp4, .h264 or .264 file").value_parser(value_parser!(PathBuf)),
            arg!(-o --output <FILE> "New .mp4, .h264 or .264 file")
                .value_parser(value_parser!(PathBuf))
                .required_unless_present("OUTPUT")
                .conflicts_with("OUTPUT"),
            arg!(--mode <MODE>)
                .value_parser(["recording", "live", "zero"])
                .default_value("recording"),
            arg!(--crf <CRF> "Recording quality, 0..51 (default 27, lower for higher quality)")
                .value_parser(value_parser!(u8).range(0..=51)),
            arg!(--bitrate <BPS> "Live/zero bitrate (default 4M, also accepts 2500k)")
                .value_parser(bitrate)
                .conflicts_with("crf"),
            arg!(--start <SECONDS> "Seek in a local video file").value_parser(value_parser!(f64)),
            arg!(--duration <SECONDS> "Limit a local video clip").value_parser(value_parser!(f64)),
            arg!(--raw <FORMAT> "Read I420, e.g. 1920x1080@30000/1001")
                .value_parser(|s: &str| Format::raw(s).map_err(|e| e.to_string()))
                .conflicts_with_all(["start", "duration"]),
        ])
}

pub fn parse() -> std::io::Result<Option<Args>> {
    let mut cmd = command();
    if env::args_os().len() == 1 {
        cmd.print_help()?;
        return Ok(None);
    }
    let mut m = cmd.get_matches_mut();
    let mut invalid = |msg| cmd.error(ErrorKind::ValueValidation, msg).exit();
    let start = m.remove_one::<f64>("start");
    let duration = m.remove_one::<f64>("duration");
    if start.is_some_and(|x| !x.is_finite() || x < 0.)
        || duration.is_some_and(|x| !x.is_finite() || x <= 0.)
    {
        invalid("expected nonnegative start and positive duration in seconds");
    }
    let mode = match m.get_one::<String>("mode").unwrap().as_str() {
        "zero" => EncodingMode::ZeroLatency,
        "live" => EncodingMode::Live,
        _ => EncodingMode::Recording,
    };
    let rate = if mode == EncodingMode::Recording {
        if m.contains_id("bitrate") {
            invalid("--bitrate requires --mode live or zero");
        }
        RateControl::Crf(m.remove_one("crf").unwrap_or(27))
    } else {
        if m.contains_id("crf") {
            invalid("--crf requires --mode recording");
        }
        let bitrate = m.remove_one("bitrate").unwrap_or(4_000_000);
        RateControl::Abr {
            bitrate,
            vbv_buffer: bitrate,
        }
    };
    let output = m.remove_one("output").or_else(|| m.remove_one("OUTPUT"));
    Ok(Some(Args {
        input: m.remove_one("INPUT").unwrap(),
        output: output.unwrap(),
        raw: m.remove_one("raw"),
        start,
        duration,
        mode,
        rate,
    }))
}
