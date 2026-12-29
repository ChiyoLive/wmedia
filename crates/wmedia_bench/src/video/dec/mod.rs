//! Decoder driver for every format, and one module per format.
//!
//! `tools/bench.py video dec` runs these commands and measures the process.
pub mod av1;
#[cfg(all(windows, target_pointer_width = "64"))]
pub(super) mod gpu;
pub mod h264;
pub mod h265;
pub(crate) mod ivf;
pub mod vp8;
pub mod vp9;

use super::percentile;
use crate::Result;
use clap::{Args, Subcommand, ValueEnum};
use std::{
    collections::VecDeque,
    error::Error,
    fs::File,
    io::{self, BufWriter, Read, Write},
    num::NonZeroU32,
    ops::ControlFlow,
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    task::{Wake, Waker},
    thread::{self, Thread},
    time::{Duration, Instant},
};
use wmedia_core::{
    Bytes, CodecParameters, Decoder, Frame, Output, Packet, PacketFlags, PacketTiming, Session,
    StreamDesc, SubmitError, Threads, TimeBase, Timestamp, Video, Yuv420p,
};

#[cfg(all(windows, target_pointer_width = "64"))]
const ONLY_H264: &str = "the backend mf decodes only H.264";

/// Name of a part of a standard that a decoder lacks.
type Feature = String;

/// Who decodes.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, ValueEnum)]
pub enum Backend {
    /// Decoder in Rust
    #[default]
    Software,
    /// First GPU with a decoder, through Direct3D 12
    #[cfg(all(windows, target_pointer_width = "64"))]
    D3d12,
    /// First GPU with a decoder, through Direct3D 11
    #[cfg(all(windows, target_pointer_width = "64"))]
    D3d11,
    /// Decoder of Windows on the processor, only for H.264
    #[cfg(all(windows, target_pointer_width = "64"))]
    Mf,
}

/// What a format or a backend adds to the driver. The value holds what an
/// application has before it opens a decoder, such as a device.
pub(super) trait Codec {
    type Error: Error + 'static;
    type Decoder: Decoder<Media = Video, Frame: Picture> + Session<Error = Self::Error>;
    type Packets: Iterator<Item = io::Result<Bytes>>;

    fn parameters() -> CodecParameters;
    /// Zero threads decode on the calling thread.
    fn open(&self, threads: usize) -> Result<Self::Decoder>;
    fn packets(path: &Path) -> io::Result<Self::Packets>;
    fn unsupported(error: &Self::Error) -> Option<Feature>;
    /// Copy a picture from the device to memory.
    fn download(&mut self, _: &<Self::Decoder as Decoder>::Frame) -> Result<()> {
        Err("these pictures already are in memory".into())
    }
    /// The visible samples as FFmpeg's yuv420p or yuv420p10le, plane by plane
    /// without padding.
    fn write(
        &mut self,
        frame: &<Self::Decoder as Decoder>::Frame,
        output: &mut impl Write,
    ) -> Result<()>;
}

/// Finds the pictures in a raw stream.
pub(crate) trait Splitter: Default {
    fn push(&mut self, data: &[u8], output: impl FnMut(Bytes));
    fn finish(&mut self, output: impl FnMut(Bytes));
}

/// Access units, read as they are needed. The file never is in memory as a
/// whole, which would hide what the decoder uses.
pub(crate) struct Units<S> {
    input: Option<File>,
    splitter: S,
    ready: VecDeque<Bytes>,
    buffer: Vec<u8>,
}

impl<S: Splitter> Units<S> {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        Ok(Self {
            input: Some(File::open(path)?),
            splitter: S::default(),
            ready: VecDeque::new(),
            buffer: vec![0; 64 << 10],
        })
    }
}

impl<S: Splitter> Iterator for Units<S> {
    type Item = io::Result<Bytes>;

