//! [MediaReader] with every container. What follows a seek is compared with
//! reading the file from its start.
mod flv;
mod interop;
mod matroska;
mod mp4;
mod mpeg_ts;

use std::{collections::BTreeMap, ops::Range, sync::Arc};
use wmedia_aac::{Aac, AudioSpecificConfig};
use wmedia_core::{
    AnyPacket, AnyStream, Audio, Bytes, Packet, PacketFlags, PacketTiming, StreamDesc, TimeBase,
    Timestamp, Video,
};
use wmedia_format::demux::{
    Description, Error, Event, Format, MediaInfo, MediaReader, Precision, SeekState, Step,
    TrackKind,
};
use wmedia_h264::{H264, ParameterSets, Pps, Sps};

/// A file in memory that hands out exactly what is asked for.
struct Source {
    data: Bytes,
    offset: u64,
    window: Bytes,
    reads: Vec<Range<u64>>,
}

impl Source {
    fn new(data: &Bytes) -> Self {
        Self {
            data: data.clone(),
            offset: 0,
            window: Bytes::new(),
            reads: Vec::new(),
        }
    }

    fn next(&mut self, reader: &mut MediaReader) -> Result<Option<Event>, Error> {
        let before = self.reads.len();
        loop {
            match reader.poll(self.offset, &self.window)? {
                Step::Event(event) => return Ok(Some(event)),
                Step::End => return Ok(None),
                Step::Read(range) => {
                    assert!(range.start < range.end, "{range:?}");
                    assert!(range.end <= self.data.len() as u64, "{range:?}");
                    // Bytes that were given are not asked for again and again.
                    let same = self.reads[before..].iter().filter(|r| **r == range);
                    assert!(same.count() < 3, "endless reads of {range:?}");
                    self.offset = range.start;
                    self.window = self.data.slice(range.start as usize..range.end as usize);
                    self.reads.push(range);
                }
            }
        }
    }

    fn open(&mut self, reader: &mut MediaReader) -> MediaInfo {
        assert!(matches!(self.next(reader), Ok(Some(Event::Info))));
        reader.info().unwrap().clone()
    }

    fn rest(&mut self, reader: &mut MediaReader) -> Vec<Unit> {
        let mut units = Vec::new();
        let mut known = Vec::new();
        while let Some(event) = self.next(reader).unwrap() {
            match event {
                Event::Track(track) => known.push(track.id),
                Event::Packet(sample) => {
                    assert!(known.contains(&sample.track), "not announced");
                    units.push(Unit::new(sample.track, sample.packet));
                }
                Event::Unsupported { .. } => {}
                other => panic!("{other:?}"),
            }
        }
        units
    }
}

/// A packet with its time in nanoseconds.
#[derive(Clone, Debug, PartialEq)]
struct Unit {
    track: u32,
    video: bool,
    pts: i64,
    timing: PacketTiming,
    key: bool,
    data: Bytes,
}

impl Unit {
    fn new(track: u32, packet: AnyPacket) -> Self {
        let (video, base, timing, key, data) = match packet {
            AnyPacket::Video(p) => (
                true,
                p.stream.time_base,
                p.timing,
                p.flags.random_access,
                p.data,
            ),
            AnyPacket::Audio(p) => (false, p.stream.time_base, p.timing, true, p.data),
        };
        Self {
            track,
            video,
            pts: ns(timing.pts.unwrap(), base),
            timing,
            key,
            data,
        }
    }
}

fn ns(ticks: i64, base: TimeBase) -> i64 {
    let (n, d) = base.ratio();
    (i128::from(ticks) * i128::from(n) * 1_000_000_000 / i128::from(d)) as i64
}

fn at_ms(ms: i64) -> Timestamp {
    Timestamp {
        ticks: ms,
        time_base: TimeBase::new(1, 1000).unwrap(),
    }
}

fn by_track(units: Vec<Unit>) -> BTreeMap<u32, Vec<Unit>> {
    let mut tracks = BTreeMap::<u32, Vec<Unit>>::new();
    for unit in units {
        tracks.entry(unit.track).or_default().push(unit);
    }
    tracks
}

