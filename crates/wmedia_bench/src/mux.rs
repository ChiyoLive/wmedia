//! Records packets into a container. `tools/bench.py mux` measures the process.
use crate::{Result, video::dec::h264::Units};
use clap::{Args, ValueEnum};
use std::{
    fs::{self, File},
    io::{BufWriter, Seek, SeekFrom, Write},
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};
use wmedia_aac::{Aac, AudioSpecificConfig};
use wmedia_core::{
    Audio, Bytes, Codec, CodecParameters, Packet, PacketFlags, PacketTiming, StreamDesc, TimeBase,
    Video,
};
use wmedia_format::{
    AudioTrack, AudioWrite, Container, Finished, Journal, MpegTsMuxer, Patch, Recording, Recovery,
    TrackId,
};
use wmedia_h264::{ANNEX_B, H264, ParameterStore, Pictures, SliceHeader, bits::BitReader, nal};

#[derive(Clone, Copy, ValueEnum)]
enum Kind {
    /// MP4 with a fragment for each packet
    Fmp4,
    /// MP4 with one index at the end
    Mp4,
    Flv,
    /// MPEG-TS as for live streaming
    Ts,
}

#[derive(Clone, Copy, PartialEq, ValueEnum)]
enum Index {
    /// In memory and in the journal
    Keep,
    /// Only in the journal, from which the recording is then completed
    Release,
}

/// Record a video, and sound if there is one, and print what it took. Nothing
/// is encoded or decoded.
#[derive(Args)]
pub struct Run {
    #[arg(value_enum)]
    container: Kind,
    /// Raw H.264 stream in Annex B
    video: PathBuf,
    /// AAC-LC at 48 kHz with ADTS headers. Starts again at its end
    #[arg(long)]
    audio: Option<PathBuf>,
    /// Sound tracks, all with the same sound
    #[arg(long, default_value = "1", requires = "audio")]
    tracks: NonZeroU32,
    /// Pictures per second
    #[arg(long, default_value = "60")]
    fps: NonZeroU32,
    /// Record the video so often in a row
    #[arg(long, default_value = "1")]
    repeat: NonZeroU32,
    /// Write a journal to this file, with a checkpoint for each second of
    /// video. Flat MP4 only
    #[arg(long)]
    journal: Option<PathBuf>,
    /// Where the index is with a journal
    #[arg(long, value_enum, default_value = "keep", requires = "journal")]
    index: Index,
    /// Stop without finishing the file, to see what recording alone needs
    #[arg(long, conflicts_with_all = ["output", "log"])]
    abandon: bool,
    /// Write the recording to this file. Without it nothing is written
    #[arg(long)]
    output: Option<PathBuf>,
    /// Write the time of each recorded packet to this file, as
    /// `video,PTS,DTS,KEY` in pictures and `audio,PTS,TRACK` in samples
    #[arg(long)]
    log: Option<PathBuf>,
}

/// What makes the bytes.
enum Writer {
    File(Box<Recording>, Vec<TrackId>),
    Live(MpegTsMuxer),
}

impl Writer {
    fn video(&mut self, packet: &Packet<Video>) -> Result<Bytes> {
        Ok(match self {
            Self::File(recording, _) => recording.video(packet)?,
            Self::Live(ts) => ts.video(packet)?,
        })
    }

    /// Nothing if the packet ends before the first picture of a recording.
    fn audio(&mut self, track: usize, packet: &Packet<Audio>) -> Result<Option<Bytes>> {
        Ok(match self {
            Self::File(recording, tracks) => match recording.audio(tracks[track], packet)? {
                AudioWrite::Written(data) => Some(data),
                _ => None,
            },
            Self::Live(ts) => Some(ts.audio(packet)?),
        })
    }
}

/// One access unit.
struct Unit {
    data: Bytes,
    key: bool,
    /// Position in display order.
    shown: usize,
}

