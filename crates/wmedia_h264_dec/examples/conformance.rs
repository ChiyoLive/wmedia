//! Decodes the unpacked streams of the ITU-T H.264.1 suite and compares them
//! with the pictures next to them.
//!
//! `cargo run --release -p wmedia_h264_dec --features rayon --example conformance -- FOLDER [NAME] [THREADS] [SEED]`
//!
//! With a seed it damages the streams instead, and only checks that decoding
//! goes on.
use rayon_core::ThreadPoolBuilder;
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{Arc, Mutex},
};
use wmedia_core::{
    Bytes, Codec, CodecParameters, Decoder, Frame, Output, Packet, PacketFlags, PacketTiming,
    Session, StreamDesc, SubmitError, Threads, TimeBase, Video, Yuv420p,
};
use wmedia_h264::{ANNEX_B, AccessUnits, H264};
use wmedia_h264_dec::{Error, H264Decoder, H264DecoderConfig};

// No threads decode on the calling thread.
fn config(threads: usize) -> Result<H264DecoderConfig, rayon_core::ThreadPoolBuildError> {
    let mut config = H264DecoderConfig::default();
    if threads > 0 {
        let pool = ThreadPoolBuilder::new().num_threads(threads).build()?;
        config.threads = Threads::pool(Arc::new(pool));
    }
    Ok(config)
}

enum Verdict {
    Exact(usize),
    Unsupported(String),
    Wrong(String),
}

struct Comparison {
    expected: File,
    buffer: Vec<u8>,
    frames: usize,
    problem: Option<String>,
}

impl Comparison {
    fn frame(&mut self, frame: &Frame<Yuv420p>) {
        if self.problem.is_some() {
            return;
        }
        let view = frame.view();
        let size = [view.size().width.get(), view.size().height.get()].map(|v| v as usize);
        for i in 0..3 {
            let [w, h] = if i == 0 {
                size
            } else {
                size.map(|v| v.div_ceil(2))
            };
            let plane = view.plane(i).expect("three planes");
            self.buffer.resize(w * h, 0);
            if self.expected.read_exact(&mut self.buffer).is_err() {
                self.problem = Some(format!("more than {} frames", self.frames));
                return;
            }
            let block = if i == 0 { 16 } else { 8 };
            for y in 0..h {
                let (a, b) = (
                    &plane.data[y * plane.stride..][..w],
                    &self.buffer[y * w..][..w],
                );
                if let Some(x) = a.iter().zip(b).position(|(a, b)| a != b) {
                    let damaged = if frame.damaged { " (damaged)" } else { "" };
                    self.problem = Some(format!(
                        "frame {}{damaged} plane {i} macroblock {},{} sample {x},{y}: {} not {}",
                        self.frames,
                        x / block,
                        y / block,
                        a[x],
                        b[x]
                    ));
                    return;
                }
            }
        }
        if frame.damaged {
            self.problem = Some(format!("frame {} is right, but marked", self.frames));
        }
        self.frames += 1;
    }
}

fn description() -> Result<Arc<StreamDesc<Video>>, &'static str> {
    Ok(Arc::new(StreamDesc {
        media: Video::new(16, 16).ok_or("size")?,
        codec: CodecParameters {
            codec: H264::ID,
            framing: ANNEX_B,
            init_data: Bytes::new(),
        },
        time_base: TimeBase::new(1, 25).ok_or("time base")?,
    }))
}

fn packet(stream: &Arc<StreamDesc<Video>>, data: Bytes) -> Packet<Video> {
    Packet {
        stream: stream.clone(),
        data,
        timing: PacketTiming::default(),
        flags: PacketFlags::default(),
    }
}

fn check(
    config: &H264DecoderConfig,
    stream: &Path,
    pictures: &Path,
) -> Result<Verdict, Box<dyn std::error::Error>> {
    let mut units = Vec::new();
    let mut splitter = AccessUnits::default();
    splitter.push(&std::fs::read(stream)?, |unit| units.push(unit));
    splitter.finish(|unit| units.push(unit));

    let description = description()?;
    let mut decoder = H264Decoder::new(config.clone());
    let mut comparison = Comparison {
        expected: File::open(pictures)?,
        buffer: Vec::new(),
        frames: 0,
        problem: None,
    };
    let mut units = units.into_iter();
    loop {
        match decoder.receive()? {
            Output::Ready(frame) => {
                comparison.frame(&frame);
                continue;
            }
            Output::End => break,
            _ => {}
        }
        let Some(data) = units.next() else {
            decoder.finish()?;
            continue;
        };
        match decoder.send(packet(&description, data)) {
            Ok(()) => {}
            Err(SubmitError::Failed(_, Error::Unsupported(feature))) => {
                return Ok(Verdict::Unsupported(feature.to_string()));
            }
            Err(e) => return Ok(Verdict::Wrong(format!("{:?}", error(e)))),
        }
    }
    let rest = comparison.expected.read(&mut [0; 1])? > 0;
    Ok(match comparison.problem {
        Some(problem) => Verdict::Wrong(problem),
        None if rest => Verdict::Wrong(format!("only {} frames", comparison.frames)),
        None => Verdict::Exact(comparison.frames),
    })
}

