//! Flat MP4 with sound tracks that come and go, and its recovery after a
//! crash. A small reader checks the tables, and FFmpeg what is heard.
mod multitrack;
mod patch;
mod playback;
mod recovery;

use std::{path::PathBuf, process::Command, sync::Arc};
use wmedia_aac::{Aac, AudioSpecificConfig};
use wmedia_audio::aac::AacEncoder;
use wmedia_core::{
    Audio, Bytes, Encoder, FramePool, Output, Packet, PacketFlags, PacketTiming, PcmBlock, Session,
    StreamDesc, TimeBase, Timestamp, Video,
};
use wmedia_format::{
    AudioTrack, AudioWrite, Container, Content, Finished, MuxError, Recording, TrackError, TrackId,
};
use wmedia_h264_enc::{EncodingMode, H264Config, H264Encoder, Profile, RateControl};

/// Pictures at 60 per second from `first` on. With `reorder`, three B pictures
/// need two pictures of delay.
fn pictures(first: i64, count: usize, reorder: bool) -> Vec<Packet<Video>> {
    let size = Video {
        width: 48.try_into().unwrap(),
        height: 48.try_into().unwrap(),
    };
    let base = TimeBase::new(1, 60).unwrap();
    let mut config = H264Config {
        keyframe_interval: Some(120),
        ..H264Config::basic(RateControl::Cqp(30))
    };
    if reorder {
        config.mode = EncodingMode::Live;
        config.profile = Profile::High;
        config.b_frames = 3;
        config.b_pyramid = true;
    }
    let mut encoder = H264Encoder::new(config, size, base, base).unwrap();
    let mut pool = FramePool::new(size, 16).unwrap();
    let mut packets = Vec::new();
    for i in 0..count {
        let mut frame = pool.try_acquire().unwrap();
        for (j, v) in frame.plane_mut(0).unwrap().0.iter_mut().enumerate() {
            *v = (j % 48 * 3 + i % 100) as u8;
        }
        let mut frame = frame.freeze();
        frame.pts = Some(Timestamp {
            ticks: first + i as i64,
            time_base: base,
        });
        encoder.send(frame).unwrap();
        while let Output::Ready(p) = encoder.receive().unwrap() {
            packets.push(p);
        }
    }
    encoder.finish().unwrap();
    while let Output::Ready(p) = encoder.receive().unwrap() {
        packets.push(p);
    }
    assert_eq!(packets.len(), count);
    packets
}

fn format(rate: u32, channels: u32) -> Audio {
    Audio {
        sample_rate: rate.try_into().unwrap(),
        channels: channels.try_into().unwrap(),
    }
}

/// An encoder session that is fed with `pcm`, whose first sample is at `first`.
struct Sound {
    stream: Arc<StreamDesc<Audio>>,
    first: i64,
    channels: usize,
    pcm: Vec<f32>,
    packets: Vec<Packet<Audio>>,
}

fn encode(media: Audio, first: i64, pcm: Vec<f32>) -> Sound {
    let mut encoder = AacEncoder::new(media, 128_000 * media.channels.get()).unwrap();
    let stream = encoder.stream().clone();
    let mut block = PcmBlock::from_interleaved(media, &pcm).unwrap();
    block.pts = Some(Timestamp {
        ticks: first,
        time_base: stream.time_base,
    });
    encoder.send(block).unwrap();
    encoder.finish().unwrap();
    let mut packets = Vec::new();
    while let Output::Ready(p) = encoder.receive().unwrap() {
        packets.push(p);
    }
    assert_eq!(packets[0].timing.pts, Some(first - 1024));
    Sound {
        stream,
        first,
        channels: media.channels.get() as usize,
        pcm,
        packets,
    }
}

/// A chord on `pitch` whose loudness changes, so that a wrong place shows.
fn chord(media: Audio, first: i64, samples: usize, pitch: f64) -> Sound {
    let rate = f64::from(media.sample_rate.get());
    let mut pcm = Vec::new();
    for i in 0..samples {
        let t = i as f64 / rate * std::f64::consts::TAU;
        let loud = 0.7 + 0.3 * (t * 1.3).cos();
        let v =
            (pitch * t).cos() + 0.5 * (3.137 * pitch * t).cos() + 0.3 * (7.311 * pitch * t).cos();
        for c in 0..media.channels.get() {
            // The sides differ in loudness.
            pcm.push((0.4 * loud * v / f64::from(c + 1)) as f32);
        }
    }
    encode(media, first, pcm)
}