/// Run the command.
pub fn run(run: &Run) -> Result<()> {
    let units = video(&run.video)?;
    // Pictures that wait for one that is displayed before them.
    let delay = (units.iter().enumerate())
        .map(|(i, u)| i.saturating_sub(u.shown))
        .max()
        .ok_or("no pictures")?;
    let payload: usize = units.iter().map(|u| sample_size(&u.data)).sum();
    let stream = Arc::new(describe(&units[0], run.fps)?);
    let sound = run.audio.as_deref().map(audio).transpose()?;

    let output = run.output.as_ref().map(File::create).transpose()?;
    let mut media = Media {
        output: output.map(BufWriter::new),
        keep: run.index == Index::Release,
        ..Media::default()
    };
    let mut journal = run.journal.as_ref().map(File::create).transpose()?;
    let mut log = run.log.as_ref().map(File::create).transpose()?;
    let mut log = log.as_mut().map(BufWriter::new);
    let kind = match run.container {
        Kind::Fmp4 => Some(Container::FragmentedMp4),
        Kind::Mp4 => Some(Container::Mp4),
        Kind::Flv => Some(Container::Flv),
        Kind::Ts => None,
    };
    if kind.is_none() && (run.journal.is_some() || run.tracks.get() > 1) {
        return Err("MPEG-TS has one sound track and no journal".into());
    }
    let (mut logged, mut payload) = (0, payload * run.repeat.get() as usize);

    let start = Instant::now();
    let mut writer = if let Some(kind) = kind {
        let mut recording = Recording::new(kind);
        if run.journal.is_some() {
            recording = recording.with_journal(Journal {
                session: [1; 16],
                keep_index: run.index == Index::Keep,
            })?;
        }
        let mut tracks = Vec::new();
        if let Some((stream, _)) = &sound {
            for n in 1..=run.tracks.get() {
                let mut track = AudioTrack::new(stream.clone());
                track.name = format!("Track {n}");
                tracks.push(recording.add_audio(track)?);
            }
        }
        Writer::File(Box::new(recording), tracks)
    } else {
        let sound = sound.as_ref().map(|(stream, _)| stream);
        Writer::Live(MpegTsMuxer::new(Some(&stream), sound)?)
    };
    // Units that the muxer keeps to prepare the decoder.
    let exact = kind.is_some_and(|kind| kind.capabilities().exact_range);
    let mut waiting = vec![None; run.tracks.get() as usize];
    let mut heard = 0;
    for n in 0..run.repeat.get() as usize {
        for (i, unit) in units.iter().enumerate() {
            let first = n * units.len();
            let (dts, pts) = ((first + i) as i64, (first + unit.shown + delay) as i64);
            let packet = Packet {
                stream: stream.clone(),
                data: unit.data.clone(),
                timing: PacketTiming {
                    pts: Some(pts),
                    dts: Some(dts),
                    duration: Some(1),
                },
                flags: PacketFlags {
                    random_access: unit.key,
                },
            };
            media.write(writer.video(&packet)?)?;
            if let Some(log) = &mut log {
                writeln!(log, "video,{pts},{dts},{}", u8::from(unit.key))?;
            }
            // Sound up to the time of the next picture.
            while let Some((stream, packets)) = &sound
                && heard as u64 * 1024 * u64::from(run.fps.get()) < (dts as u64 + 1) * 48_000
            {
                let data = &packets[heard % packets.len()];
                let pts = heard as i64 * 1024;
                heard += 1;
                let packet = Packet {
                    stream: stream.clone(),
                    data: data.clone(),
                    timing: PacketTiming {
                        pts: Some(pts),
                        ..PacketTiming::default()
                    },
                    flags: PacketFlags::default(),
                };
                for (n, held) in waiting.iter_mut().enumerate() {
                    let Some(chunk) = writer.audio(n, &packet)? else {
                        // It ends before the first picture.
                        *held = exact.then_some((pts, data.len()));
                        continue;
                    };
                    media.write(chunk)?;
                    for (pts, size) in held.take().into_iter().chain([(pts, data.len())]) {
                        payload += size;
                        if let Some(log) = &mut log {
                            writeln!(log, "audio,{pts},{n}")?;
                        }
                    }
                }
            }
            let last = first + i + 1 == units.len() * run.repeat.get() as usize;
            if let (Some(journal), Writer::File(recording, _)) = (&mut journal, &mut writer)
                && (last || (first + i + 1).is_multiple_of(run.fps.get() as usize))
            {
                let point = recording.checkpoint()?;
                journal.write_all(&point.journal)?;
                logged += point.journal.len();
                media.stored = true;
            }
        }
    }
    let recorded = start.elapsed();
    if run.abandon {
        return Ok(());
    }
    let (index, patch) = if let (Some(path), Index::Release) = (&run.journal, run.index) {
        drop(writer);
        let end = media.recover(&fs::read(path)?)?;
        media.keep = false;
        end
    } else {
        match writer {
            Writer::File(recording, _) => {
                let Finished { data, patch, .. } = recording.finish()?;
                (data, patch)
            }
            // Each call returned whole packets.
            Writer::Live(_) => (Bytes::new(), None),
        }
    };
    media.write(index)?;
    let elapsed = start.elapsed();
    if let Some(output) = &mut media.output {
        if let Some(patch) = patch {
            output.seek(SeekFrom::Start(patch.offset))?;
            output.write_all(&patch.data)?;
        }
        output.flush()?;
    }
    if let Some(log) = &mut log {
        log.flush()?;
    }
    eprintln!("frames={}", units.len() * run.repeat.get() as usize);
    eprintln!("bytes={}", media.written);
    eprintln!("payload={payload}");
    eprintln!("seconds={:.6}", elapsed.as_secs_f64());
    eprintln!("finish={:.6}", (elapsed - recorded).as_secs_f64());
    if journal.is_some() {
        eprintln!("journal={logged}");
    }
    Ok(())
}

