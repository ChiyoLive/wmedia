//! Single-track file playback host for checks, packet range traces and timings.
use clap::{Parser, ValueEnum};
use std::{
    fs::File,
    hint::black_box,
    io::{BufWriter, Read, Seek, SeekFrom, Write},
    path::PathBuf,
    time::Instant,
};
use wmedia_audio_file::FileDecoder;
use wmedia_core::{
    AnyStream, Audio, Bytes, Output, PcmBlock, Rounding, Session, SubmitError, TimeBase, Timestamp,
};
use wmedia_format::demux::{Description, Error, Event, MediaReader, SeekState, Step, TrackKind};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Phase {
    Probe,
    First,
    Play,
    Scan,
    Seek,
    SeekFirst,
}

#[derive(Parser)]
struct Args {
    file: PathBuf,
    #[arg(long, value_enum, default_value = "play")]
    phase: Phase,
    #[arg(long)]
    track: Option<u32>,
    /// Absolute sample position, on the clock given by --rate.
    #[arg(long, requires = "rate", allow_hyphen_values = true)]
    target: Option<i64>,
    #[arg(long)]
    rate: Option<u32>,
    #[arg(long)]
    pcm: Option<PathBuf>,
    /// CSV with every range request, including the phase at the time.
    #[arg(long)]
    trace: Option<PathBuf>,
    /// Read ahead at least this many bytes per request if available.
    #[arg(long, default_value_t = 0)]
    window: u64,
    /// Rewind and play again in the same reader.
    #[arg(long, default_value_t = 1)]
    passes: u32,
    /// Include the peak live heap since the start of this operation.
    #[arg(long)]
    heap: bool,
}

#[derive(Default, Clone, Copy)]
struct Io {
    reads: u64,
    bytes: u64,
    largest: u64,
}
impl Io {
    fn emit(self, stage: &str) {
        println!(
            "{stage}_reads={}\n{stage}_bytes={}\n{stage}_largest={}",
            self.reads, self.bytes, self.largest
        );
    }
}
struct Host {
    reader: MediaReader,
    file: File,
    size: u64,
    at: u64,
    data: Bytes,
    window: u64,
    io: Io,
    phase: &'static str,
    trace: Option<BufWriter<File>>,
}
impl Host {
    fn next(&mut self) -> Result<Option<Event>> {
        let mut previous = None;
        loop {
            match self.reader.poll(self.at, &self.data)? {
                Step::Read(range) => {
                    let end = range
                        .end
                        .max(range.start.saturating_add(self.window))
                        .min(self.size);
                    let n = end.checked_sub(range.start).ok_or("invalid range")?;
                    if n == 0
                        || n > 64 << 20
                        || range.end > self.size
                        || previous == Some((range.start, end))
                    {
                        return Err("out-of-bounds, excessive or repeated request".into());
                    }
                    previous = Some((range.start, end));
                    if let Some(log) = &mut self.trace {
                        writeln!(log, "{},{},{},{}", self.phase, range.start, range.end, end)?;
                    }
                    self.file.seek(SeekFrom::Start(range.start))?;
                    let mut buf = vec![0; n as usize];
                    self.file.read_exact(&mut buf)?;
                    self.at = range.start;
                    self.data = buf.into();
                    self.io.reads += 1;
                    self.io.bytes += n;
                    self.io.largest = self.io.largest.max(n);
                }
                Step::End => return Ok(None),
                Step::Event(event) => return Ok(Some(event)),
            }
        }
    }
    fn info(&mut self) -> Result<()> {
        if !matches!(self.next()?, Some(Event::Info)) {
            return Err("missing Event::Info".into());
        }
        Ok(())
    }
    fn play(
        &mut self,
        id: u32,
        target: Option<Timestamp>,
        first: bool,
        audio: &mut Sink,
    ) -> Result<()> {
        let mut d = None;
        while let Some(event) = self.next()? {
            match event {
                Event::Track(t) if t.id == id => {
                    if let Some(mut old) = d.take() {
                        audio.drain(&mut old, true)?;
                    }
                    d = Some(FileDecoder::new(&t, target)?);
                }
                Event::Packet(mut p) if p.track == id => {
                    let d = d.as_mut().ok_or("missing track description")?;
                    loop {
                        match d.send(p) {
                            Ok(()) => break,
                            Err(SubmitError::Full(retry)) => {
                                audio.drain(d, false)?;
                                p = retry;
                            }
                            Err(SubmitError::Failed(_, e)) => return Err(e.into()),
                            Err(_) => return Err("wrong or finished decoder".into()),
                        }
                    }
                    audio.drain(d, false)?;
                    if audio.frames != 0 && self.phase == "first" {
                        self.io.emit("first");
                        self.phase = "play";
                    }
                    if first && audio.frames > 0 {
                        return Ok(());
                    }
                }
                Event::Discontinuity { track } if track.is_none_or(|v| v == id) => {
                    return Err("discontinuous stream".into());
                }
                Event::Unsupported { track, reason } if track == id => {
                    return Err(Error::Unsupported(reason).into());
                }
                _ => {}
            }
        }
        if let Some(mut decoder) = d {
            audio.drain(&mut decoder, true)?;
        }
        Ok(())
    }
}