fn start_of(p: &Packet<Audio>) -> i64 {
    p.timing.pts.unwrap()
}

fn seconds<M>(p: &Packet<M>) -> f64 {
    let (n, d) = p.stream.time_base.ratio();
    p.timing.dts.unwrap() as f64 * f64::from(n) / f64::from(d)
}

struct File {
    mux: Recording,
    data: Vec<u8>,
}

impl File {
    fn new() -> Self {
        Self {
            mux: Recording::new(Container::Mp4),
            data: Vec::new(),
        }
    }
    fn add(&mut self, s: &Sound, name: &str, default: bool, valid: Option<i64>) -> TrackId {
        let mut track = AudioTrack::new(s.stream.clone());
        track.name = name.into();
        track.default = default;
        track.first_valid_sample = valid;
        self.mux.add_audio(track).unwrap()
    }
    fn video(&mut self, p: &Packet<Video>) {
        self.data.extend_from_slice(&self.mux.video(p).unwrap());
    }
    fn audio(&mut self, id: TrackId, p: &Packet<Audio>) {
        let written = self.mux.audio(id, p).unwrap();
        assert_ne!(written, AudioWrite::NotStarted);
        self.data.extend_from_slice(&written.into_bytes());
    }
    fn finish(mut self) -> (Vec<u8>, Finished) {
        let end = self.mux.finish().unwrap();
        self.data.extend_from_slice(&end.data);
        (self.data, end)
    }
}

// A reader for the tables, independent of the writer.

fn word(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(b[at..at + 4].try_into().unwrap())
}
fn long(b: &[u8], at: usize) -> u64 {
    u64::from_be_bytes(b[at..at + 8].try_into().unwrap())
}

fn boxes(mut data: &[u8]) -> Vec<(&[u8], &[u8])> {
    let mut out = vec![];
    while !data.is_empty() {
        let n = word(data, 0) as usize;
        assert!(n >= 8 && n <= data.len(), "a box is cut");
        out.push((&data[4..8], &data[8..n]));
        data = &data[n..];
    }
    out
}

fn find<'a>(data: &'a [u8], path: &[&[u8; 4]]) -> Option<&'a [u8]> {
    path.iter().try_fold(data, |data, name| {
        (boxes(data).into_iter())
            .find(|(n, _)| n == name)
            .map(|(_, b)| b)
    })
}

#[derive(Debug, PartialEq)]
struct Read {
    id: u32,
    enabled: bool,
    name: String,
    group: u16,
    scale: u32,
    /// In the movie, in microseconds.
    duration: u64,
    /// In the track's own time base, including any preroll.
    media_duration: u64,
    /// Duration and start in the media, u64::MAX for silence.
    edits: Vec<(u64, u64)>,
    /// Duration, offset and size.
    samples: Vec<(u32, u64, u32)>,
}

/// Next track ID, duration and tracks of the index at the end of a file.
fn index(moov: &[u8]) -> (u32, u64, Vec<Read>) {
    let all = boxes(moov);
    assert_eq!((all.len(), all[0].0), (1, &b"moov"[..]));
    let moov = all[0].1;
    let mvhd = find(moov, &[b"mvhd"]).unwrap();
    assert_eq!(word(mvhd, 20), 1_000_000);
    let traks = boxes(moov).into_iter().filter(|(n, _)| n == b"trak");
    let tracks = traks.map(|(_, t)| {
        let tkhd = find(t, &[b"tkhd"]).unwrap();
        let table = |name| find(t, &[b"mdia", b"minf", b"stbl", name]).unwrap();
        let (stts, stsz, co64) = (table(b"stts"), table(b"stsz"), table(b"co64"));
        let mut lengths = Vec::new();
        for i in 0..word(stts, 4) as usize {
            let n = word(stts, 8 + 8 * i) as usize;
            lengths.resize(lengths.len() + n, word(stts, 12 + 8 * i));
        }
        assert_eq!(word(stsz, 8) as usize, lengths.len());
        assert_eq!(word(co64, 4) as usize, lengths.len());
        let edits = find(t, &[b"edts", b"elst"]).map_or(vec![], |e| {
            (0..word(e, 4) as usize)
                .map(|i| (long(e, 8 + 20 * i), long(e, 16 + 20 * i)))
                .collect()
        });
        let mdhd = find(t, &[b"mdia", b"mdhd"]).unwrap();
        let handler = &find(t, &[b"mdia", b"hdlr"]).unwrap()[24..];
        let name = String::from_utf8(handler[..handler.len() - 1].to_vec()).unwrap();
        let shown = find(t, &[b"udta", b"name"]).unwrap_or_default();
        assert_eq!(shown, name.as_bytes());
        Read {
            id: word(tkhd, 20),
            enabled: tkhd[3] & 1 != 0,
            name,
            group: u16::from_be_bytes([tkhd[46], tkhd[47]]),
            scale: word(mdhd, 20),
            duration: long(tkhd, 28),
            media_duration: long(mdhd, 24),
            edits,
            samples: (0..lengths.len())
                .map(|i| (lengths[i], long(co64, 8 + 8 * i), word(stsz, 12 + 4 * i)))
                .collect(),
        }
    });
    (word(mvhd, mvhd.len() - 4), long(mvhd, 24), tracks.collect())
}

