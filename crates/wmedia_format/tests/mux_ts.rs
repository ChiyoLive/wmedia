//! Checks each transport packet by itself, and then what our reader and, in the
//! ignored test, FFmpeg make of the stream.
use std::{
    collections::BTreeMap,
    io::Write,
    process::{Command, Stdio},
    sync::Arc,
};
use wmedia_aac::{Aac, AudioSpecificConfig};
use wmedia_audio::aac::AacEncoder;
use wmedia_core::{
    AnyPacket, Audio, Bytes, Encoder, FramePool, FramingId, Output, Packet, PacketFlags,
    PacketTiming, PcmBlock, Session, StreamDesc, TimeBase, Timestamp, Video,
};
use wmedia_format::{
    MpegTsMuxer, MuxError,
    demux::{Event, MpegTsDemuxer},
};
use wmedia_h264::{H264, ParameterSets, Pps, Sps};
use wmedia_h264_enc::{H264Config, H264Encoder, RateControl};

const VIDEO: u16 = 0x100;
const AUDIO: u16 = 0x101;
const WRAP: i64 = 1 << 33;
const SECOND: i64 = 90_000;

fn video_stream(width_mbs: u32, time_base: TimeBase) -> Arc<StreamDesc<Video>> {
    let sps = Sps {
        width_mbs,
        height_units: 3,
        ..Sps::default()
    };
    StreamDesc::for_codec::<H264>(&ParameterSets::new(sps, Pps::default()).unwrap(), time_base)
}

fn sound(sample_rate: u32, channels: u32) -> Audio {
    Audio {
        sample_rate: sample_rate.try_into().unwrap(),
        channels: channels.try_into().unwrap(),
    }
}

fn audio_stream(sample_rate: u32, channels: u32) -> Arc<StreamDesc<Audio>> {
    let media = sound(sample_rate, channels);
    let config = AudioSpecificConfig::lc(media).unwrap();
    StreamDesc::for_codec::<Aac>(&config, TimeBase::from_sample_rate(media.sample_rate))
}

fn ticks() -> TimeBase {
    TimeBase::new(1, 90_000).unwrap()
}

/// A picture with `size` bytes in its slice.
fn picture(stream: &Arc<StreamDesc<Video>>, pts: i64, key: bool, size: usize) -> Packet<Video> {
    let mut data = vec![0, 0, 0, 1, if key { 0x65 } else { 0x41 }, 0xb8];
    data.extend((0..size).map(|i| (i % 251) as u8 + 4));
    Packet {
        stream: stream.clone(),
        data: data.into(),
        timing: PacketTiming {
            pts: Some(pts),
            ..PacketTiming::default()
        },
        flags: PacketFlags { random_access: key },
    }
}

fn unit(stream: &Arc<StreamDesc<Audio>>, pts: i64, size: usize) -> Packet<Audio> {
    Packet {
        stream: stream.clone(),
        data: (0..size).map(|i| (i * 7) as u8).collect::<Vec<_>>().into(),
        timing: PacketTiming {
            pts: Some(pts),
            ..PacketTiming::default()
        },
        flags: PacketFlags::default(),
    }
}

/// A PES packet with its header taken apart.
#[derive(Debug)]
struct Pes {
    pid: u16,
    pts: i64,
    dts: i64,
    /// Marked as an entry point.
    entry: bool,
    data: Vec<u8>,
}

/// The stream, taken apart without our reader.
#[derive(Default)]
struct Parsed {
    units: Vec<Pes>,
    /// Where tables start, counted in units before them.
    tables: Vec<usize>,
    /// Clock values with the number of units before them.
    clocks: Vec<(i64, usize)>,
    /// Packets that carry only the clock.
    alone: usize,
    pmt: Vec<u8>,
}

fn stamp(prefix: u8, b: &[u8]) -> i64 {
    assert_eq!(b[0] >> 4, prefix);
    assert!(b[0] & b[2] & b[4] & 1 == 1, "marker bits");
    let part = |i: usize, mask: u8| i64::from(b[i] & mask);
    part(0, 14) << 29
        | part(1, 255) << 22
        | part(2, 254) << 14
        | part(3, 255) << 7
        | part(4, 254) >> 1
}

fn checksum(data: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for bit in data
        .iter()
        .flat_map(|b| (0..8).rev().map(move |i| b >> i & 1))
    {
        let carry = crc >> 31 ^ u32::from(bit);
        crc = (crc << 1) ^ (carry * 0x04c1_1db7);
    }
    crc
}

