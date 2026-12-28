//! Transport streams made here, for what FFmpeg does not write.
use super::*;
use wmedia_core::Codec;

const VIDEO: u16 = 256;
const AUDIO: u16 = 257;
const FRAME: i64 = 3600;
const GOP: i64 = 50;

#[derive(Default)]
struct Writer {
    data: Vec<u8>,
    counters: BTreeMap<u16, u8>,
}

impl Writer {
    fn packets(&mut self, pid: u16, mut payload: &[u8]) {
        let counter = self.counters.entry(pid).or_default();
        let mut start = 0x40;
        while !payload.is_empty() {
            let (part, rest) = payload.split_at(payload.len().min(184));
            let [high, low] = pid.to_be_bytes();
            let mut frame = [0xff; 188];
            frame[..4].copy_from_slice(&[0x47, high | start, low, 0x10 | *counter]);
            if part.len() < 184 {
                frame[3] |= 0x20;
                frame[4] = (183 - part.len()) as u8;
                frame[5] = 0;
            }
            frame[188 - part.len()..].copy_from_slice(part);
            self.data.extend(frame);
            *counter = (*counter + 1) & 15;
            (payload, start) = (rest, 0);
        }
    }

    fn section(&mut self, pid: u16, tag: u8, id: u16, body: &[u8]) {
        let mut data = vec![tag, 0xb0, (9 + body.len()) as u8];
        data.extend(id.to_be_bytes());
        data.extend([0xc1, 0, 0]);
        data.extend(body);
        let mut crc = u32::MAX;
        for &b in &data {
            for bit in (0..8).rev() {
                let carry = (crc >> 31) ^ u32::from((b >> bit) & 1);
                crc = (crc << 1) ^ (carry * 0x04c11db7);
            }
        }
        data.extend(crc.to_be_bytes());
        data.insert(0, 0);
        self.packets(pid, &data);
    }

    fn pes(&mut self, pid: u16, pts: i64, dts: i64, payload: &[u8]) {
        let stamp = |prefix: u8, time: i64| {
            let time = time as u64;
            [
                prefix << 4 | ((time >> 29) as u8 & 14) | 1,
                (time >> 22) as u8,
                (time >> 14) as u8 | 1,
                (time >> 7) as u8,
                (time << 1) as u8 | 1,
            ]
        };
        let video = pid == VIDEO;
        let length = if video { 0 } else { payload.len() as u16 + 13 };
        let mut data = vec![0, 0, 1, if video { 0xe0 } else { 0xc0 }];
        data.extend(length.to_be_bytes());
        data.extend([0x80, 0xc0, 10]);
        data.extend(stamp(3, pts));
        data.extend(stamp(1, dts));
        data.extend(payload);
        self.packets(pid, &data);
    }
}

struct Options {
    /// Of the clock, in ticks of 90 kHz.
    start: i64,
    /// Milliseconds that sound is late in the file. It can be negative.
    late: i64,
    pictures: bool,
    /// Parameter sets come only once.
    once: bool,
    /// The time of sound is in whole milliseconds.
    rounded: bool,
    /// Milliseconds without sound after 6 seconds.
    gap: i64,
    /// The sound has one channel from this unit on.
    mono: i64,
}

const PLAIN: Options = Options {
    start: 90_000,
    late: 0,
    pictures: true,
    once: false,
    rounded: false,
    gap: 0,
    mono: i64::MAX,
};

/// Twelve seconds of large pictures and of sound.
fn file(options: Options) -> Vec<u8> {
    let mut out = Writer::default();
    let config = ParameterSets::new(Sps::default(), Pps::default()).unwrap();
    let (_, _, sets) = H264::describe(&config);
    let count = 300;
    let mut unit = 0;
    for i in 0..count {
        if i % 10 == 0 {
            out.section(0, 0, 1, &[0, 3, 0xe0, 40]);
            let mut map = vec![0xe1, 0, 0xf0, 0];
            if options.pictures {
                map.extend([0x1b, 0xe1, 0, 0xf0, 0]);
            }
            // With a language, and a second track of unknown contents.
            map.extend([0x0f, 0xe1, 1, 0xf0, 6, 0x0a, 4]);
            map.extend(b"zho\0");
            map.extend([0x81, 0xe1, 2, 0xf0, 0]);
            out.section(40, 2, 3, &map);
        }
        let dts = options.start + i * FRAME;
        if options.pictures {
            let key = i % GOP == 0;
            let mut data = vec![0, 0, 0, 1, 9, 0xf0];
            if key && !(options.once && i > 0) {
                data.extend_from_slice(&sets);
            }
            let kind = if key { 0x65 } else { 0x41 };
            data.extend([
                0,
                0,
                1,
                kind,
                0xb8,
                1 + (i % 200) as u8,
                1 + (i / 200) as u8,
            ]);
            data.resize(data.len() + 6000, 0x55);
            // Every other picture is a B picture.
            let order = 1 + 2 * (i % 2);
            out.pes(VIDEO, dts + order * FRAME, dts, &data);
        }
        while unit * 1920 / 90 <= i * FRAME / 90 - options.late && unit * 1920 < count * FRAME {
            let channels = if unit < options.mono { 0x80 } else { 0x40 };
            let head = [0xff, 0xf1, 0x4c, channels, 1, 0x7f, 0xfc];
            let body = [unit as u8, (unit >> 8) as u8, 1, 2];
            let mut time = unit * 1920;
            if time >= 540_000 {
                time += options.gap * 90;
            }
            if options.rounded {
                time = (time + 45) / 90 * 90;
            }
            let time = options.start + time;
            out.pes(AUDIO, time, time, &[&head[..], &body].concat());
            unit += 1;
        }
    }
    out.data
}