/// Each sample of a track is one of the packets, in order.
fn assert_samples<'a>(file: &[u8], track: &Read, packets: impl IntoIterator<Item = &'a Bytes>) {
    let mut n = 0;
    for ((_, at, size), data) in track.samples.iter().zip(packets) {
        assert_eq!(&file[*at as usize..][..*size as usize], &data[..]);
        n += 1;
    }
    assert_eq!(n, track.samples.len());
}

struct Temp(PathBuf);
impl Temp {
    fn new(name: &str, data: &[u8]) -> Self {
        let path = std::env::temp_dir().join(format!("wmedia_{}_{name}.mp4", std::process::id()));
        std::fs::write(&path, data).unwrap();
        Self(path)
    }
    fn run(&self, name: &str, args: &[&str], after: &[&str]) -> Vec<u8> {
        let out = Command::new(name)
            .args(["-v", "error"])
            .args(args)
            .arg(&self.0)
            .args(after)
            .output()
            .unwrap();
        let errors = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success() && out.stderr.is_empty(), "{errors}");
        out.stdout
    }
    fn probe(&self, args: &[&str]) -> String {
        String::from_utf8(self.run("ffprobe", &[args, &["-of", "csv=p=0"]].concat(), &[])).unwrap()
    }
    /// The first channel of a sound track from the start of the file.
    fn decode(&self, track: usize) -> Vec<f32> {
        let map = format!("0:a:{track}");
        let after = [
            "-map",
            &map,
            "-af",
            "aresample=async=1:first_pts=0,pan=mono|c0=c0",
            "-f",
            "f32le",
            "-",
        ];
        // FFmpeg would move the earliest track to zero.
        let raw = self.run("ffmpeg", &["-copyts", "-i"], &after);
        (raw.as_chunks::<4>().0.iter())
            .map(|&b| f32::from_le_bytes(b))
            .collect()
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Check silence before the start and the position and content of the sound.
/// The tests for exact ends check FFmpeg's last unit separately.
fn assert_heard(heard: &[f32], at: usize, source: &Sound, valid: std::ops::Range<i64>) {
    let wanted: Vec<f32> = (valid.start - source.first..valid.end - source.first)
        .map(|i| source.pcm[i as usize * source.channels])
        .collect();
    let extra = heard.len() as i64 - (at + wanted.len()) as i64;
    let most = if at == 0 { 0 } else { 1023 };
    assert!(extra.abs() <= most, "{extra} after the end");
    assert!(
        heard[..at].iter().all(|&v| v == 0.),
        "sound before the start"
    );
    // Compare a stretch at the start, in the middle and at the end.
    let part = wanted.len().min(4000);
    for from in [0, (wanted.len() - part) / 2, wanted.len() - part] {
        let energy: f32 = wanted[from..from + part].iter().map(|v| v * v).sum();
        if energy == 0. {
            continue;
        }
        let error = |lag: i64| -> f32 {
            (0..part)
                .map(|i| {
                    let there = (at + from + i) as i64 + lag;
                    let v = heard.get(there as usize).copied().unwrap_or(0.);
                    (v - wanted[from + i]).powi(2)
                })
                .sum()
        };
        let best = (-1500..=1500).min_by(|&a, &b| error(a).total_cmp(&error(b)));
        assert_eq!(best, Some(0), "samples off at {from}");
        assert!(error(0) < energy / 100., "{} of {energy}", error(0));
    }
}

fn names(file: &Temp) -> Vec<(String, String)> {
    let text = file.probe(&[
        "-select_streams",
        "a",
        "-show_entries",
        "stream=index:stream_disposition=default:stream_tags=handler_name",
    ]);
    text.lines()
        .map(|l| {
            let mut f = l.trim().split(',').skip(1);
            (f.next().unwrap().into(), f.next().unwrap().into())
        })
        .collect()
}