impl Parsed {
    /// Checks the syntax of each packet, all counters and all lengths.
    fn new(stream: &[u8]) -> Self {
        let (packets, []) = stream.as_chunks::<188>() else {
            panic!("a packet is not complete")
        };
        let mut out = Self::default();
        let mut counters = BTreeMap::new();
        let mut open = BTreeMap::<u16, (bool, Vec<u8>)>::new();
        for p in packets {
            assert_eq!(p[0], 0x47);
            assert_eq!(p[1] & 0xa0, 0, "damage or priority");
            assert_eq!(p[3] >> 6, 0, "scrambled");
            let pid = u16::from_be_bytes([p[1] & 31, p[2]]);
            let start = p[1] & 0x40 != 0;
            let (fields, payload) = (p[3] & 0x20 != 0, p[3] & 0x10 != 0);
            let mut at = 4;
            let mut entry = false;
            if fields {
                let length = usize::from(p[4]);
                assert!(if payload { length < 183 } else { length == 183 });
                at = 5 + length;
                let mut used = 5;
                if length > 0 {
                    used += 1;
                    entry = p[5] & 0x40 != 0;
                    assert_eq!(p[5] & !0x50, 0, "unexpected fields");
                    if p[5] & 0x10 != 0 {
                        let high = u32::from_be_bytes([p[6], p[7], p[8], p[9]]);
                        assert_eq!((p[10] & 0x7f, p[11]), (0x7e, 0));
                        let clock = i64::from(high) << 1 | i64::from(p[10] >> 7);
                        out.clocks.push((clock, out.units.len() + open.len()));
                        used += 6;
                    }
                }
                assert!(p[used..at].iter().all(|&b| b == 0xff), "padding");
            }
            let count = p[3] & 15;
            let last = counters.insert(pid, count);
            if !payload {
                assert_eq!(count, last.unwrap_or(15), "no data, no new number");
                out.alone += 1;
                continue;
            }
            assert_eq!(count, last.map_or(0, |c| (c + 1) & 15), "PID {pid}");
            if pid == 0 || pid == 0x1000 {
                assert!(start && p[at] == 0);
                let table = &p[at + 1..];
                let end = 3 + (usize::from(table[1] & 15) << 8 | usize::from(table[2]));
                assert_eq!(checksum(&table[..end]), 0);
                assert!(table[end..].iter().all(|&b| b == 0xff));
                if pid == 0 {
                    assert_eq!(table[..12], [0, 0xb0, 13, 0, 1, 0xc1, 0, 0, 0, 1, 0xf0, 0]);
                    out.tables.push(out.units.len());
                } else {
                    out.pmt = table[..end - 4].to_vec();
                }
                continue;
            }
            if start {
                assert!(!open.contains_key(&pid), "the unit before has no end");
                open.insert(pid, (entry, Vec::new()));
            }
            let unit = open.get_mut(&pid).expect("starts in the middle");
            unit.1.extend(&p[at..]);
            // A unit ends in the only packet that has to be padded, or by
            // its length. Large pictures have no length.
            let (entry, data) = unit;
            let length = usize::from(u16::from_be_bytes([data[4], data[5]]));
            if length == 0 {
                assert_eq!(pid, VIDEO);
                if data.len() < 65_542 || !fields || start {
                    continue;
                }
            } else if data.len() < length + 6 {
                continue;
            } else {
                assert_eq!(data.len(), length + 6);
            }
            assert_eq!(data[..3], [0, 0, 1]);
            assert_eq!(data[3], if pid == VIDEO { 0xe0 } else { 0xc0 });
            assert_eq!(data[6], 0x80);
            let (pts, dts, head) = match (data[7], data[8]) {
                (0x80, 5) => (stamp(2, &data[9..14]), stamp(2, &data[9..14]), 14),
                (0xc0, 10) => (stamp(3, &data[9..14]), stamp(1, &data[14..19]), 19),
                other => panic!("{other:?}"),
            };
            out.units.push(Pes {
                pid,
                pts,
                dts,
                entry: *entry,
                data: data[head..].to_vec(),
            });
            open.remove(&pid);
        }
        assert!(open.is_empty(), "a unit has no end");
        out
    }

    /// The program clock never steps back and is never later than a unit
    /// behind it.
    fn check_clock(&self) {
        let mut last = None;
        for &(clock, before) in &self.clocks {
            if let Some(last) = last {
                let step = (clock - last + WRAP) % WRAP;
                assert!((1..WRAP / 2).contains(&step), "{last} {clock}");
            }
            last = Some(clock);
            for unit in &self.units[before.min(self.units.len())..] {
                let ahead = (unit.dts - clock + WRAP) % WRAP;
                assert!(ahead < WRAP / 2, "clock {clock}, unit {}", unit.dts);
            }
        }
        assert!(last.is_some());
    }

    fn times(&self, pid: u16) -> Vec<(i64, i64)> {
        let units = self.units.iter().filter(|u| u.pid == pid);
        units.map(|u| (u.pts, u.dts)).collect()
    }
}

/// Pictures and sound as our reader sees them: time, keyframe and data.
type Read<T> = Vec<(i64, bool, T)>;

