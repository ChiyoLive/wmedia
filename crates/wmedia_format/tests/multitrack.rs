//! Flat MP4 with sound tracks that come and go. A small reader checks the
//! tables, and FFmpeg what is heard.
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

/// What is heard are the samples `valid` of the source from `at` on, nothing
/// before and nothing after. With silence before the track, FFmpeg 9.1 does
/// not find the end within the last unit.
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

#[test]
#[ignore = "requires ffprobe and ffmpeg"]
fn a1_tracks_join_and_end_while_the_picture_goes_on() {
    // The clock of the sources started long before the recording.
    let epoch = 100 * 48_000;
    let at = |s: i64| epoch + s * 48_000;
    let video = pictures(100 * 60, 3600, true);
    let stereo = format(48_000, 2);
    let sounds = [
        chord(stereo, at(0), 60 * 48_000, 220.),
        chord(stereo, at(0), 60 * 48_000, 330.),
        chord(stereo, at(10), 50 * 48_000, 440.),
        chord(stereo, at(30), 15 * 48_000, 550.),
    ];
    let labels = ["Master", "主播", "音乐", "嘉宾"];
    let mut file = File::new();
    let mut ids = [None; 4];
    let mut next = [0; 4];
    let mut largest = 0;
    for picture in &video {
        file.video(picture);
        let now = seconds(picture);
        for (i, s) in sounds.iter().enumerate() {
            while next[i] < s.packets.len() && seconds(&s.packets[next[i]]) <= now {
                let id =
                    *ids[i].get_or_insert_with(|| file.add(s, labels[i], i == 0, Some(s.first)));
                let before = file.data.len();
                file.audio(id, &s.packets[next[i]]);
                largest = largest.max(file.data.len() - before);
                next[i] += 1;
            }
        }
        if next[3] == sounds[3].packets.len() && ids[3].is_some() && next[3] != 0 {
            next[3] = usize::MAX;
            file.mux.end_audio(ids[3].unwrap(), at(45)).unwrap();
        }
    }
    for i in 0..3 {
        for p in &sounds[i].packets[next[i]..] {
            file.audio(ids[i].unwrap(), p);
        }
        file.mux.end_audio(ids[i].unwrap(), at(60)).unwrap();
    }
    // No late track writes silence for the time before it.
    assert!(largest < 5000);
    let (data, end) = file.finish();
    for (i, (track, sound)) in end.tracks.iter().zip(&sounds).enumerate() {
        let first = sound.first;
        assert_eq!((track.id.0, &track.name[..]), (i as u32 + 2, labels[i]));
        assert_eq!(track.default, i == 0);
        let Content::Sound { valid, preroll, .. } = &track.content else {
            panic!()
        };
        assert_eq!(*valid, first..first + (sound.pcm.len() / 2) as i64);
        // At the start of the recording there is only the encoder's own.
        assert_eq!(*preroll, 1024);
    }
    let (next_id, _, tracks) = index(&data[data.len() - end.data.len()..]);
    assert_eq!((next_id, tracks.len()), (6, 5));
    assert_samples(&data, &tracks[3], sounds[2].packets.iter().map(|p| &p.data));
    let file = Temp::new("a1", &data);
    let wanted = labels.map(|l| (if l == "Master" { "1" } else { "0" }.into(), l.into()));
    assert_eq!(names(&file), wanted);
    // The picture is shown two pictures after the start of the file.
    let shown = 1600;
    for (i, (s, start)) in sounds.iter().zip([0, 0, 10, 30]).enumerate() {
        let valid = s.first..s.first + (s.pcm.len() / 2) as i64;
        assert_heard(&file.decode(i), shown + start * 48_000, s, valid);
    }
    let count = ["-select_streams", "v", "-count_frames", "-show_entries"];
    let count = file.probe(&[&count[..], &["stream=nb_read_frames"]].concat());
    assert_eq!(count.trim(), "3600");
}