#[test]
fn sound_can_be_early_or_late_in_the_file() {
    for late in [-400, 0, 700] {
        let data = file(Options { late, ..PLAIN });
        let (info, all) = check(&data.into(), MediaReader::new, AAC);
        assert_eq!(all[&256].len(), 300);
        assert_eq!(info.duration.unwrap().precision, Precision::Estimated);
        let kinds: Vec<_> = info.tracks.iter().map(|t| (t.id, t.kind)).collect();
        let wanted = [
            (256, TrackKind::Video),
            (257, TrackKind::Audio),
            (258, TrackKind::Audio),
        ];
        assert_eq!(kinds, wanted);
        assert_eq!(info.tracks[1].language.as_deref(), Some("zho"));
        let unknown = &info.tracks[2].description;
        assert!(matches!(unknown, Description::Unsupported(_)));
    }
}

#[test]
fn other_forms_of_a_stream_seek_as_well() {
    let start = (1 << 33) - 5 * 90_000;
    for options in [
        Options { start, ..PLAIN },
        Options {
            once: true,
            ..PLAIN
        },
        Options {
            pictures: false,
            ..PLAIN
        },
    ] {
        check(&file(options).into(), MediaReader::new, AAC);
    }
    // It begins in the middle of a packet.
    let data = Bytes::from(file(PLAIN)).slice(100..);
    let mut reader = MediaReader::new(data.len() as u64);
    assert_eq!(Source::new(&data).open(&mut reader).format, Format::MpegTs);
}

/// Few reads tell the duration and find a place.
#[test]
fn only_a_small_part_of_the_file_is_read() {
    let data = Bytes::from(file(PLAIN));
    let mut source = Source::new(&data);
    let mut reader = MediaReader::new(data.len() as u64);
    source.open(&mut reader);
    assert!(source.reads.len() <= 4, "{:?}", source.reads);
    reader.seek(at_ms(9000)).unwrap();
    source.reads.clear();
    while !matches!(source.next(&mut reader), Ok(Some(Event::Packet(_)))) {}
    assert!(source.reads.len() <= 20, "{:?}", source.reads);
}

#[test]
fn the_info_describes_the_start_of_the_file() {
    // The change is in the first read.
    let data = file(Options {
        pictures: false,
        mono: 20,
        ..PLAIN
    });
    let (info, _) = check(&data.into(), MediaReader::new, AAC);
    let AnyStream::Audio(stream) = &info.tracks[0].track().unwrap().stream else {
        panic!("no sound");
    };
    assert_eq!(stream.media.channels.get(), 2);
}

#[test]
fn a_clock_that_jumps_back_gives_no_duration() {
    let first = file(Options {
        start: 90_000 * 1000,
        ..PLAIN
    });
    let data = Bytes::from([first, file(PLAIN)].concat());
    let mut source = Source::new(&data);
    let mut reader = MediaReader::new(data.len() as u64);
    let info = source.open(&mut reader);
    assert_eq!((info.seek, info.duration), (SeekState::Unsupported, None));
    assert!(reader.seek(at_ms(1_005_000)).is_err());
    // It can still be read and looped.
    let mut count = 0;
    for _ in 0..2 {
        while let Some(event) = source.next(&mut reader).unwrap() {
            count += u32::from(matches!(event, Event::Packet(s) if s.track == 256));
        }
        reader.seek(info.start.unwrap()).unwrap();
    }
    assert!((1190..=1200).contains(&count), "{count}");
}

#[test]
fn damaged_and_cut_streams_end_a_seek_in_every_case() {
    let good = file(PLAIN);
    let mut seed = 1u32;
    let mut random = move |n: usize| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as usize % n
    };
    for round in 0..60 {
        let mut data = good.clone();
        for _ in 0..round * 3 {
            let at = random(data.len());
            data[at] ^= 0x55;
        }
        let from = random(data.len() / 4);
        data.drain(from..from + random(1000));
        data.truncate(data.len() - random(data.len() / 2));
        let data = Bytes::from(data);
        let mut source = Source::new(&data);
        let mut reader = MediaReader::new(data.len() as u64);
        if !matches!(source.next(&mut reader), Ok(Some(Event::Info))) {
            continue;
        }
        for ms in [3000, 7000] {
            if reader.seek(at_ms(ms)).is_err() {
                continue;
            }
            while let Ok(Some(_)) = source.next(&mut reader) {}
            assert!(source.reads.len() < 200, "{round}: {:?}", source.reads);
            source.reads.clear();
        }
    }
}

#[test]
fn whole_milliseconds_are_put_back_on_the_sample_clock() {
    for gap in [0, 100, 107] {
        let data = file(Options {
            rounded: true,
            gap,
            ..PLAIN
        });
        let (_, all) = check(&data.into(), MediaReader::new, AAC);
        let sound = &all[&u32::from(AUDIO)];
        let times: Vec<_> = sound.iter().map(|u| u.timing.pts.unwrap()).collect();
        let gaps = times.windows(2).filter(|t| t[1] - t[0] != 1024).count();
        assert_eq!((times[0], gaps), (48_000, usize::from(gap > 0)));
    }
    // A gap that does not fit the clock of the first unit keeps its length.
    let data = file(Options { gap: 110, ..PLAIN });
    let (_, all) = check(&data.into(), MediaReader::new, AAC);
    let sound = &all[&u32::from(AUDIO)];
    let times: Vec<_> = sound.iter().map(|u| u.timing.pts.unwrap()).collect();
    let steps = times.windows(2).map(|t| t[1] - t[0]);
    let gaps: Vec<_> = steps.filter(|&step| step != 1024).collect();
    assert_eq!(gaps, [1024 + 110 * 48]);
}