fn read(stream: &[u8]) -> (Read<Bytes>, Read<Bytes>) {
    let mut found = (Vec::new(), Vec::new());
    let mut keep = |event| match event {
        Event::Packet(sample) => match sample.packet {
            AnyPacket::Video(p) => {
                found
                    .0
                    .push((p.timing.pts.unwrap(), p.flags.random_access, p.data))
            }
            AnyPacket::Audio(p) => {
                found
                    .1
                    .push((p.timing.pts.unwrap(), p.flags.random_access, p.data))
            }
        },
        Event::Track(_) => (),
        other => panic!("{other:?}"),
    };
    let mut ts = MpegTsDemuxer::new();
    // SRT delivers seven packets at a time.
    for chunk in stream.chunks(1316) {
        ts.push(chunk, &mut keep).unwrap();
    }
    ts.finish(&mut keep).unwrap();
    found
}

/// Without delimiter and parameter sets, which the muxer may add.
fn slices(data: &[u8]) -> Vec<&[u8]> {
    let units = wmedia_h264::nal::annex_b_units(data);
    units.filter(|u| !matches!(u[0] & 31, 7..=9)).collect()
}

#[test]
fn pictures_and_sound_come_back_with_their_own_times() {
    // Not at zero, and the sound begins 137 ms before the first picture.
    let from = 1_000 * SECOND + 17;
    let video = video_stream(5, ticks());
    let audio = audio_stream(48_000, 2);
    let mut mux = MpegTsMuxer::new(Some(&video), Some(&audio)).unwrap();
    let mut stream = Vec::new();
    let mut pictures = Vec::new();
    let mut units = Vec::new();
    // 137 ms are 6576 samples.
    let first = (from - 17) * 48 / 90 - 6576;
    let sound = |n: i64| unit(&audio, first + n * 1024, 200 + n as usize * 9 % 400);
    let mut heard = 0;
    for n in 0..150 {
        // Sizes around the borders of packets, and one without a length.
        let size = if n == 60 { 70_000 } else { 130 + n as usize };
        let packet = picture(&video, from + n * 3000, n % 60 == 0, size);
        while (first + heard * 1024) * 90 / 48 < packet.timing.pts.unwrap() {
            let packet = sound(heard);
            stream.extend(mux.audio(&packet).unwrap());
            units.push(packet);
            heard += 1;
        }
        stream.extend(mux.video(&packet).unwrap());
        pictures.push(packet);
    }
    let parsed = Parsed::new(&stream);
    parsed.check_clock();
    let wanted: Vec<_> = (0..150)
        .map(|n| (from + n * 3000, from + n * 3000))
        .collect();
    assert_eq!(parsed.times(VIDEO), wanted);
    let wanted: Vec<_> = (0..heard).map(|n| (first + n * 1024) * 90 / 48).collect();
    let found: Vec<_> = parsed.times(AUDIO).into_iter().map(|t| t.0).collect();
    assert_eq!(found, wanted);
    // 137 ms between the first units of both tracks.
    assert_eq!(parsed.times(VIDEO)[0].0 - found[0], 137 * 90 + 17);
    let clocks: Vec<_> = parsed.clocks.iter().map(|c| c.0).collect();
    assert!(clocks.windows(2).all(|c| c[1] - c[0] <= SECOND / 10));

    let (seen, played) = read(&stream);
    assert_eq!(seen.len(), pictures.len());
    for (packet, (pts, key, data)) in pictures.iter().zip(&seen) {
        assert_eq!(
            (packet.timing.pts, packet.flags.random_access),
            (Some(*pts), *key)
        );
        assert_eq!(slices(&packet.data), slices(data));
    }
    assert_eq!(played.len(), units.len());
    for (packet, (pts, _, data)) in units.iter().zip(&played) {
        assert_eq!((packet.timing.pts, &packet.data), (Some(*pts), data));
    }
}

#[test]
fn each_keyframe_has_everything_that_a_new_receiver_needs() {
    let video = video_stream(5, ticks());
    let audio = audio_stream(44_100, 1);
    let mut mux = MpegTsMuxer::new(Some(&video), Some(&audio)).unwrap();
    let mut calls = Vec::new();
    for n in 0..120 {
        calls.push(
            mux.video(&picture(&video, SECOND + n * 3000, n % 60 == 0, 500))
                .unwrap(),
        );
        calls.push(mux.audio(&unit(&audio, 44_100 + n * 1470, 90)).unwrap());
    }
    let sets = &video.codec.init_data;
    for (n, call) in calls.iter().enumerate().step_by(2) {
        // PAT, PMT and then the picture with the clock.
        let key = n / 2 % 60 == 0;
        let tables = call[1..3] == [0x40, 0];
        assert_eq!(tables, (n / 2).is_multiple_of(15), "{n}");
        if !key {
            continue;
        }
        let parsed = Parsed::new_at(call);
        let [unit] = &parsed.units[..] else { panic!() };
        assert!(unit.entry);
        assert_eq!(unit.data[..6], [0, 0, 0, 1, 9, 0xf0]);
        assert_eq!(unit.data[6..][..sets.len()], sets[..]);
        // A receiver that starts here.
        let (seen, played) = read(&calls[n..].concat());
        assert_eq!((seen.len(), played.len()), (120 - n / 2, 120 - n / 2));
        assert!(seen[0].1);
    }
    // One that starts between two keyframes gets sound within half a second,
    // and pictures from the next keyframe on.
    let (seen, played) = read(&calls[20..].concat());
    assert_eq!(seen.len(), 60);
    assert!(played.len() >= 120 - 10 - 15 && played[0].0 < 44_100 + 25 * 1470 + 1470);
}