    fn next(&mut self) -> Option<Self::Item> {
        while self.ready.is_empty() {
            let input = self.input.as_mut()?;
            let ready = &mut self.ready;
            match input.read(&mut self.buffer) {
                Ok(0) => {
                    self.splitter.finish(|unit| ready.push_back(unit));
                    self.input = None;
                }
                Ok(n) => self
                    .splitter
                    .push(&self.buffer[..n], |unit| ready.push_back(unit)),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Some(Err(e)),
            }
        }
        self.ready.pop_front().map(Ok)
    }
}

/// Decoded output, in memory or on a device.
pub(super) trait Picture {
    fn pts(&self) -> Option<Timestamp>;
    fn damaged(&self) -> bool;
    fn size(&self) -> [usize; 2];
}

impl Picture for Frame<Yuv420p> {
    fn pts(&self) -> Option<Timestamp> {
        self.pts
    }

    fn damaged(&self) -> bool {
        self.damaged
    }

    fn size(&self) -> [usize; 2] {
        let size = self.view().size();
        [size.width, size.height].map(|v| v.get() as usize)
    }
}

fn write(frame: &Frame<Yuv420p>, output: &mut impl Write) -> io::Result<()> {
    let view = frame.view();
    for (i, [w, h]) in planes(frame.size()).into_iter().enumerate() {
        let Some(plane) = view.plane(i) else { continue };
        for row in plane.data.chunks(plane.stride).take(h) {
            output.write_all(&row[..w])?;
        }
    }
    Ok(())
}

fn planes([w, h]: [usize; 2]) -> [[usize; 2]; 3] {
    let chroma = [w.div_ceil(2), h.div_ceil(2)];
    [[w, h], chroma, chroma]
}