#[test]
#[ignore = "requires ffmpeg"]
fn a2_equal_and_mixed_formats_keep_apart() {
    let video = pictures(0, 480, false);
    let whole = 8 * 48_000;
    let one = chord(format(48_000, 2), 0, whole, 440.);
    // This guest is quiet for three seconds, and the encoder goes on.
    let mut quiet = chord(format(48_000, 2), 0, whole, 880.);
    quiet.pcm[2 * 2 * 48_000..2 * 5 * 48_000].fill(0.);
    let two = encode(format(48_000, 2), 0, quiet.pcm);
    let three = chord(format(44_100, 1), 0, 8 * 44_100, 550.);
    assert_eq!(one.stream, two.stream);
    let sounds = [one, two, three];
    let mut file = File::new();
    let ids = [0, 1, 2].map(|i| file.add(&sounds[i], "", false, Some(0)));
    for p in &video {
        file.video(p);
    }
    for i in 0..sounds[0].packets.len() {
        for (id, s) in ids.iter().zip(&sounds) {
            if let Some(p) = s.packets.get(i) {
                file.audio(*id, p);
            }
        }
    }
    // The first encoder is far past the end of its track.
    let ends = [300_001, whole as i64, 8 * 44_100];
    for (id, end) in ids.iter().zip(ends) {
        file.mux.end_audio(*id, end).unwrap();
    }
    let (data, _) = file.finish();
    let file = Temp::new("a2", &data);
    for (i, s) in sounds.iter().enumerate() {
        let heard = file.decode(i);
        assert_heard(&heard, 0, s, 0..ends[i]);
        if i == 1 {
            let silence = &heard[2 * 48_000 + 2048..5 * 48_000 - 2048];
            assert!(silence.iter().all(|v| v.abs() < 1e-3));
        }
    }
    let formats = file.probe(&[
        "-select_streams",
        "a",
        "-show_entries",
        "stream=sample_rate,channels",
    ]);
    let formats: Vec<_> = formats.lines().map(str::trim).collect();
    assert_eq!(formats, ["48000,2", "48000,2", "44100,1"]);
}

