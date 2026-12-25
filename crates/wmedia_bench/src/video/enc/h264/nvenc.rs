//! Times NVENC with pictures that a GPU decodes, or with raw ones.
//!
//! `tools/video/enc/encode.py` runs this command and measures the process.
use super::{frame_interval, read_plane};
use crate::{
    Result,
    video::{
        dec::{
            Player,
            h264::{Units, gpu::Hardware},
        },
        percentile,
    },
};
use clap::{Args, ValueEnum, value_parser};
use std::{
    fs::File,
    io::{BufWriter, Seek, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use wmedia_core::{
    ColorTags, Encoder as _, FramePool, Output, Packet, PixelFormat, Session, SubmitError,
    TimeBase, Timestamp, Video, Yuv420p,
};
use wmedia_hw::{
    d3d::{Device, Interface},
    nvenc::{Encoder, Gpu, Image, Nvenc, Picture, Preset, Profile, Qp, RateMode, Tuning, probe},
};

/// Decoded pictures that the encoder can keep: those it codes at once and
/// those that wait for a later reference.
const HELD: u8 = 12;
/// The GPU is stuck if a picture takes longer.
const LIMIT: Duration = Duration::from_secs(10);
/// Longest distance between keyframes, two seconds at 60 Hz.
const GOP: u32 = 120;

/// Who encodes.
#[derive(Clone, Copy, ValueEnum)]
enum Backend {
    /// First NVIDIA GPU, through Direct3D 12
    NvencD3d12,
    /// First NVIDIA GPU, through Direct3D 11
    NvencD3d11,
}

/// How to encode. Both use preset P4.
#[derive(Clone, Copy, ValueEnum)]
enum Settings {
    /// Tuned for low latency, without B pictures
    Live,
    /// Tuned for quality, with two B pictures in a row
    Recording,
}

/// Settings of [Command::Run](super::Command::Run).
#[derive(Args)]
pub struct Run {
    /// Raw stream to decode on the same GPU, or packed 8-bit I420 with --size
    input: PathBuf,
    /// Who encodes
    #[arg(long, value_enum)]
    backend: Backend,
    /// How to encode
    #[arg(long, value_enum)]
    settings: Settings,
    /// QP of all pictures, so that two encoders have the same work
    #[arg(long, default_value_t = 28, value_parser = value_parser!(u8).range(..=51))]
    qp: u8,
    /// Size of raw pictures, such as 1920x1080
    #[arg(long, value_parser = raw_size)]
    size: Option<Video>,
    /// Integer or ratio such as 30000/1001
    #[arg(long, default_value = "60", value_parser = frame_interval)]
    fps: TimeBase,
    /// Stop after so many pictures. Raw input starts again at its end
    #[arg(long, value_parser = value_parser!(u32).range(1..))]
    frames: Option<u32>,
    /// Send the pictures at the frame rate instead of as fast as possible
    #[arg(long)]
    paced: bool,
    /// Write the stream to this file
    #[arg(long)]
    output: Option<PathBuf>,
}

fn raw_size(value: &str) -> std::result::Result<Video, String> {
    let parse = |v: &str| v.parse().ok().filter(|v| v % 2 == 0);
    value
        .split_once('x')
        .and_then(|(w, h)| Video::new(parse(w)?, parse(h)?))
        .ok_or_else(|| "expected even WIDTHxHEIGHT".into())
}

struct Recorder {
    encoder: Encoder,
    opened: Instant,
    time_base: TimeBase,
    /// Time between two pictures, unless they go as fast as possible.
    pace: Option<Duration>,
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

impl Recorder {
    fn new(
        run: &Run,
        device: &Device,
        size: Video,
        input: PixelFormat,
        color: Option<ColorTags>,
    ) -> Result<Self> {
        let opened = Instant::now();
        let nvenc = Nvenc::open(device.clone())?;
        let (tuning, b_pictures) = match run.settings {
            Settings::Live => (Tuning::LowLatency, 0),
            Settings::Recording => (Tuning::HighQuality, 2),
        };
        let mut config = nvenc.preset(Preset::P4, tuning, input)?;
        config.profile = Profile::High;
        config.vui.color = color;
        config.rate.mode = RateMode::ConstantQp;
        config.rate.constant_qp = Qp::all(run.qp.into());
        config.structure.gop_length = GOP;
        config.structure.idr_period = GOP;
        config.structure.anchor_distance = b_pictures + 1;
        let (num, den) = run.fps.ratio();
        let pace = Duration::from_secs(num.into()) / den;
        Ok(Self {
            encoder: nvenc.encoder(config, size, run.fps, run.fps)?,
            opened,
            time_base: run.fps,
            pace: run.paced.then_some(pace),
            sent: Vec::new(),
            latency: Vec::new(),
            first_packet: Duration::ZERO,
            delay: 0,
            bytes: 0,
            last_dts: None,
            output: run
                .output
                .as_ref()
                .map(|path| File::create(path).map(BufWriter::new))
                .transpose()?,
        })
    }

    fn push(&mut self, image: impl Into<Image>) -> Result<()> {
        let pts = Timestamp {
            ticks: self.sent.len() as i64,
            time_base: self.time_base,
        };
        let mut picture = Picture::new(image, Some(pts));
        loop {
            let now = Instant::now();
            match self.encoder.send(picture) {
                Ok(()) => {
                    self.sent.push(now);
                    self.latency.push(None);
                    break;
                }
                Err(SubmitError::Full(back)) => {
                    picture = back;
                    self.wait()?;
                }
                Err(SubmitError::Failed(_, error)) => return Err(error.into()),
                Err(_) => return Err("the encoder refuses the picture".into()),
            }
        }
        if let (Some(pace), Some(first)) = (self.pace, self.sent.first()) {
            // Receive packets as they come until the next picture is due.
            let due = *first + pace * self.sent.len() as u32;
            loop {
                self.drain()?;
                let left = due.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                if !self.encoder.wait(left) {
                    std::thread::sleep(due.saturating_duration_since(Instant::now()));
                }
            }
        }
        self.drain()?;
        Ok(())
    }

    fn wait(&mut self) -> Result<bool> {
        if !self.encoder.wait(LIMIT) {
            return Err("the encoder does not go on".into());
        }
        self.drain()
    }

    /// Take the packets that are ready. Return whether all have come.
    fn drain(&mut self) -> Result<bool> {
        loop {
            match self.encoder.receive()? {
                Output::Ready(packet) => self.packet(&packet)?,
                Output::End => return Ok(true),
                Output::Pending | Output::NeedInput => return Ok(false),
            }
        }
    }

    fn packet(&mut self, packet: &Packet<Video>) -> Result<()> {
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
        Ok(())
    }

    fn finish(mut self, start: Instant, gpu: &Gpu) -> Result<()> {
        self.encoder.finish()?;
        if !self.drain()? {
            while !self.wait()? {}
        }
        let seconds = start.elapsed().as_secs_f64();
        if let Some(mut output) = self.output {
            output.flush()?;
        }
        let mut latency: Vec<_> = self.latency.into_iter().flatten().collect();
        if latency.len() != self.sent.len() {
            return Err(format!("{} pictures, {} packets", self.sent.len(), latency.len()).into());
        }
        latency.sort_unstable();
        eprintln!("gpu={}", gpu.adapter.name);
        eprintln!("driver={}", gpu.driver.as_deref().unwrap_or("unknown"));
        eprintln!("frames={}", latency.len());
        eprintln!("bytes={}", self.bytes);
        eprintln!("seconds={seconds:.6}");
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

/// Encode and print what it took.
pub fn run(run: &Run) -> Result<()> {
    let gpus = probe()?;
    let gpu = gpus
        .iter()
        .find(|gpu| gpu.h264.is_ok())
        .ok_or("no NVIDIA GPU that encodes H.264")?;
    let interface = match run.backend {
        Backend::NvencD3d12 => Interface::D3d12,
        Backend::NvencD3d11 => Interface::D3d11,
    };
    let device = Device::on_adapter(gpu.adapter.luid, interface)?;
    let start = Instant::now();
    let recorder = match run.size {
        Some(size) => raw(run, &device, size),
        None => decoded(run, device, &run.input),
    }?;
    recorder.finish(start, gpu)
}

/// Pictures stay in the memory of the GPU between the decoder and the encoder.
fn decoded(run: &Run, device: Device, input: &Path) -> Result<Recorder> {
    let mut hardware = Hardware::on(device.clone())?;
    hardware.frames = HELD;
    let mut player = Player::<Hardware>::new(&hardware, 0)?;
    let limit = run.frames.map_or(usize::MAX, |n| n as usize);
    let packets = Units::open(input)?.take(limit).map(|data| Ok(data?));
    let mut recorder = None;
    player.play(
        packets,
        |frame| {
            if frame.damaged {
                return Err("the input is damaged".into());
            }
            let recorder = match &mut recorder {
                Some(recorder) => recorder,
                empty => empty.insert(Recorder::new(
                    run,
                    &device,
                    frame.size(),
                    PixelFormat::Nv12,
                    frame.color,
                )?),
            };
            recorder.push(frame.clone())
        },
        |_, error| Err(error.into()),
    )?;
    recorder.ok_or_else(|| "no pictures".into())
}

/// Pictures come from the memory of the CPU, like those of a capture program.
fn raw(run: &Run, device: &Device, size: Video) -> Result<Recorder> {
    if !matches!(device, Device::D3d11(_)) {
        return Err("NVENC takes pictures in CPU memory only with Direct3D 11".into());
    }
    let mut input = File::open(&run.input)?;
    let [width, height] = [size.width, size.height].map(|v| v.get() as usize);
    let (length, picture) = (input.metadata()?.len(), (width * height * 3 / 2) as u64);
    if length == 0 || length % picture != 0 {
        return Err("the file has no whole number of pictures".into());
    }
    let held = length / picture;
    let mut recorder = Recorder::new(run, device, size, PixelFormat::Yuv420p, None)?;
    let mut pool = FramePool::<Yuv420p>::new(size, 1).ok_or("frame pool")?;
    for n in 0..run.frames.map_or(held, u64::from) {
        if n > 0 && n % held == 0 {
            input.rewind()?;
        }
        // The encoder copies the picture before it returns.
        let mut frame = pool.try_acquire().ok_or("the picture is still in use")?;
        for (i, width) in [width, width / 2, width / 2].into_iter().enumerate() {
            let (data, stride) = frame.plane_mut(i).ok_or("plane")?;
            read_plane(&mut input, data, stride, width)?;
        }
        recorder.push(wmedia_core::AnyFrame::from(frame.freeze()))?;
    }
    Ok(recorder)
}

#[test]
fn sizes_are_even() {
    assert_eq!(raw_size("1920x1080"), Ok(Video::new(1920, 1080).unwrap()));
    for bad in ["1920", "1921x1080", "1920x1079", "0x2", "x", "2x2x2"] {
        assert!(raw_size(bad).is_err(), "{bad}");
    }
}