fn threads(count: usize) -> Result<Threads> {
    #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
    if count > 0 {
        let pool = rayon_core::ThreadPoolBuilder::new()
            .num_threads(count)
            .build()?;
        return Ok(Threads::pool(Arc::new(pool)));
    }
    if count > 0 {
        return Err("threads need a native build with the rayon feature".into());
    }
    Ok(Threads::default())
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Packets of a live source, one after each interval.
struct Pace {
    interval: Duration,
    /// When the first packet was due.
    first: Option<Instant>,
    /// Wakes the thread of the player at these times. Parking with a timeout
    /// would be late by up to 16 ms on Windows.
    alarm: mpsc::Sender<Instant>,
}

impl Pace {
    /// For the calling thread.
    fn new(fps: NonZeroU32) -> Self {
        let player = thread::current();
        let (alarm, times) = mpsc::channel::<Instant>();
        thread::spawn(move || {
            for time in times {
                thread::sleep(time.saturating_duration_since(Instant::now()));
                player.unpark();
            }
        });
        Self {
            interval: Duration::from_secs(1) / fps.get(),
            first: None,
            alarm,
        }
    }

    fn due(&mut self, packet: usize) -> Instant {
        *self.first.get_or_insert_with(Instant::now) + self.interval * packet as u32
    }
}

#[derive(Default)]
pub(super) struct Report {
    frames: usize,
    damaged: usize,
    size: [usize; 2],
    /// Most packets that the decoder took after that of a picture, before it
    /// returned the picture.
    delay: usize,
    /// From submitting a packet, or from when it was due, to receiving its
    /// picture, sorted.
    latency: Vec<Duration>,
    /// From opening the decoder to the first picture.
    first_frame: Duration,
    elapsed: Duration,
    unsupported: Option<Feature>,
}

impl Report {
    fn add(&mut self, frame: &impl Picture, submitted: &[Instant]) -> Result<()> {
        if let Some(pts) = frame.pts() {
            let packet = pts.ticks as usize;
            let sent = submitted.get(packet).ok_or("unknown PTS")?;
            self.latency.push(sent.elapsed());
            self.delay = self.delay.max(submitted.len() - 1 - packet);
        }
        self.frames += 1;
        self.damaged += usize::from(frame.damaged());
        self.size = frame.size();
        Ok(())
    }

    fn print(&self) {
        let [w, h] = self.size;
        eprintln!("frames={}", self.frames);
        eprintln!("size={w}x{h}");
        eprintln!("damaged={}", self.damaged);
        eprintln!("seconds={:.6}", self.elapsed.as_secs_f64());
        eprintln!("first_frame_ms={:.3}", self.first_frame.as_secs_f64() * 1e3);
        eprintln!("delay_packets={}", self.delay);
        for percent in [50, 95, 99] {
            let value = percentile(&self.latency, percent);
            eprintln!("latency_p{percent}_ms={value:.3}");
        }
        if let Some(feature) = &self.unsupported {
            eprintln!("unsupported={feature}");
        }
    }
}

pub(super) struct Player<C: Codec> {
    start: Instant,
    decoder: C::Decoder,
    stream: Arc<StreamDesc<Video>>,
    submitted: Vec<Instant>,
    pace: Option<Pace>,
    report: Report,
}

impl<C: Codec> Player<C> {
    pub(super) fn new(codec: &C, threads: usize) -> Result<Self> {
        let start = Instant::now();
        let mut decoder = codec.open(threads)?;
        decoder.set_waker(&Waker::from(Arc::new(Unpark(thread::current()))));
        Ok(Self {
            start,
            decoder,
            stream: Arc::new(StreamDesc {
                // The parameter sets in the stream have the real size.
                media: Video::new(16, 16).ok_or("size")?,
                codec: C::parameters(),
                // One tick per packet, to find the packet of a picture.
                time_base: TimeBase::new(1, 60).ok_or("time base")?,
            }),
            submitted: Vec::new(),
            pace: None,
            report: Report::default(),
        })
    }

    fn packet(&self, data: Bytes) -> Packet<Video> {
        Packet {
            stream: self.stream.clone(),
            data,
            timing: PacketTiming {
                pts: Some(self.submitted.len() as i64),
                ..PacketTiming::default()
            },
            flags: PacketFlags::default(),
        }
    }

    /// Decode all packets, as fast as possible without a pace. `failed` gets
    /// the errors of single packets and may end it early.
    pub(super) fn play(
        &mut self,
        packets: impl IntoIterator<Item = Result<Bytes>>,
        mut picture: impl FnMut(&<C::Decoder as Decoder>::Frame) -> Result<()>,
        mut failed: impl FnMut(&mut Report, C::Error) -> Result<ControlFlow<()>>,
    ) -> Result<()> {
        let mut packets = packets.into_iter();
        let mut waiting = None;
        let mut finished = false;
        loop {
            let pending = match self.decoder.receive()? {
                Output::Ready(frame) => {
                    if self.report.frames == 0 {
                        self.report.first_frame = self.start.elapsed();
                    }
                    self.report.add(&frame, &self.submitted)?;
                    picture(&frame)?;
                    continue;
                }
                Output::End => return Ok(()),
                Output::Pending => true,
                Output::NeedInput => false,
            };
            // Keep the decoder busy also while it works on the next picture.
            if !finished {
                let next = match waiting.take() {
                    Some(packet) => Some(packet),
                    None => packets.next().transpose()?.map(|data| self.packet(data)),
                };
                let Some(packet) = next else {
                    self.decoder.finish()?;
                    finished = true;
                    continue;
                };
                let mut now = Instant::now();
                if let Some(pace) = &mut self.pace {
                    let due = pace.due(self.submitted.len());
                    if now < due {
                        waiting = Some(packet);
                        pace.alarm.send(due)?;
                        // A finished picture also ends this.
                        thread::park();
                        continue;
                    }
                    // A late packet counts from when it was due.
                    now = due;
                }
                match self.decoder.send(packet) {
                    Err(SubmitError::Full(packet)) if pending => waiting = Some(packet),
                    result => {
                        self.submitted.push(now);
                        match result {
                            Ok(()) => {}
                            Err(SubmitError::Failed(_, e)) => {
                                if failed(&mut self.report, e)?.is_break() {
                                    return Ok(());
                                }
                            }
                            Err(_) => {
                                return Err("the decoder needs input, but rejects it".into());
                            }
                        }
                        continue;
                    }
                }
            }
            if !pending {
                return Err("the decoder did not drain".into());
            }
            thread::park();
        }
    }

    fn end(mut self) -> Report {
        self.report.elapsed = self.start.elapsed();
        self.report.latency.sort_unstable();
        self.report
    }
}

fn decode<C: Codec>(
    codec: &mut C,
    path: &Path,
    threads: usize,
    pace: Option<NonZeroU32>,
    mut picture: impl FnMut(&mut C, &<C::Decoder as Decoder>::Frame) -> Result<()>,
) -> Result<Report> {
    let mut player = Player::<C>::new(codec, threads)?;
    player.pace = pace.map(Pace::new);
    let packets = C::packets(path)?.map(|data| Ok(data?));
    let picture = |frame: &_| picture(codec, frame);
    player.play(packets, picture, |report, error| {
        report.unsupported = C::unsupported(&error);
        match report.unsupported {
            Some(_) => Ok(ControlFlow::Break(())),
            None => Err(error.into()),
        }
    })?;
    // Only a damaged packet can look like two pictures.
    if player.report.latency.len() != player.report.frames {
        return Err("a picture has no PTS".into());
    }
    Ok(player.end())
}

/// The first difference in words, if there is one.
fn difference(size: [usize; 2], ours: &[u8], expected: &[u8]) -> Option<String> {
    let at = ours.iter().zip(expected).position(|(a, b)| a != b)?;
    let planes = planes(size);
    let bytes = ours.len() / planes.iter().map(|[w, h]| w * h).sum::<usize>();
    let mut at = at / bytes;
    let value = |data: &[u8]| {
        let sample = data[bytes * at..].iter().take(bytes).rev();
        sample.fold(0, |all, &byte| all << 8 | u32::from(byte))
    };
    let (a, b) = (value(ours), value(expected));
    for (i, [w, h]) in planes.into_iter().enumerate() {
        if at < w * h {
            let (x, y) = (at % w, at / w);
            return Some(format!("plane {i} sample {x},{y} is {a}, not {b}"));
        }
        at -= w * h;
    }
    None
}

fn compare<C: Codec>(
    codec: &mut C,
    stream: &Path,
    pictures: &Path,
    threads: usize,
) -> Result<Report> {
    let mut expected = File::open(pictures)?;
    let (mut a, mut b) = (Vec::new(), Vec::new());
    let mut count = 0;
    let report = decode(codec, stream, threads, None, |codec, frame| {
        a.clear();
        codec.write(frame, &mut a)?;
        b.resize(a.len(), 0);
        expected
            .read_exact(&mut b)
            .map_err(|_| format!("more than {count} pictures"))?;
        if let Some(text) = difference(frame.size(), &a, &b) {
            let damaged = if frame.damaged() { ", damaged" } else { "" };
            return Err(format!("picture {count}{damaged}: {text}").into());
        }
        count += 1;
        Ok(())
    })?;
    if report.unsupported.is_none() && expected.read(&mut [0])? > 0 {
        return Err(format!("only {count} pictures").into());
    }
    Ok(report)
}

/// Flip bits, overwrite and cut packets.
fn damage<C: Codec>(codec: &C, stream: &Path, mut seed: u32, threads: usize) -> Result<Report> {
    let mut random = |limit: usize| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as usize % limit.max(1)
    };
    let mut player = Player::<C>::new(codec, threads)?;
    let mut bytes = 0;
    let packets = C::packets(stream)?.map_while(|data| {
        let mut data = match data {
            Ok(data) => data.to_vec(),
            Err(e) => return Some(Err(e.into())),
        };
        bytes += data.len();
        // Enough to reach all tools without running for minutes.
        if bytes > 4 << 20 {
            return None;
        }
        let at = random(data.len());
        match random(8) {
            0 | 1 if at < data.len() => data[at] ^= 1 << random(8),
            2 => data[at..]
                .iter_mut()
                .take(6)
                .for_each(|b| *b = random(256) as u8),
            3 => data.truncate(at),
            _ => {}
        }
        Some(Ok(data.into()))
    });
    // Any error is fine here.
    player.play(packets, |_| Ok(()), |_, _| Ok(ControlFlow::Continue(())))?;
    Ok(player.end())
}