/// The recording, of which only the parts stay in memory that a recovery
/// reads again.
#[derive(Default)]
struct Media {
    output: Option<BufWriter<File>>,
    written: u64,
    /// There will be a recovery. Otherwise nothing stays in memory.
    keep: bool,
    /// The first bytes, with the session.
    head: Vec<u8>,
    /// What came with the last checkpoint, or since then.
    last: Vec<u8>,
    /// `last` belongs to a checkpoint.
    stored: bool,
}

impl Media {
    fn write(&mut self, data: Bytes) -> std::io::Result<()> {
        if self.keep {
            if std::mem::take(&mut self.stored) {
                self.last.clear();
            }
            let missing = 100_usize.saturating_sub(self.head.len()).min(data.len());
            self.head.extend_from_slice(&data[..missing]);
            self.last.extend_from_slice(&data);
        }
        self.written += data.len() as u64;
        (self.output.as_mut()).map_or(Ok(()), |f| f.write_all(&data))
    }

    /// The index that completes this file, and a change of its start.
    fn recover(&self, journal: &[u8]) -> Result<(Bytes, Option<Patch>)> {
        let mut recovery = Recovery::new(journal, self.written)?;
        let first = self.written - self.last.len() as u64;
        while let Some(range) = recovery.next_read() {
            let (part, at) = match range.start.checked_sub(first) {
                Some(at) => (&self.last, at),
                None => (&self.head, range.start),
            };
            let end = at + range.end - range.start;
            let bytes = part.get(at as usize..end as usize);
            recovery.check(bytes.ok_or("the last checkpoint is damaged")?)?;
        }
        let recovered = recovery.finish()?;
        if recovered.media != self.written {
            return Err("the recovery lost something".into());
        }
        Ok((recovered.data, Some(recovered.patch)))
    }
}

