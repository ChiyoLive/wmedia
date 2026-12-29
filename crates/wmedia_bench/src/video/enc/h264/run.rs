//! Encodes one input once and prints what it took.
//!
//! `tools/bench.py video enc h264` runs this command and measures the process.
use super::{frame_interval, read_plane, software};
#[cfg(all(windows, target_pointer_width = "64"))]
use super::{mf, nvenc};
use crate::{Result, video::percentile};
use clap::{Args, ValueEnum, value_parser};
use std::{
    fs::File,
    io::{BufWriter, Seek, Write},
    num::NonZeroU8,
    path::PathBuf,
    time::{Duration, Instant},
};
use wmedia_core::{Frame, FramePool, Packet, TimeBase, Timestamp, Video, Yuv420p};

/// Who encodes.
#[derive(Clone, Copy, ValueEnum)]
enum Backend {
    /// Our encoder with its presets
    Software,
    /// First NVIDIA GPU, through Direct3D 12
    #[cfg(all(windows, target_pointer_width = "64"))]
    NvencD3d12,
    /// First NVIDIA GPU, through Direct3D 11
    #[cfg(all(windows, target_pointer_width = "64"))]
    NvencD3d11,
    /// Encoder of Windows on the processor
    #[cfg(all(windows, target_pointer_width = "64"))]
    MfSoftware,
    /// First encoder of a GPU vendor in Windows
    #[cfg(all(windows, target_pointer_width = "64"))]
    MfHardware,
}

/// How to encode. NVENC uses preset P4.
#[derive(Clone, Copy, ValueEnum)]
pub(super) enum Settings {
    /// Each packet comes before the next picture. Only for our encoder
    Zero,
    /// NVENC is tuned for low latency, without B pictures. The encoders of
    /// Windows keep no pictures
    Live,
    /// NVENC is tuned for quality, with two B pictures in a row. The encoder
    /// of Windows on the processor has them too
    Recording,
}

/// Settings of [Command::Run](super::Command::Run).
#[derive(Args)]
pub struct Run {
    /// Packed 8-bit I420 with --size, or a raw stream for NVENC, which the
    /// same GPU decodes
    pub(super) input: PathBuf,
    /// Who encodes
    #[arg(long, value_enum)]
    backend: Backend,
    /// How to encode
    #[arg(long, value_enum)]
    pub(super) settings: Settings,
    #[command(flatten)]
    pub(super) rate: Rate,
    /// CPU workers for the software encoder
    #[arg(long, default_value = "1")]
    pub(super) threads: NonZeroU8,
    /// Horizontal slices, defaults to the worker count up to 16
    #[arg(long, value_parser = value_parser!(u8).range(1..=16))]
    pub(super) slices: Option<u8>,
    /// Size of raw pictures, such as 1920x1080
    #[arg(long, value_parser = raw_size)]
    pub(super) size: Option<Video>,
    /// Integer or ratio such as 30000/1001
    #[arg(long, default_value = "60", value_parser = frame_interval)]
    pub(super) fps: TimeBase,
    /// Stop after so many pictures
    #[arg(long, value_parser = value_parser!(u32).range(1..))]
    pub(super) frames: Option<u32>,
    /// Explicitly repeat raw input for steady-state GPU timing
    #[arg(long, requires_all = ["frames", "size"])]
    repeat_input: bool,
    /// Send the pictures at the frame rate instead of as fast as possible
    #[arg(long)]
    paced: bool,
    /// Write the stream to this file
    #[arg(long)]
    output: Option<PathBuf>,
    /// Write a checksum of each reconstructed picture to this file, in display
    /// order. Only the software encoder has them
    #[arg(long)]
    pub(super) checksums: Option<PathBuf>,
}