/// What to do with a stream.
#[derive(Subcommand)]
pub enum Command {
    /// Decode a stream and print what it took
    Run {
        /// What to decode
        #[command(flatten)]
        input: Input,
        /// Write the pictures to this file, or to stdout for "-"
        #[arg(long)]
        output: Option<PathBuf>,
        /// Send so many packets per second like a live source, instead of as
        /// fast as possible
        #[arg(long, value_name = "FPS")]
        pace: Option<NonZeroU32>,
        /// Copy each picture from the GPU to memory and print how long it takes
        #[arg(long, conflicts_with = "output")]
        download: bool,
    },
    /// Compare all pictures with those of another decoder
    Compare {
        /// What to decode
        #[command(flatten)]
        input: Input,
        /// Raw pictures in display order
        pictures: PathBuf,
    },
    /// Damage a stream at random. Only a crash or a hang is a failure
    Damage {
        /// What to decode
        #[command(flatten)]
        input: Input,
        /// Selects the damage
        seed: u32,
    },
}

/// The stream of a [Command].
#[derive(Args)]
pub struct Input {
    /// Elementary stream
    stream: PathBuf,
    /// Threads of the pool, or 0 to decode on the calling thread
    #[arg(long, default_value_t = 0)]
    threads: usize,
    /// Who decodes
    #[arg(long, value_enum, default_value_t)]
    backend: Backend,
}