impl Parsed {
    /// Part of a stream, whose counters do not begin at zero.
    fn new_at(part: &[u8]) -> Self {
        let mut part = part.to_vec();
        let mut first = BTreeMap::new();
        for p in part.as_chunks_mut::<188>().0 {
            let start = *first.entry([p[1] & 31, p[2]]).or_insert(p[3] & 15);
            p[3] = p[3] & 0xf0 | p[3].wrapping_sub(start) & 15;
        }
        Self::new(&part)
    }
}

#[test]
fn sound_alone_carries_the_clock_and_repeats_the_tables() {
    for (rate, channels) in [
        (48_000, 2),
        (44_100, 1),
        (8_000, 1),
        (96_000, 6),
        (48_000, 8),
    ] {
        let audio = audio_stream(rate, channels);
        let mut mux = MpegTsMuxer::new(None, Some(&audio)).unwrap();
        let start = 5 * i64::from(rate);
        let packets: Vec<_> = (0..200)
            .map(|n| unit(&audio, start + n * 1024, 150))
            .collect();
        let calls: Vec<_> = packets.iter().map(|p| mux.audio(p).unwrap()).collect();
        let parsed = Parsed::new(&calls.concat());
        parsed.check_clock();
        assert_eq!(parsed.pmt[8..], [0xe1, 1, 0xf0, 0, 0x0f, 0xe1, 1, 0xf0, 0]);
        assert_eq!(parsed.clocks.len(), 200);
        assert_eq!(parsed.alone, 0);
        assert!(parsed.units.iter().all(|u| u.entry));
        // Tables come with the first unit after half a second.
        let every = (u64::from(rate) / 2).div_ceil(1024) as usize;
        let wanted: Vec<_> = (0..200).step_by(every).collect();
        assert_eq!(parsed.tables, wanted, "{rate}");
        let (seen, played) = read(&calls[1..].concat());
        assert!(seen.is_empty());
        assert_eq!(played.len(), 200 - every);
        assert_eq!(played[0].0, packets[every].timing.pts.unwrap());
        assert_eq!(played[0].2, packets[every].data);
        // The header says the same as the description.
        let stream = std::cell::RefCell::new(None);
        MpegTsDemuxer::new()
            .push(&calls.concat(), |event| {
                if let Event::Track(track) = event {
                    *stream.borrow_mut() = Some(track.stream);
                }
            })
            .unwrap();
        let Some(wmedia_core::AnyStream::Audio(found)) = stream.into_inner() else {
            panic!("no sound")
        };
        assert_eq!(found, audio);
    }
}

#[test]
fn pictures_alone_and_with_b_pictures_keep_both_times() {
    let base = TimeBase::new(1001, 30_000).unwrap();
    let video = video_stream(5, base);
    let mut mux = MpegTsMuxer::new(Some(&video), None).unwrap();
    let mut stream = Vec::new();
    let mut wanted = Vec::new();
    // Shown one and two later, as with one B picture between the others.
    for (n, delay) in [1, 2, 0, 2, 0, 2, 0].into_iter().enumerate() {
        let dts = 900 + n as i64;
        let mut packet = picture(&video, dts + delay, n == 0, 300);
        packet.timing.dts = Some(dts);
        stream.extend(mux.video(&packet).unwrap());
        wanted.push(((dts + delay) * 3003, dts * 3003));
    }
    let parsed = Parsed::new(&stream);
    parsed.check_clock();
    assert_eq!(parsed.times(VIDEO), wanted);
    assert_eq!(parsed.pmt[8..], [0xe1, 0, 0xf0, 0, 0x1b, 0xe1, 0, 0xf0, 0]);
    let seen: Vec<_> = read(&stream).0.into_iter().map(|p| p.0).collect();
    assert_eq!(seen, wanted.iter().map(|w| w.0).collect::<Vec<_>>());
}

#[test]
fn two_sources_on_one_clock_stay_comparable() {
    // A camera with a microphone, and a screen that starts 2.5 s later.
    let (video, audio) = (video_stream(5, ticks()), audio_stream(48_000, 1));
    let mut camera = MpegTsMuxer::new(Some(&video), Some(&audio)).unwrap();
    let mut screen = MpegTsMuxer::new(Some(&video), None).unwrap();
    let start = 77 * SECOND + 1;
    let mut first = camera
        .video(&picture(&video, start, true, 10))
        .unwrap()
        .to_vec();
    first.extend(camera.audio(&unit(&audio, 77 * 48_000 + 480, 10)).unwrap());
    let second = screen
        .video(&picture(&video, start + 5 * SECOND / 2, true, 10))
        .unwrap();
    let [seen, late] = [&first, &second[..]].map(|stream| read(stream).0[0].0);
    let heard = read(&first).1[0].0;
    // On the finest clock of both, 1 / 720000 s.
    assert_eq!(
        (late - seen, heard * 15 - seen * 8),
        (225_000, 480 * 15 - 8)
    );
    let (first, second) = (Parsed::new(&first), Parsed::new(&second));
    assert_eq!(second.times(VIDEO)[0].0 - first.times(VIDEO)[0].0, 225_000);
    assert_eq!(first.times(AUDIO)[0].0, 77 * SECOND + 900);
}