/// Bitrate or quality.
#[derive(Args)]
#[group(required = true, multiple = false)]
pub(super) struct Rate {
    /// The same QP for all pictures. NVENC takes no other
    #[arg(long, value_parser = value_parser!(u8).range(..=51))]
    pub qp: Option<u8>,
    /// Quality of the software encoder
    #[arg(long, value_parser = value_parser!(u8).range(..=51))]
    pub crf: Option<u8>,
    /// Quality of the encoders of Windows. They take no other
    #[arg(long, value_parser = value_parser!(u8).range(1..=100))]
    pub quality: Option<u8>,
    /// Bit/s on average, with a buffer of one second
    #[arg(long, value_parser = value_parser!(u32).range(1..))]
    pub bitrate: Option<u32>,
}

fn raw_size(value: &str) -> std::result::Result<Video, String> {
    let parse = |v: &str| v.parse().ok().filter(|v| v % 2 == 0);
    value
        .split_once('x')
        .and_then(|(w, h)| Video::new(parse(w)?, parse(h)?))
        .ok_or_else(|| "expected even WIDTHxHEIGHT".into())
}

impl Run {
    /// Time between two pictures, unless they go as fast as possible.
    pub(super) fn pace(&self) -> Option<Duration> {
        let (num, den) = self.fps.ratio();
        self.paced.then(|| Duration::from_secs(num.into()) / den)
    }
}

/// Encode and print what it took.
pub fn run(run: &Run) -> Result<()> {
    match run.backend {
        Backend::Software => software::run(run),
        #[cfg(all(windows, target_pointer_width = "64"))]
        Backend::NvencD3d12 => nvenc::run(run, wmedia_hw::d3d::Interface::D3d12),
        #[cfg(all(windows, target_pointer_width = "64"))]
        Backend::NvencD3d11 => nvenc::run(run, wmedia_hw::d3d::Interface::D3d11),
        #[cfg(all(windows, target_pointer_width = "64"))]
        Backend::MfSoftware => mf::run(run, false),
        #[cfg(all(windows, target_pointer_width = "64"))]
        Backend::MfHardware => mf::run(run, true),
    }
}

/// Raw pictures from a file, like those of a capture program.
pub(super) struct Pictures {
    input: File,
    pool: FramePool<Yuv420p>,
    width: usize,
    /// Pictures in the file.
    held: u64,
    next: u64,
    end: u64,
}

impl Pictures {
    /// `kept` is the number of pictures in use at once.
    pub(super) fn open(run: &Run, size: Video, kept: usize) -> Result<Self> {
        let input = File::open(&run.input)?;
        let [width, height] = [size.width, size.height].map(|v| v.get() as usize);
        let (length, picture) = (input.metadata()?.len(), (width * height * 3 / 2) as u64);
        if length == 0 || length % picture != 0 {
            return Err("the file has no whole number of pictures".into());
        }
        let held = length / picture;
        let end = run.frames.map_or(held, u64::from);
        if end > held && !run.repeat_input {
            return Err("requested more pictures than the file holds".into());
        }
        Ok(Self {
            input,
            pool: FramePool::new(size, kept).ok_or("frame pool")?,
            width,
            held,
            next: 0,
            end,
        })
    }

    pub(super) fn read(&mut self) -> Result<Option<Frame<Yuv420p>>> {
        if self.next == self.end {
            return Ok(None);
        }
        if self.next > 0 && self.next.is_multiple_of(self.held) {
            self.input.rewind()?;
        }
        self.next += 1;
        let mut frame = self
            .pool
            .try_acquire()
            .ok_or("the pictures are still in use")?;
        let widths = [self.width, self.width / 2, self.width / 2];
        for (i, width) in widths.into_iter().enumerate() {
            let (data, stride) = frame.plane_mut(i).ok_or("plane")?;
            read_plane(&mut self.input, data, stride, width)?;
        }
        Ok(Some(frame.freeze()))
    }
}