#[test]
#[ignore = "requires ffmpeg"]
fn a3_sound_starts_and_ends_on_the_sample() {
    let video = pictures(0, 720, true);
    let first = &video[0].timing;
    assert_eq!((first.pts, first.dts), (Some(0), Some(-2)));
    let stereo = format(48_000, 2);
    // The example of the requirements, then odd places at both ends.
    let guest = chord(stereo, 480_000, 48_000, 440.);
    assert_eq!(start_of(&guest.packets[0]), 478_976);
    let odd = chord(stereo, 123_457, 100_003, 330.);
    // An encoder that has run since long before the picture.
    let shared = chord(stereo, -50_001, 400_000, 550.);
    let mut file = File::new();
    let whole = file.add(&shared, "whole", false, None);
    file.video(&video[0]);
    let started = file.mux.started().unwrap();
    assert_eq!(started.origin.ticks, -2);
    assert_eq!(started.first_presentation.ticks, 0);
    for p in &video[1..] {
        file.video(p);
    }
    let a = file.add(&guest, "guest", false, Some(480_000));
    let b = file.add(&odd, "odd", false, Some(123_457));
    let joined = file.add(&shared, "joined", false, Some(200_123));
    for (id, s) in [(a, &guest), (b, &odd), (whole, &shared)] {
        for p in &s.packets {
            file.audio(id, p);
        }
    }
    // A subscriber gets the units from shortly before its start.
    for p in shared.packets.iter().filter(|p| start_of(p) > 197_000) {
        file.audio(joined, p);
    }
    file.mux.end_audio(a, 528_000).unwrap();
    file.mux.end_audio(b, 123_457 + 100_003).unwrap();
    // The shared encoder is far past both ends.
    file.mux.end_audio(joined, 250_777).unwrap();
    file.mux.end_audio(whole, 300_001).unwrap();
    let (data, end) = file.finish();
    let ranges: Vec<_> = (end.tracks.iter())
        .map(|t| match &t.content {
            Content::Sound { valid, preroll, .. } => (valid.clone(), *preroll),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(ranges[0].0, 0..300_001);
    assert_eq!(ranges[1], (480_000..528_000, 1024));
    assert_eq!(ranges[2], (123_457..223_460, 1024));
    assert_eq!(ranges[3].0, 200_123..250_777);
    // A whole unit ahead, and what the first valid unit has too much.
    assert!((1024..2048).contains(&ranges[0].1) && (1024..2048).contains(&ranges[3].1));

    let (_, _, tracks) = index(&data[data.len() - end.data.len()..]);
    // 481600 samples are 10 033 333 µs.
    assert_eq!(tracks[2].edits, [(10_033_333, u64::MAX), (1_000_000, 1024)]);
    let last = tracks[4].samples.last().unwrap().0;
    let shared_grid = (250_777 + 50_001 + 1024_i64).rem_euclid(1024);
    assert_eq!(i64::from(last), shared_grid);

    let file = Temp::new("a3", &data);
    for (i, (s, (valid, _))) in [&shared, &guest, &odd, &shared]
        .into_iter()
        .zip(ranges)
        .enumerate()
    {
        let at = 1600 + valid.start as usize;
        assert_heard(&file.decode(i), at, s, valid);
    }
    let decode = file.probe(&[
        "-select_streams",
        "v",
        "-show_entries",
        "packet=dts_time,pts_time",
    ]);
    let times: Vec<Vec<f64>> = (decode.lines())
        .map(|l| l.split(',').map(|v| v.parse().unwrap()).collect())
        .collect();
    assert_eq!(times.len(), 720);
    for (i, (t, p)) in times.iter().zip(&video).enumerate() {
        let pts = (p.timing.pts.unwrap() + 2) as f64 / 60.;
        assert!((t[1] - i as f64 / 60.).abs() < 2e-6 && (t[0] - pts).abs() < 2e-6);
    }
}

fn stream(rate: u32, channels: u32) -> Arc<StreamDesc<Audio>> {
    let media = format(rate, channels);
    let config = AudioSpecificConfig::lc(media).unwrap();
    StreamDesc::for_codec::<Aac>(&config, TimeBase::from_sample_rate(media.sample_rate))
}

/// One silent stereo unit.
fn silence(stream: &Arc<StreamDesc<Audio>>, pts: i64) -> Packet<Audio> {
    Packet {
        stream: stream.clone(),
        data: Bytes::from_static(&[0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c]),
        timing: PacketTiming {
            pts: Some(pts),
            dts: Some(pts),
            duration: Some(1024),
        },
        flags: PacketFlags::default(),
    }
}

fn named(name: &str, default: bool) -> AudioTrack {
    AudioTrack {
        name: name.into(),
        default,
        ..AudioTrack::new(stream(48_000, 2))
    }
}

fn refused<T: std::fmt::Debug>(result: Result<T, MuxError>, id: TrackId) -> TrackError {
    match result {
        Err(MuxError::Track { track, reason }) if track == id => reason,
        other => panic!("{other:?}"),
    }
}

fn is_written(result: Result<AudioWrite, MuxError>) -> bool {
    matches!(result.unwrap(), AudioWrite::Written(_))
}

#[test]
fn a4_mistakes_name_the_track_and_change_nothing() {
    let video = pictures(0, 3, false);
    let stereo = stream(48_000, 2);
    let mut mux = Recording::new(Container::Mp4);
    let master = mux.add_audio(named("Master", true)).unwrap();
    let guest = mux.add_audio(named("嘉宾", false)).unwrap();
    assert_eq!((master, guest), (TrackId(2), TrackId(3)));
    assert_eq!(
        refused(mux.add_audio(named("other", true)), master),
        TrackError::AlreadyDefault
    );
    assert_eq!(mux.add_audio(named("a\0b", false)), Err(MuxError::Name));
    // The same name again is fine.
    let twin = mux.add_audio(named("嘉宾", false)).unwrap();
    assert_eq!(twin, TrackId(4));

    // Before the first picture nothing is taken, so the application can wait.
    assert_eq!(mux.started(), None);
    let first = silence(&stereo, 0);
    assert_eq!(mux.audio(guest, &first), Ok(AudioWrite::NotStarted));
    assert_eq!(mux.end_audio(guest, 0), Err(MuxError::NotStarted));
    for id in [TrackId(0), TrackId(1), TrackId(9)] {
        assert_eq!(refused(mux.audio(id, &first), id), TrackError::Unknown);
        assert_eq!(refused(mux.end_audio(id, 0), id), TrackError::Unknown);
    }
    assert!(!mux.video(&video[0]).unwrap().is_empty());
    assert!(is_written(mux.audio(guest, &first)));

    // A gap or a repeated unit names both places. One sample is rounding.
    for actual in [0, 1022, 1026, 5000] {
        let result = mux.audio(guest, &silence(&stereo, actual));
        let expected = 1024;
        assert_eq!(
            refused(result, guest),
            TrackError::Discontinuity { expected, actual }
        );
    }
    let mut broken = silence(&stereo, 1024);
    broken.timing.duration = Some(960);
    assert_eq!(
        refused(mux.audio(guest, &broken), guest),
        TrackError::Unsupported
    );
    broken = silence(&stereo, 1024);
    broken.data = Bytes::new();
    assert_eq!(
        refused(mux.audio(guest, &broken), guest),
        TrackError::Unsupported
    );
    broken = silence(&stereo, 1024);
    broken.data = vec![0; 1 << 16].into();
    assert_eq!(refused(mux.audio(guest, &broken), guest), TrackError::Limit);
    for pts in [None, Some(i64::MAX)] {
        broken = silence(&stereo, 1024);
        (broken.timing.pts, broken.timing.dts) = (pts, None);
        assert_eq!(
            refused(mux.audio(guest, &broken), guest),
            TrackError::Timestamp
        );
    }
    let other = silence(&stream(44_100, 2), 1024);
    assert_eq!(
        refused(mux.audio(guest, &other), guest),
        TrackError::ConfigurationChanged
    );
    assert!(is_written(mux.audio(guest, &silence(&stereo, 1023))));

    // The end must be covered, and then nothing follows.
    let result = mux.end_audio(guest, 2050);
    let covered = 2048;
    assert_eq!(
        refused(result, guest),
        TrackError::EndNotCovered { covered, end: 2050 }
    );
    mux.end_audio(guest, 1500).unwrap();
    assert_eq!(
        refused(mux.end_audio(guest, 1500), guest),
        TrackError::Ended
    );
    let late = silence(&stereo, 2048);
    assert_eq!(refused(mux.audio(guest, &late), guest), TrackError::Ended);
    assert!(!mux.video(&video[1]).unwrap().is_empty());
    assert!(is_written(mux.audio(master, &first)));

    let end = mux.finish().unwrap();
    let sound = |valid, packets| Content::Sound {
        valid,
        preroll: 0,
        packets,
    };
    let content: Vec<_> = end.tracks.iter().map(|t| t.content.clone()).collect();
    assert_eq!(
        content,
        [sound(0..1024, 1), sound(0..1500, 2), Content::NoPackets]
    );
    let (next, _, tracks) = index(&end.data);
    assert_eq!(next, 4);
    let tracks: Vec<_> = (tracks.iter())
        .map(|t| (t.id, t.enabled, &t.name[..], t.group))
        .collect();
    assert_eq!(
        tracks,
        [
            (1, true, "", 0),
            (2, true, "Master", 1),
            (3, false, "嘉宾", 1)
        ]
    );
}

#[test]
fn a4_an_empty_default_passes_to_the_first_track_with_sound() {
    let video = pictures(0, 1, false);
    let stereo = stream(48_000, 2);
    // The default gets nothing, or only sound from before the picture.
    for early in [false, true] {
        let mut mux = Recording::new(Container::Mp4);
        let ids = [
            ("Master", true),
            ("empty", false),
            ("a", false),
            ("b", false),
        ]
        .map(|(name, default)| mux.add_audio(named(name, default)).unwrap());
        mux.video(&video[0]).unwrap();
        if early {
            let result = mux.audio(ids[0], &silence(&stereo, -1024));
            assert_eq!(result, Ok(AudioWrite::Trimmed));
        }
        for id in &ids[2..] {
            assert!(is_written(mux.audio(*id, &silence(&stereo, 0))));
        }
        let end = mux.finish().unwrap();
        let default: Vec<_> = end.tracks.iter().map(|t| t.default).collect();
        assert_eq!(default, [false, false, true, false]);
        let empty = match early {
            true => Content::NoValidSamples,
            false => Content::NoPackets,
        };
        assert_eq!(end.tracks[0].content, empty);
        let (next, _, tracks) = index(&end.data);
        let tracks: Vec<_> = tracks.iter().map(|t| (t.id, t.enabled)).collect();
        assert_eq!(tracks, [(1, true), (4, true), (5, false)]);
        assert_eq!(next, 6);
    }
    // Without any sound the picture remains. A unit that ends too early
    // counts as none.
    let mut mux = Recording::new(Container::Mp4);
    let id = mux.add_audio(named("Master", true)).unwrap();
    mux.video(&video[0]).unwrap();
    assert!(is_written(mux.audio(id, &silence(&stereo, 0))));
    mux.end_audio(id, -5).unwrap();
    let end = mux.finish().unwrap();
    assert_eq!(end.tracks[0].content, Content::NoValidSamples);
    assert!(!end.tracks[0].default);
    assert_eq!(index(&end.data).2.len(), 1);
    // Without a picture there is no file.
    let mut mux = Recording::new(Container::Mp4);
    mux.add_audio(named("Master", true)).unwrap();
    assert_eq!(mux.finish().unwrap_err(), MuxError::NotStarted);
}

#[test]
fn other_containers_fix_their_tracks_at_the_first_picture() {
    let video = pictures(0, 1, false);
    for (kind, most) in [(Container::FragmentedMp4, 3), (Container::Flv, 1)] {
        let can = kind.capabilities();
        assert!(!can.add_while_recording && !can.exact_range);
        let mut mux = Recording::new(kind);
        for _ in 0..most {
            mux.add_audio(named("a", false)).unwrap();
        }
        if can.audio_tracks.is_some() {
            assert_eq!(mux.add_audio(named("b", false)), Err(MuxError::Container));
        }
        mux.video(&video[0]).unwrap();
        assert_eq!(mux.add_audio(named("b", false)), Err(MuxError::Container));
    }
    assert_eq!(Container::Mp4.capabilities().audio_tracks, None);
}

#[test]
fn too_little_preroll_is_reported_and_moves_nothing() {
    let video = pictures(0, 1, false);
    let stereo = stream(48_000, 2);
    // Start of the valid sound and first unit of a running encoder.
    for (from, first, start, preroll) in [
        (10_000, 7_000, 10_000, 1024 + 952),
        (10_000, 8_976, 10_000, 1024),
        (10_000, 9_500, 10_000, 500),
        (10_000, 10_000, 10_000, 0),
        // It joins too late. Its sound stays where it belongs.
        (10_000, 12_000, 12_000, 0),
    ] {
        let mut mux = Recording::new(Container::Mp4);
        let mut track = named("a", false);
        track.first_valid_sample = Some(from);
        let id = mux.add_audio(track).unwrap();
        mux.video(&video[0]).unwrap();
        for i in 0..5 {
            let _ = mux.audio(id, &silence(&stereo, first + i * 1024)).unwrap();
        }
        let end = mux.finish().unwrap();
        let Content::Sound {
            valid,
            preroll: found,
            packets,
        } = &end.tracks[0].content
        else {
            panic!()
        };
        assert_eq!((valid.start, *found), (start, preroll));
        assert_eq!(valid.end, first + 5 * 1024);
        let (_, _, tracks) = index(&end.data);
        assert_eq!(tracks[1].samples.len() as u64, *packets);
        let place = (start * 1_000_000 + 24_000) / 48_000;
        assert_eq!(tracks[1].edits[0], (place as u64, u64::MAX));
        assert_eq!(tracks[1].edits[1].1, u64::from(preroll));
    }
    // A unit that does not lead up to the next one is no preroll.
    let mut mux = Recording::new(Container::Mp4);
    let id = mux.add_audio(named("a", false)).unwrap();
    mux.video(&video[0]).unwrap();
    for pts in [-9_000, 0] {
        let _ = mux.audio(id, &silence(&stereo, pts)).unwrap();
    }
    let Content::Sound { preroll, .. } = mux.tracks()[0].content else {
        panic!()
    };
    assert_eq!(preroll, 0);
}

#[test]
fn rounding_does_not_add_up() {
    let video = pictures(0, 1, false);
    let stereo = stream(48_000, 2);
    let mut mux = Recording::new(Container::Mp4);
    let id = mux.add_audio(named("a", false)).unwrap();
    mux.video(&video[0]).unwrap();
    // An hour of units whose times went through whole microseconds, each
    // rounded down on both ways.
    let units = 3600 * 48_000 / 1024;
    let first = 777;
    for i in 0..units {
        let micros = (first + i * 1024) * 1_000_000 / 48_000;
        let pts = micros * 48_000 / 1_000_000;
        assert!(is_written(mux.audio(id, &silence(&stereo, pts))), "{i}");
    }
    let Content::Sound { valid, .. } = &mux.tracks()[0].content else {
        panic!()
    };
    let start = first * 1_000_000 / 48_000 * 48_000 / 1_000_000;
    assert_eq!(*valid, start..start + units * 1024);

    // A clock that runs away by one sample each time is no rounding. The
    // place of the next unit counts from the first, not from the last.
    let mut mux = Recording::new(Container::Mp4);
    let id = mux.add_audio(named("a", false)).unwrap();
    mux.video(&video[0]).unwrap();
    assert!(is_written(mux.audio(id, &silence(&stereo, 0))));
    assert!(is_written(mux.audio(id, &silence(&stereo, 1025))));
    let result = mux.audio(id, &silence(&stereo, 2050));
    let (expected, actual) = (2048, 2050);
    assert_eq!(
        refused(result, id),
        TrackError::Discontinuity { expected, actual }
    );
    assert!(is_written(mux.audio(id, &silence(&stereo, 2047))));
}

#[test]
fn a_short_sound_is_not_lost_while_it_waits_in_the_encoder() {
    let video = pictures(0, 1, false);
    // Far shorter than the look-ahead of the encoder.
    let short = chord(format(48_000, 2), 5_000, 300, 440.);
    let mut file = File::new();
    let id = file.add(&short, "short", false, Some(5_000));
    file.video(&video[0]);
    let not_covered = TrackError::EndNotCovered {
        covered: 5_000,
        end: 5_300,
    };
    // Nothing has arrived, then only the priming.
    assert_eq!(refused(file.mux.end_audio(id, 5_300), id), not_covered);
    file.audio(id, &short.packets[0]);
    assert_eq!(refused(file.mux.end_audio(id, 5_300), id), not_covered);
    for p in &short.packets[1..] {
        file.audio(id, p);
    }
    file.mux.end_audio(id, 5_300).unwrap();
    let (_, end) = file.finish();
    let Content::Sound { valid, preroll, .. } = &end.tracks[0].content else {
        panic!()
    };
    assert_eq!((valid.clone(), *preroll), (5_000..5_300, 1024));

    // A track whose sound never comes can still end, with or without a start.
    let mut mux = Recording::new(Container::Mp4);
    let mut track = named("a", false);
    track.first_valid_sample = Some(5_000);
    let lost = mux.add_audio(track).unwrap();
    let unused = mux.add_audio(named("b", false)).unwrap();
    let early = mux.add_audio(named("c", false)).unwrap();
    mux.video(&video[0]).unwrap();
    mux.end_audio(lost, 5_000).unwrap();
    mux.end_audio(unused, 9_000).unwrap();
    // Without a start, a unit from before the picture tells of more to come.
    let trimmed = mux.audio(early, &silence(&stream(48_000, 2), -1024));
    assert_eq!(trimmed, Ok(AudioWrite::Trimmed));
    let (covered, end) = (0, 1);
    assert_eq!(
        refused(mux.end_audio(early, end), early),
        TrackError::EndNotCovered { covered, end }
    );
    mux.end_audio(early, 0).unwrap();
    let content: Vec<_> = mux.finish().unwrap().tracks;
    let content: Vec<_> = content.into_iter().map(|t| t.content).collect();
    assert_eq!(
        content,
        [
            Content::NoPackets,
            Content::NoPackets,
            Content::NoValidSamples
        ]
    );
}

#[test]
#[ignore = "requires ffmpeg"]
fn ffmpeg_misses_the_end_of_a_delayed_track() {
    let video = pictures(0, 120, true);
    // The encoder is shared and its sound goes on at full level.
    let shared = chord(format(48_000, 2), 0, 90_000, 440.);
    // The two pictures of delay are 1600 samples. The preroll of the first
    // track starts 576 samples into the file and FFmpeg stops as much too
    // early, if that lies in the last unit. Otherwise it plays this unit
    // whole. It always does so for the second track.
    let mut cases = Vec::new();
    for (rest, near, far) in [
        (1, 1023, 1023),
        (512, 512, 512),
        (1023, -576, 1),
        (0, -576, 0),
    ] {
        cases.extend([(rest, 0, near), (rest, 20_000, far)]);
    }
    for (rest, start, extra) in cases {
        let case = format!("{rest} {start}");
        let end = 40 * 1024 + rest;
        let mut file = File::new();
        let id = file.add(&shared, "", false, Some(start));
        for p in &video {
            file.video(p);
        }
        for p in &shared.packets {
            file.audio(id, p);
        }
        file.mux.end_audio(id, end).unwrap();
        let (data, _) = file.finish();
        let file = Temp::new(&format!("tail{rest}_{start}"), &data);
        let heard = file.decode(0);
        let at = 1600 + end as usize;
        assert_eq!(heard.len() as i64 - at as i64, extra, "{case}");
        if extra > 100 {
            let source: Vec<f32> = (end as usize..)
                .take(extra as usize)
                .map(|i| shared.pcm[2 * i])
                .collect();
            let level: f32 = source.iter().map(|v| v * v).sum();
            let error: f32 = (heard[at..].iter().zip(&source))
                .map(|(a, b)| (a - b).powi(2))
                .sum();
            // It is what the source has there, not silence or noise.
            assert!(
                level > 1. && error < level / 50.,
                "{case}: {error} of {level}"
            );
        }
    }
}

/// Stores packets as they are, so that a test can have large ones.
struct Raw;
impl wmedia_format::Mp4CodecMapping for Raw {
    type Media = Video;
    type Error = ();
    fn sample_entry(&self, _: &StreamDesc<Video>) -> Result<Bytes, ()> {
        let mut entry = vec![0; 86];
        entry[3] = 86;
        entry[4..8].copy_from_slice(b"test");
        Ok(entry.into())
    }
    fn stream_desc(&self, _: Bytes, _: TimeBase) -> Result<StreamDesc<Video>, ()> {
        Err(())
    }
}

#[test]
fn a5_many_tracks_far_into_a_large_file() {
    let mut picture = pictures(0, 1, false).remove(0);
    let stereo = stream(48_000, 2);
    let mut mux = Recording::mapped_video(Container::Mp4, picture.stream.clone(), &Raw).unwrap();
    picture.data = vec![7; 100 << 20].into();
    picture.timing.duration = Some(1);
    let mut size = 0;
    let (mut ids, mut offsets) = (Vec::new(), Vec::new());
    // 5 GB in 50 pictures that are ten hours apart. Each adds a track, writes
    // to the open ones in another order and ends the one from ten before.
    let step = 10 * 3600;
    for n in 0..50_i64 {
        (picture.timing.pts, picture.timing.dts) = (Some(n * step * 60), Some(n * step * 60));
        size += mux.video(&picture).unwrap().len() as u64;
        ids.push(mux.add_audio(named(&format!("轨 {n}"), n == 0)).unwrap());
        offsets.push(vec![]);
        for i in (n.max(9) - 9..=n).rev() {
            for unit in 0..3 {
                let pts = i * step * 48_000 + (3 * (n - i) + unit) * 1024;
                let chunk = mux.audio(ids[i as usize], &silence(&stereo, pts));
                let chunk = chunk.unwrap().into_bytes();
                size += chunk.len() as u64;
                offsets[i as usize].push(size - 6);
            }
        }
        if n >= 9 {
            let end = (n - 9) * step * 48_000 + 30 * 1024 - 100;
            mux.end_audio(ids[n as usize - 9], end).unwrap();
        }
    }
    assert!(size > 5 << 30 || size > 5_000_000_000);
    let end = mux.finish().unwrap();
    let (next, duration, tracks) = index(&end.data);
    assert_eq!((next, tracks.len()), (52, 51));
    let micros = |samples: i64| ((samples * 1_000_000 + 24_000) / 48_000) as u64;
    for (n, t) in tracks[1..].iter().enumerate() {
        assert_eq!((t.id, t.enabled), (n as u32 + 2, n == 0));
        assert_eq!(t.name, format!("轨 {n}"));
        let found: Vec<_> = t.samples.iter().map(|s| s.1).collect();
        assert_eq!(found, offsets[n]);
        assert!(t.samples.iter().all(|s| s.2 == 6));
        let last = t.samples.last().unwrap().0;
        assert_eq!(last, if n <= 40 { 924 } else { 1024 });
        let length: u64 = t.samples.iter().map(|s| u64::from(s.0)).sum();
        let start = n as u64 * step as u64 * 1_000_000;
        assert_eq!(t.duration, start + micros(length as i64));
        if n > 0 {
            assert_eq!(t.edits[0], (start, u64::MAX));
        }
    }
    // One and a half million seconds in a clock of a microsecond.
    let end = tracks.iter().map(|t| t.duration).max().unwrap();
    assert_eq!(duration, end);
    assert!(duration > 1 << 40 && tracks[50].samples[0].1 > 1 << 32);
}