#[test]
fn times_wrap_without_a_break() {
    let (video, audio) = (video_stream(5, ticks()), audio_stream(48_000, 2));
    for turns in [1, 3] {
        let mut mux = MpegTsMuxer::new(Some(&video), Some(&audio)).unwrap();
        let middle = turns * WRAP;
        let mut stream = Vec::new();
        for n in -45..45 {
            let mut packet = picture(&video, middle + n * 3000 + 3000, n % 30 == 0, 200);
            packet.timing.dts = Some(middle + n * 3000);
            stream.extend(mux.video(&packet).unwrap());
            if n >= -30 {
                let pts = (middle + n * 3000) * 48 / 90;
                stream.extend(mux.audio(&unit(&audio, pts, 50)).unwrap());
            }
        }
        let parsed = Parsed::new(&stream);
        parsed.check_clock();
        let times = parsed.times(VIDEO);
        assert_eq!(times.len(), 75);
        assert!(times.iter().all(|t| t.0 < WRAP && t.1 < WRAP));
        // Shown after the wrap and decoded before it.
        assert!(times.contains(&(0, WRAP - 3000)));
        let clocks: Vec<_> = parsed.clocks.iter().map(|c| c.0).collect();
        assert!(clocks.iter().any(|&c| c > WRAP - 9000) && clocks.iter().any(|&c| c < 9000));
        // Our reader continues the count.
        let (seen, played) = read(&stream);
        assert!(seen.windows(2).all(|p| p[1].0 - p[0].0 == 3000));
        assert!(played.windows(2).all(|p| p[1].0 - p[0].0 == 1600));
        assert_eq!((seen.len(), played.len()), (75, 75));
    }
}

#[test]
fn the_clock_goes_on_while_the_picture_stands_still() {
    let (video, audio) = (video_stream(5, ticks()), audio_stream(48_000, 2));
    let mut mux = MpegTsMuxer::new(Some(&video), Some(&audio)).unwrap();
    let mut stream = mux
        .video(&picture(&video, 9 * SECOND, true, 100))
        .unwrap()
        .to_vec();
    for n in 0..240 {
        stream.extend(
            mux.audio(&unit(&audio, 9 * 48_000 + n * 1024, 300))
                .unwrap(),
        );
    }
    // It is a little late, as pictures from a slow encoder are.
    let after = 9 * SECOND + 240 * 1920 - 9000;
    stream.extend(mux.video(&picture(&video, after, false, 100)).unwrap());
    let parsed = Parsed::new(&stream);
    parsed.check_clock();
    assert!(parsed.alone > 50);
    let clocks = parsed.clocks.iter().map(|c| c.0).collect::<Vec<_>>();
    assert!(clocks.windows(2).all(|c| c[1] - c[0] <= SECOND / 10));
    assert_eq!(read(&stream).0.len(), 2);

    // Sound before the first picture has a clock and tables too.
    let mut mux = MpegTsMuxer::new(Some(&video), Some(&audio)).unwrap();
    assert!(
        mux.video(&picture(&video, SECOND, false, 9))
            .unwrap()
            .is_empty()
    );
    let sound = mux.audio(&unit(&audio, 48_000, 300)).unwrap();
    let parsed = Parsed::new(&sound);
    assert_eq!(
        (parsed.alone, parsed.units.len(), parsed.tables.len()),
        (1, 1, 1)
    );
    assert_eq!(read(&sound).1.len(), 1);
}

#[test]
fn the_picture_size_can_change_with_a_keyframe() {
    let (small, large) = (video_stream(5, ticks()), video_stream(9, ticks()));
    let mut mux = MpegTsMuxer::new(Some(&small), None).unwrap();
    let mut stream = mux
        .video(&picture(&small, SECOND, true, 99))
        .unwrap()
        .to_vec();
    assert_eq!(
        mux.video(&picture(&large, SECOND + 3000, false, 99)),
        Err(MuxError::ConfigurationChanged)
    );
    stream.extend(
        mux.video(&picture(&large, SECOND + 6000, true, 99))
            .unwrap(),
    );
    stream.extend(
        mux.video(&picture(&large, SECOND + 9000, false, 99))
            .unwrap(),
    );
    Parsed::new(&stream).check_clock();
    let sizes = std::cell::RefCell::new(Vec::new());
    let mut ts = MpegTsDemuxer::new();
    let note = |event| {
        if let Event::Packet(s) = event
            && let AnyPacket::Video(p) = s.packet
        {
            sizes.borrow_mut().push(p.stream.media.width.get());
        }
    };
    ts.push(&stream, note).unwrap();
    ts.finish(note).unwrap();
    assert_eq!(sizes.into_inner(), [80, 144, 144]);
}