/// Checks the packets of an encoder and measures their delay.
pub(super) struct Log {
    opened: Instant,
    time_base: TimeBase,
    /// When each picture went in.
    sent: Vec<Instant>,
    /// From submitting a picture to receiving its packet, by picture.
    latency: Vec<Option<Duration>>,
    first_packet: Duration,
    /// Most pictures that the encoder took after one, before it returned its
    /// packet.
    delay: usize,
    bytes: usize,
    last_dts: Option<i64>,
    output: Option<BufWriter<File>>,
}

impl Log {
    /// Start the clock. Call it before opening the encoder.
    pub(super) fn new(run: &Run) -> Result<Self> {
        let output = run.output.as_ref().map(File::create).transpose()?;
        Ok(Self {
            opened: Instant::now(),
            time_base: run.fps,
            sent: Vec::new(),
            latency: Vec::new(),
            first_packet: Duration::ZERO,
            delay: 0,
            bytes: 0,
            last_dts: None,
            output: output.map(BufWriter::new),
        })
    }

    /// The time of the next picture. Pictures count from zero.
    pub(super) fn pts(&self) -> Timestamp {
        Timestamp {
            ticks: self.sent.len() as i64,
            time_base: self.time_base,
        }
    }

    /// When the first picture went in, and how many did.
    #[cfg(all(windows, target_pointer_width = "64"))]
    pub(super) fn progress(&self) -> (Option<Instant>, u32) {
        (self.sent.first().copied(), self.sent.len() as u32)
    }

    pub(super) fn sent(&mut self, at: Instant) {
        self.sent.push(at);
        self.latency.push(None);
    }

    /// Return the number of the picture in display order.
    pub(super) fn packet(&mut self, packet: &Packet<Video>) -> Result<usize> {
        let timing = packet.timing;
        let (Some(pts), Some(dts)) = (timing.pts, timing.dts) else {
            return Err("a packet has no time".into());
        };
        if pts < dts || self.last_dts.is_some_and(|last| dts <= last) {
            return Err(format!(
                "wrong order: PTS {pts}, DTS {dts} after {:?}",
                self.last_dts
            )
            .into());
        }
        self.last_dts = Some(dts);
        let index = usize::try_from(pts)?;
        let (Some(sent), Some(latency @ None)) =
            (self.sent.get(index), self.latency.get_mut(index))
        else {
            return Err(format!("no picture or a second packet for PTS {pts}").into());
        };
        *latency = Some(sent.elapsed());
        self.delay = self.delay.max(self.sent.len() - 1 - index);
        if self.bytes == 0 {
            if !packet.flags.random_access {
                return Err("the first packet is no keyframe".into());
            }
            self.first_packet = self.opened.elapsed();
        }
        self.bytes += packet.data.len();
        if let Some(output) = &mut self.output {
            output.write_all(&packet.data)?;
        }
        Ok(index)
    }

    /// Print the results of an encoder that has returned everything.
    pub(super) fn finish(self, elapsed: Duration) -> Result<()> {
        if let Some(mut output) = self.output {
            output.flush()?;
        }
        let mut latency: Vec<_> = self.latency.into_iter().flatten().collect();
        if latency.is_empty() || latency.len() != self.sent.len() {
            return Err(format!("{} pictures, {} packets", self.sent.len(), latency.len()).into());
        }
        latency.sort_unstable();
        eprintln!("frames={}", latency.len());
        eprintln!("bytes={}", self.bytes);
        eprintln!("seconds={:.6}", elapsed.as_secs_f64());
        eprintln!(
            "first_packet_ms={:.3}",
            self.first_packet.as_secs_f64() * 1e3
        );
        eprintln!("delay_frames={}", self.delay);
        for percent in [50, 95, 99] {
            let value = percentile(&latency, percent);
            eprintln!("latency_p{percent}_ms={value:.3}");
        }
        Ok(())
    }
}

#[test]
fn sizes_are_even() {
    assert_eq!(raw_size("1920x1080"), Ok(Video::new(1920, 1080).unwrap()));
    for bad in ["1920", "1921x1080", "1920x1079", "0x2", "x", "2x2x2"] {
        assert!(raw_size(bad).is_err(), "{bad}");
    }
}
