//! Runs the encoders of Media Foundation with raw pictures.
use super::run::{Log, Pictures, Run, Settings};
use crate::Result;
use std::time::{Duration, Instant};
use wmedia_core::{AnyFrame, Encoder as _, Output, Session, SubmitError};
use wmedia_hw::mf::{CodecKind, H264Config, H264Encoder, RateControl, probe};

/// The encoder is stuck if a picture takes longer.
const LIMIT: Duration = Duration::from_secs(10);
/// Distance between keyframes, two seconds at 60 Hz.
const GOP: u32 = 120;

struct Recorder {
    encoder: H264Encoder,
    log: Log,
    pace: Option<Duration>,
}

impl Recorder {
    fn push(&mut self, mut frame: AnyFrame) -> Result<()> {
        frame.pts = Some(self.log.pts());
        loop {
            let now = Instant::now();
            match self.encoder.send(frame) {
                Ok(()) => {
                    self.log.sent(now);
                    break;
                }
                Err(SubmitError::Full(back)) => {
                    frame = back;
                    self.wait()?;
                }
                Err(SubmitError::Failed(_, error)) => return Err(error.into()),
                Err(_) => return Err("the encoder refuses the picture".into()),
            }
        }
        self.drain()?;
        if let (Some(pace), (Some(first), sent)) = (self.pace, self.log.progress()) {
            // Receive packets as they come until the next picture is due.
            let due = first + pace * sent;
            while let left = due.saturating_duration_since(Instant::now())
                && !left.is_zero()
            {
                // The packet may come after the request for the next picture.
                if !self.encoder.wait(left) {
                    std::thread::sleep(left.min(Duration::from_millis(1)));
                }
                self.drain()?;
            }
        }
        Ok(())
    }

    fn wait(&mut self) -> Result<bool> {
        let start = Instant::now();
        // False also means that it takes the next picture.
        if !self.encoder.wait(LIMIT) && start.elapsed() >= LIMIT {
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
}

pub(super) fn run(run: &Run, hardware: bool) -> Result<()> {
    if run.checksums.is_some() {
        return Err("Media Foundation returns no reconstruction".into());
    }
    let size = run.size.ok_or("Media Foundation takes only raw pictures")?;
    let quality = run
        .rate
        .quality
        .ok_or("Media Foundation takes only --quality")?;
    let mut config = H264Config::new(RateControl::Quality(quality));
    config.keyframe_interval = GOP;
    match run.settings {
        Settings::Live => {}
        Settings::Recording => {
            config.low_latency = false;
            // Hardware encoders mostly have none.
            config.b_frames = if hardware { 0 } else { 2 };
        }
        Settings::Zero => return Err("use the settings live or recording".into()),
    }
    let codecs = probe()?;
    let codec = codecs
        .iter()
        .find(|c| c.kind == CodecKind::H264Encoder && c.hardware == hardware)
        .ok_or("Windows has no such encoder")?;
    // The encoder copies each picture before it returns.
    let mut pictures = Pictures::open(run, size, 1)?;
    let start = Instant::now();
    let mut recorder = Recorder {
        log: Log::new(run)?,
        encoder: H264Encoder::new(codec, config, size, run.fps, run.fps)?,
        pace: run.pace(),
    };
    while let Some(frame) = pictures.read()? {
        recorder.push(frame.into())?;
    }
    recorder.encoder.finish()?;
    if !recorder.drain()? {
        while !recorder.wait()? {}
    }
    let elapsed = start.elapsed();
    eprintln!("gpu={}", codec.name);
    recorder.log.finish(elapsed)
}
