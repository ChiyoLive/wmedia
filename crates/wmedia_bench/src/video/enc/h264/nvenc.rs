//! Runs NVENC with pictures that the same GPU decodes, or with raw ones.
use super::run::{Log, Pictures, Run, Settings};
use crate::{
    Result,
    video::dec::{Player, gpu::Hardware, h264::Units},
};
use std::{
    path::Path,
    time::{Duration, Instant},
};
use wmedia_core::{
    AnyFrame, ColorTags, Encoder as _, Output, PixelFormat, Session, SubmitError, Video,
};
use wmedia_h264::H264;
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

struct Recorder {
    encoder: Encoder,
    log: Log,
    pace: Option<Duration>,
}

impl Recorder {
    fn new(
        run: &Run,
        device: &Device,
        size: Video,
        input: PixelFormat,
        color: Option<ColorTags>,
    ) -> Result<Self> {
        let log = Log::new(run)?;
        let nvenc = Nvenc::open(device.clone())?;
        let (tuning, b_pictures) = match run.settings {
            Settings::Live => (Tuning::LowLatency, 0),
            Settings::Recording => (Tuning::HighQuality, 2),
            Settings::Zero => return Err("NVENC has the settings live and recording".into()),
        };
        let qp = run.rate.qp.ok_or("NVENC takes only --qp")?;
        let mut config = nvenc.preset(Preset::P4, tuning, input)?;
        config.profile = Profile::High;
        config.vui.color = color;
        config.rate.mode = RateMode::ConstantQp;
        config.rate.constant_qp = Qp::all(qp.into());
        config.structure.gop_length = GOP;
        config.structure.idr_period = GOP;
        config.structure.anchor_distance = b_pictures + 1;
        Ok(Self {
            encoder: nvenc.encoder(config, size, run.fps, run.fps)?,
            log,
            pace: run.pace(),
        })
    }

    fn push(&mut self, image: impl Into<Image>) -> Result<()> {
        let mut picture = Picture::new(image, Some(self.log.pts()));
        loop {
            let now = Instant::now();
            match self.encoder.send(picture) {
                Ok(()) => {
                    self.log.sent(now);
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
        if let (Some(pace), (Some(first), sent)) = (self.pace, self.log.progress()) {
            // Receive packets as they come until the next picture is due.
            let due = first + pace * sent;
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
                Output::Ready(packet) => _ = self.log.packet(&packet)?,
                Output::End => return Ok(true),
                Output::Pending | Output::NeedInput => return Ok(false),
            }
        }
    }

    fn finish(mut self, start: Instant, gpu: &Gpu) -> Result<()> {
        self.encoder.finish()?;
        if !self.drain()? {
            while !self.wait()? {}
        }
        let elapsed = start.elapsed();
        eprintln!("gpu={}", gpu.adapter.name);
        eprintln!("driver={}", gpu.driver.as_deref().unwrap_or("unknown"));
        self.log.finish(elapsed)
    }
}

pub(super) fn run(run: &Run, interface: Interface) -> Result<()> {
    if run.checksums.is_some() {
        return Err("NVENC returns no reconstruction".into());
    }
    let gpus = probe()?;
    let gpu = gpus
        .iter()
        .find(|gpu| gpu.h264.is_ok())
        .ok_or("no NVIDIA GPU that encodes H.264")?;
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
    let mut hardware = Hardware::<H264>::on(device.clone())?;
    hardware.frames = HELD;
    let mut player = Player::<Hardware<H264>>::new(&hardware, 0)?;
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
    // The encoder copies each picture before it returns.
    let mut pictures = Pictures::open(run, size, 1)?;
    let mut recorder = Recorder::new(run, device, size, PixelFormat::Yuv420p, None)?;
    while let Some(frame) = pictures.read()? {
        recorder.push(AnyFrame::from(frame))?;
    }
    Ok(recorder)
}