#[test]
fn parameter_sets_and_delimiters_are_only_added_if_they_are_missing() {
    let video = video_stream(5, ticks());
    let sets = &video.codec.init_data[..];
    let slice = &[0, 0, 0, 1, 0x65, 0xb8, 0x11, 0x55][..];
    let delimiter = &[0, 0, 0, 1, 9, 0x10][..];
    let added = &[0, 0, 0, 1, 9, 0xf0][..];
    let info = &[0, 0, 1, 6, 5, 1, 7, 0x80][..];
    for (given, wanted) in [
        (vec![slice], vec![added, sets, slice]),
        (vec![info, slice], vec![added, sets, info, slice]),
        (vec![sets, info, slice], vec![added, sets, info, slice]),
        (vec![delimiter, slice], vec![delimiter, sets, slice]),
        (
            vec![delimiter, info, slice],
            vec![delimiter, sets, info, slice],
        ),
        (vec![delimiter, sets, slice], vec![delimiter, sets, slice]),
        // Two slices.
        (vec![sets, slice, slice], vec![added, sets, slice, slice]),
    ] {
        let mut packet = picture(&video, 0, true, 0);
        packet.data = given.concat().into();
        let mut mux = MpegTsMuxer::new(Some(&video), None).unwrap();
        let parsed = Parsed::new(&mux.video(&packet).unwrap());
        assert_eq!(parsed.units[0].data, wanted.concat());
        // Other pictures get no parameter sets.
        packet.flags.random_access = false;
        packet.timing.pts = Some(3000);
        packet.data = slice.to_vec().into();
        let next = Parsed::new_at(&mux.video(&packet).unwrap());
        assert_eq!(next.units[0].data, [added, slice].concat());
        assert!(!next.units[0].entry);
    }
}

#[test]
fn every_size_of_a_unit_fits() {
    let (video, audio) = (video_stream(5, ticks()), audio_stream(48_000, 2));
    let mut mux = MpegTsMuxer::new(Some(&video), Some(&audio)).unwrap();
    let mut stream = Vec::new();
    for size in 1..600 {
        let time = size as i64;
        let key = size % 7 == 1;
        stream.extend(mux.video(&picture(&video, time * 3000, key, size)).unwrap());
        stream.extend(mux.audio(&unit(&audio, time * 1600, size)).unwrap());
    }
    // Around the largest length that the header can hold.
    for size in 65_505..65_535 {
        let time = size as i64;
        stream.extend(
            mux.video(&picture(&video, time * 3000, false, size))
                .unwrap(),
        );
    }
    let parsed = Parsed::new(&stream);
    let sizes: Vec<_> = parsed.units.iter().filter(|u| u.pid == AUDIO).collect();
    assert!(
        sizes
            .iter()
            .enumerate()
            .all(|(i, u)| u.data.len() == i + 1 + 7)
    );
    let (seen, played) = read(&stream);
    assert_eq!((seen.len(), played.len()), (599 + 30, 599));
}

