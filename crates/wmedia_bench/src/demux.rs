//! Opens a file, seeks in it and reads it. `tools/bench.py demux` measures
//! the process.
use crate::Result;
use clap::Args;
use std::{
    fs::File,
    io::{BufWriter, Read, Seek, SeekFrom, Write},
    path::PathBuf,
    time::Instant,
};
use wmedia_core::{AnyPacket, Bytes, TimeBase, Timestamp};
use wmedia_format::demux::{Event, MediaReader, Sample, SeekState, Step, TrackKind};

/// Open a media file and print what it took. Nothing is decoded.
#[derive(Args)]
pub struct Run {
    file: PathBuf,
    /// Seek so often, to places all over the file
    #[arg(long, default_value = "0")]
    seeks: u32,
    /// Read the file from start to end. Seeks before it are then checked
    #[arg(long)]
    read: bool,
    /// Write each packet that is read to this file, as `TRACK,PTS,DTS,KEY` in
    /// seconds. TRACK counts from 0, and DTS can be empty
    #[arg(long, requires = "read")]
    log: Option<PathBuf>,
}

struct Source {
    file: File,
    reader: MediaReader,
    offset: u64,
    window: Bytes,
    reads: u64,
    bytes: u64,
    size: u64,
    /// Read at least so much. With zero the counts are those of the reader.
    least: u64,
}

/// What an application would read at once from a disk.
const CHUNK: u64 = 256 << 10;

impl Source {
    fn next(&mut self) -> Result<Option<Event>> {
        loop {
            match self.reader.poll(self.offset, &self.window)? {
                Step::Event(event) => return Ok(Some(event)),
                Step::End => return Ok(None),
                Step::Read(range) => {
                    let end = range.end.max(self.size.min(range.start + self.least));
                    let mut data = vec![0; usize::try_from(end - range.start)?];
                    self.file.seek(SeekFrom::Start(range.start))?;
                    self.file.read_exact(&mut data)?;
                    self.reads += 1;
                    self.bytes += data.len() as u64;
                    (self.offset, self.window) = (range.start, data.into());
                }
            }
        }
    }

    /// Read until the media information is there.
    fn info(&mut self) -> Result<()> {
        loop {
            match self.next()? {
                Some(Event::Info) => return Ok(()),
                Some(_) => {}
                None => return Err("the file has no media information".into()),
            }
        }
    }

    /// Time of the first packet of the track after a seek.
    fn first(&mut self, track: u32) -> Result<Option<Timestamp>> {
        while let Some(event) = self.next()? {
            if let Event::Packet(sample) = event
                && sample.track == track
            {
                return Ok(times(&sample).0);
            }
        }
        Ok(None)
    }

    /// Print what was read since the last time.
    fn count(&mut self, name: &str, start: Instant, times: u32) {
        let times = f64::from(times);
        let ms = start.elapsed().as_secs_f64() * 1000.0 / times;
        eprintln!("{name}={ms:.6}");
        eprintln!("{name}_reads={}", self.reads as f64 / times);
        eprintln!("{name}_bytes={}", self.bytes as f64 / times);
        (self.reads, self.bytes) = (0, 0);
    }
}

fn times(sample: &Sample) -> (Option<Timestamp>, Option<Timestamp>, bool) {
    let (timing, time_base, key) = match &sample.packet {
        AnyPacket::Video(p) => (p.timing, p.stream.time_base, p.flags.random_access),
        AnyPacket::Audio(p) => (p.timing, p.stream.time_base, true),
    };
    let time = |ticks| Timestamp { ticks, time_base };
    (timing.pts.map(time), timing.dts.map(time), key)
}

fn seconds(time: Timestamp) -> f64 {
    let (num, den) = time.time_base.ratio();
    time.ticks as f64 * f64::from(num) / f64::from(den)
}

/// Run the command.
pub fn run(run: &Run) -> Result<()> {
    let file = File::open(&run.file)?;
    let size = file.metadata()?.len();
    let mut log = run.log.as_ref().map(File::create).transpose()?;
    let mut log = log.as_mut().map(BufWriter::new);

    let start = Instant::now();
    let mut source = Source {
        file,
        reader: MediaReader::new(size),
        offset: 0,
        window: Bytes::new(),
        reads: 0,
        bytes: 0,
        size,
        least: 0,
    };
    source.info()?;
    source.count("open", start, 1);
    let state = |source: &Source| source.reader.info().map(|info| info.seek);
    if run.seeks > 0 && state(&source) == Some(SeekState::NeedsScan) {
        let start = Instant::now();
        source.reader.scan()?;
        source.info()?;
        source.count("scan", start, 1);
    }
    let info = source.reader.info().ok_or("no media information")?;
    let length = info.duration.ok_or("the duration is unknown")?.duration();
    let begin = seconds(info.start.ok_or("the start is unknown")?);
    let ids: Vec<_> = info.tracks.iter().map(|track| track.id).collect();
    let mut tracks = info.tracks.iter();
    let video = tracks.find(|track| track.kind == TrackKind::Video);
    let video = video.ok_or("no video track")?.id;
    eprintln!("size={size}");
    eprintln!("duration={:.6}", length.as_secs_f64());

    let nanoseconds = TimeBase::new(1, 1_000_000_000).ok_or("time base")?;
    let mut found = Vec::new();
    if run.seeks > 0 {
        if state(&source) != Some(SeekState::Ready) {
            return Err("this file cannot seek".into());
        }
        let start = Instant::now();
        for i in 1..=run.seeks {
            // The golden ratio spreads any number of places evenly, and each
            // is far from the one before.
            let part = (f64::from(i) * 0.618_033_988_749_895).fract();
            let target = begin + part * length.as_secs_f64();
            source.reader.seek(Timestamp {
                ticks: (target * 1e9) as i64,
                time_base: nanoseconds,
            })?;
            let first = source.first(video)?.ok_or("no picture after a seek")?;
            found.push((target, seconds(first)));
        }
        source.count("seek", start, run.seeks);
        let first = Timestamp {
            ticks: (begin * 1e9) as i64,
            time_base: nanoseconds,
        };
        source.reader.seek(first)?;
    }
    if run.read {
        (source.reads, source.bytes, source.least) = (0, 0, CHUNK);
        let mut keys = Vec::new();
        let mut frames = 0;
        let start = Instant::now();
        while let Some(event) = source.next()? {
            let Event::Packet(sample) = event else {
                continue;
            };
            let (pts, dts, key) = times(&sample);
            if sample.track == video {
                frames += 1;
                if key {
                    keys.extend(pts.map(seconds));
                }
            }
            if let Some(log) = &mut log {
                let track = ids.iter().position(|&id| id == sample.track);
                let track = track.ok_or("a packet of an unknown track")?;
                let pts = seconds(pts.ok_or("a packet has no time")?);
                write!(log, "{track},{pts:.9},")?;
                if let Some(dts) = dts {
                    write!(log, "{:.9}", seconds(dts))?;
                }
                writeln!(log, ",{}", u8::from(key))?;
            }
        }
        source.count("read", start, 1);
        eprintln!("frames={frames}");
        // A seek gives the last keyframe up to the time, or the first one.
        for (target, first) in found {
            let before = keys.iter().rev().find(|&&key| key <= target + 1e-6);
            let wanted = *before.or(keys.first()).ok_or("no keyframe")?;
            if (first - wanted).abs() > 1e-6 {
                return Err(format!(
                    "a seek to {target:.6} s gave the picture at {first:.6} instead of {wanted:.6}"
                )
                .into());
            }
        }
    }
    if let Some(log) = &mut log {
        log.flush()?;
    }
    Ok(())
}
