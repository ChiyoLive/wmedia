//! Keep command-line conventions separate from the encoder and input reader.
use super::input::Format;
use clap::{CommandFactory, Parser, ValueEnum, error::ErrorKind, value_parser};
use std::{
    env,
    path::{Path, PathBuf},
};
use wmedia::core::ColorTags;
use wmedia::h264_enc::{EncodingMode, Profile, RateControl};

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum InputBackend {
    Auto,
    Wmedia,
    Ffmpeg,
}

#[derive(Clone, Copy, ValueEnum)]
enum Mode {
    Recording,
    Live,
    Zero,
}

#[derive(Clone, Copy, ValueEnum)]
enum CliProfile {
    High,
    Baseline,
}

#[derive(Clone, Copy, ValueEnum)]
enum Color {
    Bt709,
    Bt601,
    Bt2020,
}

#[derive(Clone, Copy, ValueEnum)]
enum Tune {
    Game,
}

/// Experimental H.264 visual test tool (video only)
#[derive(Parser)]
#[command(
    name = "wmedia",
    override_usage = "wmedia [OPTIONS] <INPUT> (-o <FILE> | <OUTPUT>)"
)]
pub struct Args {
    /// Local video, .y4m or raw I420 ('-' for streaming input)
    pub input: PathBuf,
    /// Compressed video input. Auto tries wmedia first. Use wmedia to forbid external decoding
    #[arg(long, value_enum, default_value_t = InputBackend::Auto)]
    pub input_backend: InputBackend,
    /// New .mp4, .h264 or .264 file
    output: Option<PathBuf>,
    /// New .mp4, .h264 or .264 file
    #[arg(
        short = 'o',
        long = "output",
        value_name = "FILE",
        required_unless_present = "output",
        conflicts_with = "output"
    )]
    output_file: Option<PathBuf>,
    /// Maximum keyframe interval is 4 seconds for recording and 2 for live/zero
    #[arg(long, value_enum, default_value_t = Mode::Recording)]
    mode: Mode,
    /// H.264 profile (default high; baseline is supported only with --mode zero)
    #[arg(long, value_enum)]
    profile: Option<CliProfile>,
    /// Maximum slices and workers per picture. More slices can change quality
    #[arg(long, default_value_t = 4, value_parser = value_parser!(u8).range(1..=16))]
    pub slices: u8,
    /// Optional Recording preference for persistent game detail
    #[arg(long, value_enum)]
    tune: Option<Tune>,
    #[arg(long, hide = true, conflicts_with = "tune")]
    recording_game: bool,
    /// Write these colour tags. Does not convert the input
    #[arg(long, value_enum)]
    color: Option<Color>,
    /// Tag samples as full range instead of limited range
    #[arg(long, requires = "color")]
    full_range: bool,
    /// Let Windows place slice workers without physical-core or performance-core preferences
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    #[arg(long)]
    pub system_scheduling: bool,
    /// Recording quality, 0..51 (default 27, lower for higher quality)
    #[arg(long, value_parser = value_parser!(u8).range(0..=51))]
    crf: Option<u8>,
    /// Live/zero bitrate (default 4M, also accepts 2500k)
    #[arg(long, value_name = "BPS", value_parser = bitrate, conflicts_with = "crf")]
    bitrate: Option<u32>,
    /// Skip to this time in compressed video
    #[arg(long, value_name = "SECONDS")]
    pub start: Option<f64>,
    /// Limit a compressed video clip
    #[arg(long, value_name = "SECONDS")]
    pub duration: Option<f64>,
    /// Read I420, e.g. 1920x1080@30000/1001
    #[arg(long, value_name = "FORMAT", conflicts_with_all = ["start", "duration"],
        value_parser = |s: &str| Format::raw(s).map_err(|e| e.to_string()))]
    pub raw: Option<Format>,
}

impl Args {
    pub fn color(&self) -> Option<ColorTags> {
        let tags = match self.color? {
            Color::Bt709 => ColorTags::BT709,
            Color::Bt601 => ColorTags::BT601_525,
            Color::Bt2020 => ColorTags::BT2020,
        };
        Some(ColorTags {
            full_range: self.full_range,
            ..tags
        })
    }

    pub fn profile(&self) -> Option<Profile> {
        self.profile.map(|p| match p {
            CliProfile::High => Profile::High,
            CliProfile::Baseline => Profile::Baseline,
        })
    }

    pub fn game_detail(&self) -> bool {
        matches!(self.tune, Some(Tune::Game)) || self.recording_game
    }

    pub fn output(&self) -> &Path {
        self.output_file
            .as_deref()
            .or(self.output.as_deref())
            .expect("clap requires an output")
    }

    pub fn encoding(&self) -> (EncodingMode, RateControl) {
        let mode = match self.mode {
            Mode::Recording => EncodingMode::Recording,
            Mode::Live => EncodingMode::Live,
            Mode::Zero => EncodingMode::ZeroLatency,
        };
        let rate = if mode == EncodingMode::Recording {
            RateControl::Crf(self.crf.unwrap_or(27))
        } else {
            let bitrate = self.bitrate.unwrap_or(4_000_000);
            RateControl::Abr {
                bitrate,
                vbv_size: bitrate,
            }
        };
        (mode, rate)
    }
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

pub fn parse() -> std::io::Result<Option<Args>> {
    if env::args_os().len() == 1 {
        Args::command().print_help()?;
        return Ok(None);
    }
    let args = Args::parse();
    let invalid = |msg| -> ! {
        Args::command()
            .error(ErrorKind::ValueValidation, msg)
            .exit()
    };
    if args.start.is_some_and(|x| !x.is_finite() || x < 0.)
        || args.duration.is_some_and(|x| !x.is_finite() || x <= 0.)
    {
        invalid("expected nonnegative start and positive duration in seconds");
    }
    if matches!(args.profile, Some(CliProfile::Baseline)) && !matches!(args.mode, Mode::Zero) {
        invalid("--profile baseline requires --mode zero");
    }
    if matches!(args.mode, Mode::Recording) {
        if args.bitrate.is_some() {
            invalid("--bitrate requires --mode live or zero");
        }
    } else if args.recording_game {
        invalid("--recording-game requires --mode recording");
    } else if args.tune.is_some() {
        invalid("--tune requires --mode recording");
    } else if args.crf.is_some() {
        invalid("--crf requires --mode recording");
    }
    Ok(Some(args))
}