impl Command {
    /// Who decodes.
    pub fn backend(&self) -> Backend {
        match self {
            Self::Run { input, .. } | Self::Compare { input, .. } | Self::Damage { input, .. } => {
                input.backend
            }
        }
    }
}

fn run<C: Codec>(mut codec: C, command: Command) -> Result<()> {
    let codec = &mut codec;
    let report = match command {
        Command::Run {
            input,
            download: true,
            pace,
            ..
        } => {
            let mut times = Vec::new();
            let report = decode(codec, &input.stream, input.threads, pace, |codec, frame| {
                let start = Instant::now();
                codec.download(frame)?;
                times.push(start.elapsed());
                Ok(())
            })?;
            times.sort_unstable();
            for percent in [50, 95] {
                let value = percentile(&times, percent);
                eprintln!("download_p{percent}_ms={value:.3}");
            }
            report
        }
        Command::Run {
            input,
            output: None,
            pace,
            ..
        } => decode(codec, &input.stream, input.threads, pace, |_, _| Ok(()))?,
        Command::Run {
            input,
            output: Some(output),
            pace,
            ..
        } => {
            let mut output: BufWriter<Box<dyn Write>> =
                BufWriter::new(if output.as_os_str() == "-" {
                    Box::new(io::stdout())
                } else {
                    Box::new(File::create(output)?)
                });
            let report = decode(codec, &input.stream, input.threads, pace, |codec, frame| {
                codec.write(frame, &mut output)
            })?;
            output.flush()?;
            report
        }
        Command::Compare { input, pictures } => {
            compare(codec, &input.stream, &pictures, input.threads)?
        }
        Command::Damage { input, seed } => damage(codec, &input.stream, seed, input.threads)?,
    };
    report.print();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_packets_are_due_at_a_fixed_rate() {
        let mut pace = Pace::new(NonZeroU32::new(100).unwrap());
        let first = pace.due(0);
        let due = pace.due(3);
        assert_eq!(due - first, Duration::from_millis(30));
        pace.alarm.send(due).unwrap();
        while Instant::now() < due {
            thread::park();
        }
    }

    #[test]
    fn differences_name_plane_and_position() {
        let size = [4, 2];
        let a = [0; 12];
        assert_eq!(difference(size, &a, &a), None);
        for (at, text) in [
            (6, "plane 0 sample 2,1 is 0, not 9"),
            (9, "plane 1 sample 1,0 is 0, not 9"),
            (10, "plane 2 sample 0,0 is 0, not 9"),
        ] {
            let mut b = a;
            b[at] = 9;
            assert_eq!(difference(size, &a, &b).as_deref(), Some(text));
        }
    }
}