#[derive(Default)]
struct Sink {
    frames: u64,
    blocks: u64,
    changes: u32,
    first: Option<i64>,
    media: Option<Audio>,
    next: Option<Timestamp>,
    pcm: Option<BufWriter<File>>,
    seconds: f64,
    gaps: u32,
}

impl Sink {
    fn drain(&mut self, d: &mut FileDecoder, eof: bool) -> Result<()> {
        if eof {
            d.finish()?;
        }
        loop {
            match d.receive()? {
                Output::Ready(block) => self.write(&block)?,
                Output::NeedInput if !eof => return Ok(()),
                Output::End if eof => return Ok(()),
                _ => return Err("unexpected progress".into()),
            }
        }
    }
    fn write(&mut self, block: &PcmBlock) -> Result<()> {
        let m = block.media();
        let pts = block.pts.ok_or("no PCM position")?;
        if pts.time_base != TimeBase::from_sample_rate(m.sample_rate) || block.frames() == 0 {
            return Err("invalid PCM clock or empty block".into());
        }
        self.first.get_or_insert(pts.ticks);
        if self.media != Some(m) {
            println!(
                "format_{}={},{},{},{}",
                self.changes, self.frames, pts.ticks, m.sample_rate, m.channels
            );
            self.media = Some(m);
            self.changes += 1;
        }
        if let Some(prev) = self.next
            && prev.rescale(pts.time_base, Rounding::Nearest) != Some(pts)
        {
            self.gaps += 1;
        }
        if let Some(out) = &mut self.pcm {
            let data: Vec<_> = (0..m.channels.get() as usize)
                .map(|i| block.channel(i).unwrap())
                .collect();
            for i in 0..block.frames() {
                for channel in &data {
                    let x = channel[i];
                    if !x.is_finite() {
                        return Err("non-finite PCM".into());
                    }
                    out.write_all(&x.to_le_bytes())?;
                }
            }
        }
        black_box(block);
        self.next = Some(Timestamp {
            ticks: pts
                .ticks
                .checked_add(block.frames() as i64)
                .ok_or("timestamp overflow")?,
            ..pts
        });
        self.frames += block.frames() as u64;
        self.blocks += 1;
        self.seconds += block.frames() as f64 / f64::from(m.sample_rate.get());
        Ok(())
    }
}