#[test]
fn a_rejected_packet_changes_nothing() {
    let (video, audio) = (video_stream(5, ticks()), audio_stream(48_000, 2));
    let both = || MpegTsMuxer::new(Some(&video), Some(&audio)).unwrap();
    let (mut mux, mut other) = (both(), both());
    let first = (picture(&video, SECOND, true, 50), unit(&audio, 48_000, 50));
    for mux in [&mut mux, &mut other] {
        mux.video(&first.0).unwrap();
        mux.audio(&first.1).unwrap();
    }
    let next = picture(&video, SECOND + 3000, false, 50);
    let change = |edit: fn(&mut Packet<Video>)| {
        let mut packet = next.clone();
        edit(&mut packet);
        packet
    };
    for (packet, error) in [
        (change(|p| p.timing.pts = None), MuxError::Timestamp),
        (change(|p| p.timing.pts = Some(SECOND)), MuxError::Timestamp),
        (
            change(|p| p.timing.dts = Some(SECOND + 3001)),
            MuxError::Timestamp,
        ),
        (
            change(|p| p.timing.pts = Some(i64::MAX)),
            MuxError::Timestamp,
        ),
        (change(|p| p.data = Bytes::new()), MuxError::Unsupported),
        // Length-prefixed, without a slice, and with data before it.
        (
            change(|p| p.data = vec![0, 0, 0, 2, 0x41, 1].into()),
            MuxError::Unsupported,
        ),
        (
            change(|p| p.data = vec![0, 0, 1, 9, 0xf0].into()),
            MuxError::Unsupported,
        ),
        (
            change(|p| p.data = vec![0, 0, 1, 0x41].into()),
            MuxError::Unsupported,
        ),
        (
            change(|p| p.data = vec![7, 0, 0, 1, 0x41, 1].into()),
            MuxError::Unsupported,
        ),
    ] {
        if packet.timing.pts == Some(i64::MAX) {
            let mut packet = packet;
            packet.timing.dts = Some(SECOND + 3000);
            assert_eq!(mux.video(&packet), Err(error));
        } else {
            assert_eq!(mux.video(&packet), Err(error), "{packet:?}");
        }
    }
    let mut late = unit(&audio, 48_000 + 1024, 50);
    late.timing.dts = Some(48_000);
    assert_eq!(mux.audio(&late), Err(MuxError::Timestamp));
    assert_eq!(mux.audio(&first.1), Err(MuxError::Timestamp));
    assert_eq!(
        mux.audio(&unit(&audio, 60_000, 0)),
        Err(MuxError::Unsupported)
    );
    assert_eq!(mux.audio(&unit(&audio, 60_000, 8185)), Err(MuxError::Limit));
    let mono = audio_stream(48_000, 1);
    assert_eq!(
        mux.audio(&unit(&mono, 60_000, 9)),
        Err(MuxError::ConfigurationChanged)
    );
    assert_eq!(mux.video(&next), other.video(&next));
    // The largest frame.
    let last = unit(&audio, 60_000, 8184);
    assert_eq!(mux.audio(&last), other.audio(&last));

    let mut start = both();
    assert_eq!(
        start.video(&picture(&video, -1, true, 9)),
        Err(MuxError::Timestamp)
    );
    assert_eq!(
        start.audio(&unit(&audio, -1024, 9)),
        Err(MuxError::Timestamp)
    );
    assert_eq!(start.audio(&first.1), both().audio(&first.1));
}

#[test]
fn only_describable_streams_are_taken() {
    let (video, audio) = (video_stream(5, ticks()), audio_stream(48_000, 2));
    let refuse = |video: Option<StreamDesc<Video>>, audio: Option<StreamDesc<Audio>>| {
        let (video, audio) = (video.map(Arc::new), audio.map(Arc::new));
        let mux = MpegTsMuxer::new(video.as_ref(), audio.as_ref());
        assert_eq!(mux.err(), Some(MuxError::Unsupported));
    };
    refuse(None, None);
    let mut changed = (*video).clone();
    changed.codec.framing = FramingId("h264/length-prefixed");
    refuse(Some(changed), None);
    for sets in [&[][..], &[0, 0, 1, 0x67, 1], &[1, 2, 3]] {
        let mut changed = (*video).clone();
        changed.codec.init_data = sets.to_vec().into();
        refuse(Some(changed), Some((*audio).clone()));
    }
    // HE-AAC, AAC Main, 960 samples and a rate that ADTS has no number for.
    for config in [&[0x2b, 0x11, 0x88, 0][..], &[0x09, 0x90], &[0x11, 0x94]] {
        let config = AudioSpecificConfig::read(config).unwrap();
        refuse(
            None,
            Some((*StreamDesc::for_codec::<Aac>(&config, ticks())).clone()),
        );
    }
    refuse(None, Some((*audio_stream(47_999, 2)).clone()));

    let mut mux = MpegTsMuxer::new(Some(&video), None).unwrap();
    assert_eq!(mux.audio(&unit(&audio, 0, 9)), Err(MuxError::Container));
    let mut mux = MpegTsMuxer::new(None, Some(&audio)).unwrap();
    assert_eq!(
        mux.video(&picture(&video, 0, true, 9)),
        Err(MuxError::Container)
    );
}

/// Two seconds of pictures with a keyframe each second, and of sound. Both
/// begin at `start` in ticks of 90 kHz.
fn encoded(start: i64) -> (Vec<Packet<Video>>, Vec<Packet<Audio>>) {
    let size = Video::new(48, 48).unwrap();
    let base = TimeBase::new(1, 30).unwrap();
    let config = H264Config {
        keyframe_interval: Some(30),
        ..H264Config::basic(RateControl::Cqp(30))
    };
    let mut encoder = H264Encoder::new(config, size, base, ticks()).unwrap();
    let mut pool = FramePool::new(size, 4).unwrap();
    let mut pictures = Vec::new();
    for n in 0..60 {
        let mut frame = pool.try_acquire().unwrap();
        for (i, v) in frame.plane_mut(0).unwrap().0.iter_mut().enumerate() {
            *v = (i % 48 * 3 + n) as u8;
        }
        let mut frame = frame.freeze();
        frame.pts = Some(Timestamp {
            ticks: start + n as i64 * 3000,
            time_base: ticks(),
        });
        encoder.send(frame).unwrap();
        while let Output::Ready(packet) = encoder.receive().unwrap() {
            pictures.push(packet);
        }
    }
    let media = sound(48_000, 2);
    let mut encoder = AacEncoder::new(media, 128_000).unwrap();
    let pcm: Vec<_> = (0..2 * 96_000)
        .map(|i| (i as f32 / 20.).sin() / 3.)
        .collect();
    let mut block = PcmBlock::from_interleaved(media, &pcm).unwrap();
    block.pts = Some(Timestamp {
        ticks: start * 48 / 90,
        time_base: encoder.stream().time_base,
    });
    encoder.send(block).unwrap();
    encoder.finish().unwrap();
    let mut units = Vec::new();
    while let Output::Ready(packet) = encoder.receive().unwrap() {
        units.push(packet);
    }
    assert_eq!(pictures.len(), 60);
    (pictures, units)
}

