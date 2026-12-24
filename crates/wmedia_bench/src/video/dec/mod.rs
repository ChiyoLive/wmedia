//! Decoder driver for every format, and one module per format.
//!
//! * `run STREAM [--threads N] [--output FILE|-]` decodes a stream and prints
//!   `key=value` lines to stderr. The raw pictures go to `FILE` or stdout.
//! * `compare STREAM PICTURES [--threads N]` finds the first wrong sample.
//! * `damage STREAM SEED [--threads N]` damages the stream and only checks
//!   that decoding goes on.
//!
//! `tools/video/dec/decode.py` runs these commands and measures the process.
pub mod h264;

use crate::Result;
use std::{
    error::Error,
    ffi::OsString,
    fs::File,
    io::{self, BufWriter, Read, Write},
    path::Path,
    sync::Arc,
    task::{Wake, Waker},
    thread::Thread,
    time::{Duration, Instant},
};
use wmedia_core::{
    Bytes, CodecParameters, Decoder, Frame, Output, Packet, PacketFlags, PacketTiming, Session,
    StreamDesc, SubmitError, Threads, TimeBase, Timestamp, Video, Yuv420p,
};

/// Name of a part of a standard that a decoder lacks.
type Feature = String;

/// What a format or a backend adds to the driver.
trait Codec {
    type Error: Error + 'static;
    type Decoder: Decoder<Media = Video, Frame: Picture> + Session<Error = Self::Error>;
    type Packets: Iterator<Item = io::Result<Bytes>>;

    fn parameters() -> CodecParameters;
    /// Zero threads decode on the calling thread.
    fn open(threads: usize) -> Result<Self::Decoder>;
    fn packets(path: &Path) -> io::Result<Self::Packets>;
    fn unsupported(error: &Self::Error) -> Option<Feature>;
}

/// Decoded output, in memory or on a device.
trait Picture {
    fn pts(&self) -> Option<Timestamp>;
    fn damaged(&self) -> bool;
    fn size(&self) -> [usize; 2];
    /// The visible samples without padding, plane by plane.
    fn write(&self, output: &mut impl Write) -> io::Result<()>;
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

    fn write(&self, output: &mut impl Write) -> io::Result<()> {
        let view = self.view();
        for (i, [w, h]) in planes(self.size()).into_iter().enumerate() {
            let Some(plane) = view.plane(i) else { continue };
            for row in plane.data.chunks(plane.stride).take(h) {
                output.write_all(&row[..w])?;
            }
        }
        Ok(())
    }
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

#[derive(Default)]
struct Report {
    frames: usize,
    damaged: usize,
    size: [usize; 2],
    /// Most packets that the decoder took after that of a picture, before it
    /// returned the picture.
    delay: usize,
    /// From submitting a packet to receiving its picture, sorted.
    latency: Vec<Duration>,
    elapsed: Duration,
    unsupported: Option<Feature>,
}

impl Report {
    fn percentile(&self, percent: usize) -> f64 {
        let last = self.latency.len().saturating_sub(1);
        let at = (self.latency.len() * percent).div_ceil(100).max(1) - 1;
        let value = self.latency.get(at.min(last));
        value.map_or(0., |v| v.as_secs_f64() * 1e3)
    }

    fn print(&self) {
        let [w, h] = self.size;
        eprintln!("frames={}", self.frames);
        eprintln!("size={w}x{h}");
        eprintln!("damaged={}", self.damaged);
        eprintln!("seconds={:.6}", self.elapsed.as_secs_f64());
        eprintln!("delay_packets={}", self.delay);
        eprintln!("latency_p95_ms={:.3}", self.percentile(95));
        eprintln!("latency_p99_ms={:.3}", self.percentile(99));
        if let Some(feature) = &self.unsupported {
            eprintln!("unsupported={feature}");
        }
    }
}

struct Player<C: Codec> {
    decoder: C::Decoder,
    stream: Arc<StreamDesc<Video>>,
    submitted: Vec<Instant>,
    report: Report,
}

impl<C: Codec> Player<C> {
    fn new(threads: usize) -> Result<Self> {
        let mut decoder = C::open(threads)?;
        decoder.set_waker(&Waker::from(Arc::new(Unpark(std::thread::current()))));
        Ok(Self {
            decoder,
            stream: Arc::new(StreamDesc {
                // The parameter sets in the stream have the real size.
                media: Video::new(16, 16).ok_or("size")?,
                codec: C::parameters(),
                // One tick per packet, to find the packet of a picture.
                time_base: TimeBase::new(1, 60).ok_or("time base")?,
            }),
            submitted: Vec::new(),
            report: Report::default(),
        })
    }

    fn send(&mut self, data: Bytes) -> std::result::Result<(), Rejected<C>> {
        let ticks = self.submitted.len() as i64;
        let packet = Packet {
            stream: self.stream.clone(),
            data,
            timing: PacketTiming {
                pts: Some(ticks),
                ..PacketTiming::default()
            },
            flags: PacketFlags::default(),
        };
        self.submitted.push(Instant::now());
        self.decoder.send(packet)
    }