fn run(args: Args) -> Result<()> {
    let now = Instant::now();
    let file = File::open(&args.file)?;
    let size = file.metadata()?.len();
    let mut host = Host {
        reader: MediaReader::new(size),
        file,
        size,
        at: 0,
        data: Bytes::new(),
        window: args.window,
        io: Io::default(),
        phase: "probe",
        trace: args
            .trace
            .map(File::create_new)
            .transpose()?
            .map(BufWriter::new),
    };
    if let Some(log) = &mut host.trace {
        writeln!(log, "phase,start,requested_end,supplied_end")?;
    }
    host.info()?;
    host.io.emit("probe");
    let info = host.reader.info().unwrap();
    println!(
        "probe_us={}\ncontainer={:?}\nseek_state={:?}\nstart_ns={}\ntracks={}",
        now.elapsed().as_micros(),
        info.format,
        info.seek,
        info.start
            .map_or_else(|| "unknown".into(), |s| s.ticks.to_string()),
        info.tracks.len()
    );
    println!("duration={:?}", info.duration);
    let mut n = 0;
    let mut chosen = None;
    for t in &info.tracks {
        let codec = match t.track().map(|t| &t.stream) {
            Some(AnyStream::Audio(s)) => s.codec.codec.0,
            Some(AnyStream::Video(s)) => s.codec.codec.0,
            None if matches!(t.description, Description::Pending) => "pending",
            None => "unsupported",
        };
        let tag = t.codec_tag.map(|tag| tag.to_string()).unwrap_or_default();
        println!("track_{}={:?},{codec},{tag}", t.id, t.kind);
        if let Description::Unsupported(reason) = t.description {
            println!("unsupported_{}={reason}", t.id);
        }
        if let Some(wmedia_core::AnyStream::Audio(s)) = t.track().map(|t| &t.stream) {
            println!(
                "declared_{}={},{},{:?}",
                t.id, s.media.sample_rate, s.media.channels, s.time_base
            );
        }
        if t.kind == TrackKind::Audio {
            println!("audio_{n}={},{codec}", t.id);
            n += 1;
            if chosen.is_none() && args.track.is_none_or(|id| t.id == id) {
                chosen = Some(t.id);
            }
        }
    }
    println!("audio_tracks={n}");
    if args.phase == Phase::Probe {
        return Ok(());
    }
    let id = chosen.ok_or("no matching audio track")?;
    println!("selected={id}");
    let origin = info.start;
    let seeking = matches!(args.phase, Phase::Seek | Phase::SeekFirst);
    if seeking || args.phase == Phase::Scan {
        let scan = Instant::now();
        host.phase = "scan";
        host.io = Io::default();
        if info.seek == SeekState::NeedsScan {
            host.reader.scan()?;
            host.info()?;
        }
        if host.reader.info().unwrap().seek != SeekState::Ready {
            return Err("seek unsupported".into());
        }
        println!("scan_us={}", scan.elapsed().as_micros());
        host.io.emit("scan");
        if args.phase == Phase::Scan {
            return Ok(());
        }
    }
    let target = if seeking {
        Some(Timestamp {
            ticks: args.target.ok_or("missing --target")?,
            time_base: TimeBase::new(1, args.rate.ok_or("missing --rate")?)
                .ok_or("invalid rate")?,
        })
    } else {
        None
    };
    if args.passes == 0 || (args.phase != Phase::Play && args.passes != 1) {
        return Err("use --passes with play".into());
    }
    let mut out = Sink {
        pcm: args
            .pcm
            .map(File::create_new)
            .transpose()?
            .map(BufWriter::new),
        ..Sink::default()
    };
    let mut count = None;
    for pass in 0..args.passes {
        host.io = Io::default();
        host.phase = if seeking { "seek" } else { "first" };
        let before = Instant::now();
        if let Some(q) = target {
            host.reader.seek(q)?;
        } else if pass > 0 {
            host.reader.seek(origin.ok_or("unknown start")?)?;
        }
        let start = out.frames;
        out.next = None;
        if let Err(e) = host.play(
            id,
            target,
            matches!(args.phase, Phase::First | Phase::SeekFirst),
            &mut out,
        ) {
            println!("prefix_frames={}", out.frames);
            return Err(e);
        }
        let n = out.frames - start;
        if count.replace(n).is_some_and(|old| n != old) {
            return Err("loop changed length".into());
        }
        println!("pass_{pass}={n}\npass_us={}", before.elapsed().as_micros());
        host.io.emit(if seeking { "seek" } else { "play" });
    }
    if let Some(out) = &mut out.pcm {
        out.flush()?;
    }
    if let Some(log) = &mut host.trace {
        log.flush()?;
    }
    if let Some(t) = out.first {
        println!("first_pts={t}");
    }
    println!(
        "frames={}\nblocks={}\nformats={}\ngaps={}\nseconds={:.9}",
        out.frames, out.blocks, out.changes, out.gaps, out.seconds
    );
    Ok(())
}

fn main() {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|a| a == "build-info")
    {
        println!(
            "{} file he_aac_dec={}",
            env!("WMEDIA_BUILD"),
            cfg!(feature = "he_aac_dec")
        );
        return;
    }
    let args = Args::parse();
    let outcome = if args.heap {
        let mut result = Ok(());
        let stats = allocation_counter::measure(|| result = run(args));
        println!(
            "heap_peak={}\nallocations={}",
            stats.bytes_max, stats.count_total
        );
        result
    } else {
        run(args)
    };
    if let Err(error) = outcome {
        eprintln!("file error: {error:?}");
        std::process::exit(1)
    }
}