/// All access units with their position in display order.
fn video(path: &Path) -> Result<Vec<Unit>> {
    let mut sets = ParameterStore::default();
    let mut pictures = Pictures::default();
    let (mut units, mut order) = (Vec::new(), Vec::new());
    let mut raw = Vec::new();
    for (i, data) in Units::open(path)?.enumerate() {
        let data = data?;
        let mut slice = None;
        for unit in nal::annex_b_units(&data) {
            let Some((&header, payload)) = unit.split_first() else {
                continue;
            };
            if sets.insert(unit)? || slice.is_some() || !matches!(header & 31, 1 | 5) {
                continue;
            }
            // Only the header is of interest.
            nal::unescape_into(&payload[..payload.len().min(256)], &mut raw);
            slice = Some(SliceHeader::read(
                header,
                &mut BitReader::new(&raw),
                |id| sets.get(id).ok().map(|(sps, pps)| (&**sps, &**pps)),
            )?);
        }
        let slice = slice.ok_or("an access unit has no picture")?;
        let (sps, _) = sets.get(slice.pps_id)?;
        let started = pictures.start(&slice, sps)?;
        pictures.finish(&slice, started, i, |i| order.push(i));
        units.push(Unit {
            data,
            key: slice.idr.is_some(),
            shown: 0,
        });
    }
    pictures.flush(|i| order.push(i));
    if order.len() != units.len() {
        return Err("a picture is never displayed".into());
    }
    for (shown, i) in order.into_iter().enumerate() {
        units[i].shown = shown;
    }
    Ok(units)
}

fn is_parameter_set(unit: &[u8]) -> bool {
    matches!(unit[0] & 31, 7 | 8)
}

/// Bytes with a length before each NAL unit and without parameter sets, as
/// all containers store them.
fn sample_size(data: &[u8]) -> usize {
    nal::annex_b_units(data)
        .filter(|unit| !unit.is_empty() && !is_parameter_set(unit))
        .map(|unit| unit.len() + 4)
        .sum()
}

fn describe(first: &Unit, fps: NonZeroU32) -> Result<StreamDesc<Video>> {
    let (mut sets, mut units) = (ParameterStore::default(), Vec::new());
    for unit in nal::annex_b_units(&first.data) {
        // Some encoders repeat them.
        if sets.insert(unit)? && !units.contains(&unit) {
            units.push(unit);
        }
    }
    let init: Vec<u8> = units
        .iter()
        .flat_map(|unit| [&[0, 0, 0, 1], *unit].concat())
        .collect();
    let (sps, _) = sets.pairs().next().ok_or("no parameter sets")??;
    Ok(StreamDesc {
        media: sps.size().ok_or("size")?,
        codec: CodecParameters {
            codec: H264::ID,
            framing: ANNEX_B,
            init_data: init.into(),
        },
        time_base: TimeBase::new(1, fps.get()).ok_or("time base")?,
    })
}

/// The raw packets of an ADTS file.
fn audio(path: &Path) -> Result<(Arc<StreamDesc<Audio>>, Vec<Bytes>)> {
    let data = Bytes::from(fs::read(path)?);
    let (mut packets, mut at) = (Vec::new(), 0);
    let mut channels = 0;
    while at < data.len() {
        let Some(&[0xff, 0xf1, a, b, c, d, _]) = data.get(at..at + 7) else {
            return Err("no ADTS header without a checksum".into());
        };
        if a & 0xfc != 0x4c {
            return Err("expected AAC-LC at 48 kHz".into());
        }
        channels = u32::from((a & 1) << 2 | b >> 6);
        let size = usize::from(b & 3) << 11 | usize::from(c) << 3 | usize::from(d) >> 5;
        if size <= 7 || at + size > data.len() {
            return Err("the file ends inside a packet".into());
        }
        packets.push(data.slice(at + 7..at + size));
        at += size;
    }
    let media = Audio {
        sample_rate: 48_000.try_into()?,
        channels: channels.try_into()?,
    };
    let stream = StreamDesc::for_codec::<Aac>(
        &AudioSpecificConfig::lc(media)?,
        TimeBase::from_sample_rate(media.sample_rate),
    );
    Ok((stream, packets))
}