fn error(e: SubmitError<Packet<Video>, Error>) -> Option<Error> {
    match e {
        SubmitError::Failed(_, e) => Some(e),
        _ => None,
    }
}

fn files(folder: &Path, kinds: &[&str]) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut files: Vec<_> = entries.map(|e| e.path()).collect();
    files.retain(|f| {
        let kind = f.extension().and_then(|e| e.to_str()).unwrap_or_default();
        kinds.contains(&kind.to_ascii_lowercase().as_str())
    });
    files.sort();
    files
}

// Flip bits, overwrite and cut access units. Returns the number of pictures.
fn damage(
    config: &H264DecoderConfig,
    stream: &Path,
    mut seed: u32,
) -> Result<usize, Box<dyn std::error::Error>> {
    let mut random = |limit: usize| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as usize % limit.max(1)
    };
    let mut units = Vec::new();
    let mut splitter = AccessUnits::default();
    // Enough to reach all tools without reading for minutes.
    let mut data = Vec::new();
    File::open(stream)?.take(4 << 20).read_to_end(&mut data)?;
    splitter.push(&data, |unit| units.push(unit));
    splitter.finish(|unit| units.push(unit));
    let description = description()?;
    let mut decoder = H264Decoder::new(config.clone());
    let mut frames = 0;
    for data in units {
        let mut data = data.to_vec();
        let at = random(data.len());
        match random(8) {
            0 | 1 => data[at] ^= 1 << random(8),
            2 => data[at..]
                .iter_mut()
                .take(6)
                .for_each(|b| *b = random(256) as u8),
            3 => data.truncate(at),
            _ => {}
        }
        let _ = decoder.send(packet(&description, data.into()));
        while let Output::Ready(_) = decoder.receive()? {
            frames += 1;
        }
    }
    decoder.finish()?;
    while let Output::Ready(_) = decoder.receive()? {
        frames += 1;
    }
    Ok(frames)
}

// Some folders have more than one stream or sequence of pictures. Any pair
// that fits is enough.
fn folder(config: &H264DecoderConfig, folder: &Path, seed: Option<u32>) -> Verdict {
    let streams = files(
        folder,
        &["264", "h264", "avc", "26l", "jsv", "jvt", "bit", "bits"],
    );
    if let Some(seed) = seed {
        let results = streams.iter().map(|stream| damage(config, stream, seed));
        return match results.sum::<Result<usize, _>>() {
            Ok(frames) => Verdict::Exact(frames),
            Err(e) => Verdict::Wrong(e.to_string()),
        };
    }
    let pictures = files(folder, &["yuv", "qcif"]);
    let mut verdict = Verdict::Wrong("no stream or no pictures".into());
    if let ([stream, ..], []) = (&streams[..], &pictures[..]) {
        // Streams without pictures are fine if they use unsupported features.
        if let Ok(result @ Verdict::Unsupported(_)) = check(config, stream, stream) {
            return result;
        }
    }
    for stream in &streams {
        for pictures in &pictures {
            verdict = match check(config, stream, pictures) {
                Ok(Verdict::Wrong(problem)) => Verdict::Wrong(problem),
                Ok(verdict) => return verdict,
                Err(e) => Verdict::Wrong(e.to_string()),
            };
        }
    }
    verdict
}

fn main() -> ExitCode {
    let mut arguments = std::env::args().skip(1);
    let Some(root) = arguments.next() else {
        eprintln!("usage: conformance FOLDER [NAME] [THREADS] [SEED]");
        return ExitCode::FAILURE;
    };
    let name = arguments.next().unwrap_or_default();
    let threads = arguments.next().and_then(|t| t.parse().ok()).unwrap_or(0);
    let seed = arguments.next().and_then(|s| s.parse().ok());
    let mut folders: Vec<_> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.to_string_lossy().contains(&name))
        .collect();
    folders.sort();
    let folders = Mutex::new(folders.into_iter());
    let results = Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get().div_ceil(2));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                let config = config(threads).expect("threads");
                loop {
                    let Some(path) = folders.lock().expect("no panics").next() else {
                        return;
                    };
                    let verdict = folder(&config, &path, seed);
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    let result = (name.into_owned(), verdict);
                    results.lock().expect("no panics").push(result);
                }
            });
        }
    });
    let mut results = results.into_inner().expect("no panics");
    results.sort_by(|a, b| a.0.cmp(&b.0));
    let mut counts = [0; 3];
    for (name, verdict) in &results {
        let (kind, text) = match verdict {
            Verdict::Exact(frames) => (0, format!("exact, {frames} frames")),
            Verdict::Unsupported(feature) => (1, format!("unsupported: {feature}")),
            Verdict::Wrong(problem) => (2, format!("WRONG: {problem}")),
        };
        counts[kind] += 1;
        println!("{name}: {text}");
    }
    let [exact, unsupported, wrong] = counts;
    println!("{exact} exact, {unsupported} unsupported, {wrong} wrong");
    if wrong == 0 && exact > 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