/// Seek to many times and compare with reading everything. Returns what the
/// file says and the units of each track.
fn check(
    data: &Bytes,
    open: impl Fn(u64) -> MediaReader,
    preroll_ns: i64,
) -> (MediaInfo, BTreeMap<u32, Vec<Unit>>) {
    let mut source = Source::new(data);
    let mut reader = open(data.len() as u64);
    let mut info = source.open(&mut reader);
    let all = by_track(source.rest(&mut reader));
    if info.seek == SeekState::NeedsScan {
        let far = info.start.unwrap().ticks / 1_000_000 + 500;
        assert_eq!(reader.seek(at_ms(far)), Err(Error::NeedsScan));
        reader.scan().unwrap();
        info = source.open(&mut reader);
    }
    assert_eq!(info.seek, SeekState::Ready);
    // After a scan, and again after the end, everything comes once more.
    reader.seek(info.start.unwrap()).unwrap();
    assert!(by_track(source.rest(&mut reader)) == all);

    let start = info.start.unwrap().ticks / 1_000_000;
    let length = info.duration.unwrap().duration().as_millis() as i64;
    // The last picture ends where the file does. Sound can be padded.
    let ends = all.values().flatten().filter(|u| u.video);
    let end = ends
        .map(|u| u.pts / 1_000_000)
        .max()
        .unwrap_or(start + length);
    assert!(
        (0..=80).contains(&(start + length - end)),
        "{} {end}",
        start + length
    );
    let step = (length / 60).max(1);
    let times = (-1..=62).map(|i| start + i * step + i % 7);
    // Forwards, and then in larger steps back.
    let times: Vec<_> = times.collect();
    for &time in times.iter().chain(times.iter().rev().step_by(9)) {
        reader.seek(at_ms(time)).unwrap();
        let found = by_track(source.rest(&mut reader));
        let target = time * 1_000_000;
        let key = |units: &[Unit]| {
            let keys = units.iter().filter(|u| u.key);
            let best = keys
                .clone()
                .filter(|u| u.pts <= target)
                .max_by_key(|u| u.pts);
            best.or(keys.min_by_key(|u| u.pts)).unwrap().pts
        };
        let pictures = all.values().filter(|u| u[0].video);
        let sound = pictures.map(|u| key(u)).chain([target]).min().unwrap();
        for (id, units) in &all {
            let none = Vec::new();
            let got = found.get(id).unwrap_or(&none);
            let skipped = units.len() - got.len();
            let brief = |u: &[Unit]| {
                u.iter()
                    .map(|u| u.pts / 1_000_000)
                    .take(5)
                    .collect::<Vec<_>>()
            };
            assert!(
                units[skipped..] == got[..],
                "{time} ms, track {id}: {:?} {:?}",
                brief(&units[skipped..]),
                brief(got)
            );
            if units[0].video {
                assert_eq!((got[0].key, got[0].pts), (true, key(units)), "{time} ms");
            } else {
                // Everything that ends after the start, and the preroll.
                let late = units[..skipped].iter().find(|u| u.pts > sound - preroll_ns);
                assert!(late.is_none(), "{time} ms, track {id}: {late:?}");
                // Not much more than that.
                let early = got.first().is_none_or(|u| u.pts >= sound - 300_000_000);
                assert!(early || skipped == 0, "{time} ms, track {id}");
            }
        }
    }
    (info, all)
}

/// Two units of AAC: the one that is heard and the one before.
const AAC: i64 = 2 * 1024 * 1_000_000_000 / 48_000;

fn picture_stream(base: TimeBase) -> Arc<StreamDesc<Video>> {
    let sets = ParameterSets::new(Sps::default(), Pps::default()).unwrap();
    StreamDesc::for_codec::<H264>(&sets, base)
}

fn sound_stream() -> Arc<StreamDesc<Audio>> {
    let media = Audio {
        sample_rate: 48_000.try_into().unwrap(),
        channels: 2.try_into().unwrap(),
    };
    let config = AudioSpecificConfig::lc(media).unwrap();
    StreamDesc::for_codec::<Aac>(&config, TimeBase::from_sample_rate(media.sample_rate))
}

/// Pictures without content, in the order I P B B and with a keyframe every
/// `gop`. The first is decoded at `dts` and shown two later.
fn pictures(dts: i64, count: i64, gop: i64) -> Vec<Packet<Video>> {
    let stream = picture_stream(TimeBase::new(1, 60).unwrap());
    (0..count)
        .map(|i| {
            let in_gop = i % gop;
            let key = in_gop == 0;
            // The last pictures of a GOP have no pattern of their own.
            let whole = in_gop == 0 || (in_gop - 1) / 3 * 3 + 3 < gop;
            let move_ = match (in_gop, whole) {
                (0, _) | (_, false) => 0,
                _ => [2, -1, -1][((in_gop - 1) % 3) as usize],
            };
            let kind = if key { 0x65 } else { 0x41 };
            let mut data = vec![0, 0, 1, kind];
            // Never zero, so that no start code appears.
            data.extend((0..20 + i % 50).map(|j| (1 + (i + j) % 250) as u8));
            Packet {
                stream: stream.clone(),
                data: data.into(),
                flags: PacketFlags { random_access: key },
                timing: PacketTiming {
                    pts: Some(dts + i + 2 + move_),
                    dts: Some(dts + i),
                    duration: Some(1),
                },
            }
        })
        .collect()
}

/// Units of sound that can be told apart, though not decoded.
fn sound(first: i64, count: i64) -> Vec<Packet<Audio>> {
    let stream = sound_stream();
    (0..count)
        .map(|i| Packet {
            stream: stream.clone(),
            data: vec![0x21, i as u8, (i >> 8) as u8, 7].into(),
            flags: PacketFlags {
                random_access: true,
            },
            timing: PacketTiming {
                pts: Some(first + i * 1024),
                dts: Some(first + i * 1024),
                duration: Some(1024),
            },
        })
        .collect()
}

#[test]
fn truncated_audio_signatures_and_original_codec_tags() {
    use wmedia_format::demux::CodecTag;
    for sig in [b"RIFF".as_slice(), b"ID3", b"fLaC", b"OggS"] {
        for n in 1..=sig.len() {
            let mut file = Source::new(&Bytes::copy_from_slice(&sig[..n]));
            let mut reader = MediaReader::new(n as u64);
            assert_eq!(file.next(&mut reader).unwrap_err(), Error::Truncated);
        }
    }
    assert_eq!(CodecTag::Mp4(*b"alac").to_string(), "alac");
    assert_eq!(
        CodecTag::Mp4([0, 1, 10, 255]).to_string(),
        r"\x00\x01\n\xff"
    );
    assert_eq!(CodecTag::Wave(7).to_string(), "0x0007");
}