/// Run a tool with the stream as its input. Any message is a failure.
fn tool(name: &str, args: &str, stream: &[u8]) -> String {
    let mut child = Command::new(name)
        .args(args.split_ascii_whitespace())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let output = std::thread::scope(|s| {
        s.spawn(move || input.write_all(stream).unwrap());
        child.wait_with_output().unwrap()
    });
    let message = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success() && message.is_empty(), "{message}");
    String::from_utf8(output.stdout).unwrap()
}

/// Presentation times of pictures and sound as FFmpeg reads them. A `level` of
/// quiet hides that pictures before the first keyframe cannot be decoded.
fn probe(stream: &[u8], level: &str) -> [Vec<i64>; 2] {
    let args = "-f mpegts -show_entries packet=codec_type,pts -of csv=p=0 -i pipe:0";
    let mut found = [Vec::new(), Vec::new()];
    for line in tool("ffprobe", &format!("-v {level} {args}"), stream).lines() {
        let mut fields = line.split(',');
        let track = usize::from(fields.next() == Some("audio"));
        found[track].push(fields.next().unwrap().parse().unwrap());
    }
    found
}

fn decodes(stream: &[u8]) {
    tool(
        "ffmpeg",
        "-v error -xerror -f mpegts -i pipe:0 -f null -",
        stream,
    );
}

#[test]
#[ignore = "requires ffmpeg and ffprobe"]
fn ffmpeg_reads_and_decodes_the_same() {
    for start in [10 * SECOND, 5 * WRAP / 4, WRAP - SECOND] {
        let (pictures, units) = encoded(start);
        let mut both = MpegTsMuxer::new(Some(&pictures[0].stream), Some(&units[0].stream)).unwrap();
        let mut video = MpegTsMuxer::new(Some(&pictures[0].stream), None).unwrap();
        let mut audio = MpegTsMuxer::new(None, Some(&units[0].stream)).unwrap();
        let mut calls = Vec::new();
        let mut alone = [Vec::new(), Vec::new()];
        let mut waiting = units.iter().peekable();
        let mut before = Vec::new();
        for (n, picture) in pictures.iter().enumerate() {
            let now = picture.timing.pts.unwrap();
            while let Some(unit) = waiting.next_if(|u| u.timing.pts.unwrap() * 90 / 48 <= now) {
                calls.push(both.audio(unit).unwrap());
                alone[1].extend(audio.audio(unit).unwrap());
            }
            // Someone joins right before the second keyframe, or shortly after the first.
            if n == 30 || n == 5 {
                before.push(calls.len());
            }
            calls.push(both.video(picture).unwrap());
            alone[0].extend(video.video(picture).unwrap());
        }
        let stream = calls.concat();
        Parsed::new(&stream).check_clock();
        let wanted: Vec<_> = pictures.iter().map(|p| p.timing.pts.unwrap()).collect();
        let sound = units.len() - waiting.count();
        let heard: Vec<_> = units[..sound]
            .iter()
            .map(|p| (p.timing.pts.unwrap() * 15 + 4) / 8)
            .collect();
        // FFmpeg moves a stream that wraps by one turn, and all of it alike.
        let turn = |found: &[Vec<i64>; 2]| {
            let all = found[0].first().or(found[1].first()).unwrap();
            let first = if found[0].is_empty() {
                heard[0]
            } else {
                wanted[0]
            };
            assert_eq!((first - all) % WRAP, 0, "{first} {all}");
            first - all
        };
        let moved = |times: &[i64], turn: i64| times.iter().map(|t| t - turn).collect::<Vec<_>>();
        for (stream, expected) in [
            (&stream, [&wanted[..], &heard]),
            (&alone[0], [&wanted, &[]]),
            (&alone[1], [&[], &heard]),
        ] {
            let found = probe(stream, "error");
            let turn = turn(&found);
            assert_eq!(found, expected.map(|times| moved(times, turn)));
            decodes(stream);
        }
        for (n, &join) in before.iter().enumerate() {
            let part = calls[join..].concat();
            let found = probe(&part, if n == 1 { "error" } else { "quiet" });
            assert!(found[1].len() > 30);
            // Reading starts anywhere, decoding at a keyframe.
            if n == 1 {
                assert_eq!(found[0].len(), 30);
                decodes(&part);
            }
        }
    }
}