    /// Hand out pictures until the decoder needs input. True at the end.
    fn drain(
        &mut self,
        mut picture: impl FnMut(&<C::Decoder as Decoder>::Frame) -> Result<()>,
    ) -> Result<bool> {
        loop {
            let frame = match self.decoder.receive()? {
                Output::Ready(frame) => frame,
                Output::Pending => {
                    std::thread::park();
                    continue;
                }
                Output::NeedInput => return Ok(false),
                Output::End => return Ok(true),
            };
            let report = &mut self.report;
            if let Some(pts) = frame.pts() {
                let packet = pts.ticks as usize;
                let sent = self.submitted.get(packet).ok_or("unknown PTS")?;
                report.latency.push(sent.elapsed());
                report.delay = report.delay.max(self.submitted.len() - 1 - packet);
            }
            report.frames += 1;
            report.damaged += usize::from(frame.damaged());
            report.size = frame.size();
            picture(&frame)?;
        }
    }

    fn end(mut self, start: Instant) -> Report {
        self.report.elapsed = start.elapsed();
        self.report.latency.sort_unstable();
        self.report
    }
}

type Rejected<C> = SubmitError<Packet<Video>, <C as Codec>::Error>;

fn decode<C: Codec>(
    path: &Path,
    threads: usize,
    mut picture: impl FnMut(&<C::Decoder as Decoder>::Frame) -> Result<()>,
) -> Result<Report> {
    let start = Instant::now();
    let mut player = Player::<C>::new(threads)?;
    for data in C::packets(path)? {
        player.drain(&mut picture)?;
        match player.send(data?) {
            Ok(()) => {}
            Err(SubmitError::Failed(_, e)) => {
                let feature = C::unsupported(&e);
                if feature.is_none() {
                    return Err(e.into());
                }
                player.report.unsupported = feature;
                return Ok(player.end(start));
            }
            Err(_) => return Err("the decoder asked for a packet and rejected it".into()),
        }
    }
    player.decoder.finish()?;
    if !player.drain(&mut picture)? {
        return Err("the decoder did not drain".into());
    }
    // Only a damaged packet can look like two pictures.
    if player.report.latency.len() != player.report.frames {
        return Err("a picture has no PTS".into());
    }
    Ok(player.end(start))
}

/// The first difference in words, if there is one.
fn difference(size: [usize; 2], ours: &[u8], expected: &[u8]) -> Option<String> {
    let mut at = ours.iter().zip(expected).position(|(a, b)| a != b)?;
    let (a, b) = (ours[at], expected[at]);
    for (i, [w, h]) in planes(size).into_iter().enumerate() {
        if at < w * h {
            let (x, y) = (at % w, at / w);
            return Some(format!("plane {i} sample {x},{y} is {a}, not {b}"));
        }
        at -= w * h;
    }
    None
}

fn compare<C: Codec>(stream: &Path, pictures: &Path, threads: usize) -> Result<Report> {
    let mut expected = File::open(pictures)?;
    let (mut a, mut b) = (Vec::new(), Vec::new());
    let mut count = 0;
    let report = decode::<C>(stream, threads, |frame| {
        a.clear();
        frame.write(&mut a)?;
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
fn damage<C: Codec>(stream: &Path, mut seed: u32, threads: usize) -> Result<Report> {
    let mut random = |limit: usize| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as usize % limit.max(1)
    };
    let start = Instant::now();
    let mut player = Player::<C>::new(threads)?;
    let mut bytes = 0;
    for data in C::packets(stream)? {
        let mut data = data?.to_vec();
        bytes += data.len();
        // Enough to reach all tools without running for minutes.
        if bytes > 4 << 20 {
            break;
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
        // Any error is fine here.
        let _ = player.send(data.into());
        player.drain(|_| Ok(()))?;
    }
    player.decoder.finish()?;
    player.drain(|_| Ok(()))?;
    Ok(player.end(start))
}

fn run<C: Codec>(args: impl IntoIterator<Item = OsString>) -> Result<()> {
    let usage = "expected run STREAM [--threads N] [--output FILE|-], \
                 compare STREAM PICTURES [--threads N] or damage STREAM SEED [--threads N]";
    let (mut words, mut count, mut output) = (Vec::new(), 0, None);
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg == "--threads" {
            let value = args.next().ok_or(usage)?;
            count = value.to_str().ok_or(usage)?.parse()?;
        } else if arg == "--output" {
            output = Some(args.next().ok_or(usage)?);
        } else {
            words.push(arg);
        }
    }
    let words: Vec<_> = words.iter().map(Path::new).collect();
    let command = words.first().and_then(|w| w.to_str());
    let report = match (command, &words[..], output) {
        (Some("run"), &[_, stream], None) => decode::<C>(stream, count, |_| Ok(()))?,
        (Some("run"), &[_, stream], Some(output)) => {
            let mut output: BufWriter<Box<dyn Write>> = BufWriter::new(if output == "-" {
                Box::new(io::stdout())
            } else {
                Box::new(File::create(output)?)
            });
            let report = decode::<C>(stream, count, |frame| Ok(frame.write(&mut output)?))?;
            output.flush()?;
            report
        }
        (Some("compare"), &[_, stream, pictures], None) => compare::<C>(stream, pictures, count)?,
        (Some("damage"), &[_, stream, seed], None) => {
            let seed = seed.to_str().ok_or(usage)?.parse()?;
            damage::<C>(stream, seed, count)?
        }
        _ => return Err(usage.into()),
    };
    report.print();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn percentiles_use_the_nearest_rank() {
        let report = Report {
            latency: (1..=200).map(Duration::from_millis).collect(),
            ..Report::default()
        };
        assert_eq!(report.percentile(95), 190.);
        assert_eq!(report.percentile(99), 198.);
        assert_eq!(Report::default().percentile(99), 0.);
    }
}
