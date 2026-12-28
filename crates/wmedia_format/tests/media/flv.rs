//! FLV from [Recording] and tags made here, for what FFmpeg does not write.
use super::*;
use wmedia_format::{AudioTrack, Container, Recording};

fn tag(kind: u8, time: i64, body: &[u8]) -> Vec<u8> {
    let len = (body.len() as u32).to_be_bytes();
    let [high, a, b, c] = (time as u32).to_be_bytes();
    let head = [kind, len[1], len[2], len[3], a, b, c, high, 0, 0, 0];
    let size = (body.len() as u32 + 11).to_be_bytes();
    [&head[..], body, &size].concat()
}

const FRAME: i64 = 40;
const COUNT: i64 = 250;
const GOP: i64 = 50;

fn name(text: &str) -> Vec<u8> {
    [&(text.len() as u16).to_be_bytes(), text.as_bytes()].concat()
}

fn number(value: f64) -> Vec<u8> {
    [&[0][..], &value.to_be_bytes()].concat()
}

struct Options {
    start: i64,
    table: bool,
    /// Change the sound to one channel here.
    change: Option<i64>,
    pictures: bool,
    sound: bool,
    /// Tags at the end say that the tracks are over.
    ended: bool,
    /// Bytes to add to each picture.
    fill: usize,
}

const PLAIN: Options = Options {
    start: 0,
    table: false,
    change: None,
    pictures: true,
    sound: true,
    ended: false,
    fill: 0,
};

/// Ten seconds of VP8 in enhanced tags and AAC. The table is at the start.
fn file(options: Options) -> Vec<u8> {
    let table = |entries: &[(f64, f64)]| {
        let list = |values: Vec<f64>| {
            let count = (values.len() as u32).to_be_bytes();
            let values: Vec<_> = values.into_iter().flat_map(number).collect();
            [&[10][..], &count, &values].concat()
        };
        let body = [
            vec![2],
            name("onMetaData"),
            vec![8, 0, 0, 0, 3],
            name("framerate"),
            number(23.976),
            name("comment"),
            [&[2][..], &name("ab")].concat(),
            name("keyframes"),
            vec![3],
            name("times"),
            list(entries.iter().map(|e| e.0).collect()),
            name("filepositions"),
            list(entries.iter().map(|e| e.1).collect()),
            vec![0, 0, 9, 0, 0, 9],
        ];
        tag(18, 0, &body.concat())
    };
    let keys = (COUNT / GOP) as usize;
    let head = if options.table {
        table(&vec![(0.0, 0.0); keys]).len()
    } else {
        0
    };
    let flags = u8::from(options.pictures) | u8::from(options.sound) << 2;
    let mut out = vec![b'F', b'L', b'V', 1, flags, 0, 0, 0, 9, 0, 0, 0, 0];
    let first = out.len();
    let mut media = Vec::new();
    let mut entries = Vec::new();
    if options.sound {
        // FFmpeg begins with an empty configuration if it does not know it yet.
        media.extend(tag(8, 0, &[0xaf, 0]));
        media.extend(tag(8, 0, &[0xaf, 0, 0x11, 0x90]));
    }
    let mut unit = 0;
    for i in 0..COUNT {
        let time = options.start + i * FRAME;
        if options.pictures {
            let key = i % GOP == 0;
            if key {
                let at = (first + head + media.len()) as f64;
                entries.push((time as f64 / 1000.0, at));
            }
            // The start of a VP8 frame has its size.
            let mut body = vec![if key { 0x91 } else { 0xa1 }];
            body.extend(b"vp08");
            body.extend([
                if key { 0x10 } else { 0x11 },
                0,
                0,
                0x9d,
                1,
                0x2a,
                64,
                0,
                48,
                0,
            ]);
            body.extend([i as u8, (i >> 8) as u8].repeat(60));
            body.resize(body.len() + options.fill, 1);
            media.extend(tag(9, time, &body));
        }
        if options.change == Some(i) {
            media.extend(tag(8, time, &[0xaf, 0, 0x11, 0x88]));
        }
        while options.sound && unit * 1024 / 48 <= i * FRAME {
            let body = [0xaf, 1, unit as u8, (unit >> 8) as u8, 7];
            media.extend(tag(8, options.start + unit * 1024 / 48, &body));
            unit += 1;
        }
    }
    if options.pictures {
        // The start of VP8, which has no configuration.
        let start = tag(9, 0, b"\x90vp08");
        for entry in &mut entries {
            entry.1 += start.len() as f64;
        }
        media.splice(0..0, start);
    }
    if options.ended {
        let time = options.start + COUNT * FRAME;
        for (kind, body) in [(9, b"\x92vp08"), (8, b"\x92mp4a")] {
            media.extend(tag(kind, time, body));
        }
    }
    if options.table {
        out.extend(table(&entries));
    }
    out.extend(media);
    out
}

#[test]
fn a_recording_is_read_after_a_scan() {
    let mut mux = Recording::new(Container::Flv);
    let id = mux.add_audio(AudioTrack::new(sound_stream())).unwrap();
    let mut data = Vec::new();
    let units = sound(576, 468);
    let mut next = units.iter().peekable();
    for p in &pictures(0, 600, 120) {
        data.extend_from_slice(&mux.video(p).unwrap());
        let now = p.timing.dts.unwrap() * 800;
        while let Some(s) = next.next_if(|s| s.timing.pts.unwrap() <= now) {
            data.extend_from_slice(&mux.audio(id, s).unwrap().into_bytes());
        }
    }
    data.extend_from_slice(&mux.finish().unwrap().data);
    let data = Bytes::from(data);
    let info = Source::new(&data).open(&mut MediaReader::new(data.len() as u64));
    assert_eq!(info.seek, SeekState::NeedsScan);
    assert_eq!(info.duration.unwrap().precision, Precision::Estimated);
    let (scanned, all) = check(&data, MediaReader::new, AAC);
    assert_eq!(all[&1].len(), 600);
    assert_eq!(scanned.duration.unwrap().precision, Precision::Exact);
    let lengths = [&info, &scanned].map(|i| i.duration.unwrap().duration());
    assert_eq!(lengths[0], lengths[1]);
    assert!(
        (10.0..10.06).contains(&lengths[0].as_secs_f64()),
        "{lengths:?}"
    );
}

#[test]
fn a_table_replaces_the_scan_if_it_is_right() {
    let scanned = file(PLAIN);
    let (_, wanted) = check(&scanned.into(), MediaReader::new, AAC);
    let data = file(Options {
        table: true,
        ..PLAIN
    });
    let bytes = Bytes::from(data.clone());
    let info = Source::new(&bytes).open(&mut MediaReader::new(data.len() as u64));
    assert_eq!(info.seek, SeekState::Ready);
    assert_eq!(info.tracks[0].frame_rate, Some((24000, 1001)));
    let (_, units) = check(&bytes, MediaReader::new, AAC);
    assert!(units == wanted);
    // Someone has added a tag without changing the table.
    let mut moved = data.clone();
    let end = 13 + 11 + u32::from_be_bytes([0, data[14], data[15], data[16]]) as usize + 4;
    moved.splice(end..end, tag(18, 0, &[5; 20]));
    let moved = Bytes::from(moved);
    let info = Source::new(&moved).open(&mut MediaReader::new(moved.len() as u64));
    assert_eq!(info.seek, SeekState::NeedsScan);
    // Damage in the table gives an error or the right packets.
    for at in 13..end {
        let mut data = data.clone();
        data[at] ^= 0x55;
        let data = Bytes::from(data);
        let mut reader = MediaReader::new(data.len() as u64);
        let mut source = Source::new(&data);
        if !matches!(source.next(&mut reader), Ok(Some(Event::Info))) {
            continue;
        }
        if reader.seek(at_ms(5000)).is_ok() {
            while let Ok(Some(event)) = source.next(&mut reader) {
                if let Event::Packet(s) = event {
                    let unit = Unit::new(s.track, s.packet);
                    assert!(wanted[&s.track].iter().any(|u| u.data == unit.data));
                }
            }
        }
    }
}

#[test]
fn the_clock_goes_on_when_its_32_bits_overflow() {
    let start = (1 << 32) - 4000;
    let data: Bytes = file(Options { start, ..PLAIN }).into();
    let info = Source::new(&data).open(&mut MediaReader::new(data.len() as u64));
    let (scanned, _) = check(&data, MediaReader::new, AAC);
    for info in [info, scanned] {
        assert_eq!(info.start.unwrap().ticks, start * 1_000_000);
        let length = info.duration.unwrap().duration().as_millis();
        assert!((10_000..10_030).contains(&length), "{length}");
    }
}

#[test]
fn a_seek_uses_the_configuration_of_its_place() {
    let data: Bytes = file(Options {
        change: Some(120),
        ..PLAIN
    })
    .into();
    let mut reader = MediaReader::new(data.len() as u64);
    let mut source = Source::new(&data);
    source.open(&mut reader);
    reader.scan().unwrap();
    source.open(&mut reader);
    for (ms, channels) in [(8000, 1), (3000, 2), (6100, 1), (0, 2)] {
        reader.seek(at_ms(ms)).unwrap();
        let sound = std::iter::from_fn(|| source.next(&mut reader).unwrap());
        let mut sound = sound.filter_map(|e| match e {
            Event::Packet(s) => match s.packet {
                AnyPacket::Audio(p) => Some(p),
                _ => None,
            },
            _ => None,
        });
        let first = sound.next().unwrap();
        assert_eq!(first.stream.media.channels.get(), channels, "{ms}");
        // The change on the way is announced, too.
        assert_eq!(sound.last().unwrap().stream.media.channels.get(), 1);
    }
}

/// The whole file is in the first read, or only its start.
#[test]
fn the_end_of_a_track_does_not_hide_it() {
    for fill in [0, 5000] {
        for (pictures, sound) in [(true, true), (true, false), (false, true)] {
            for table in [false, true] {
                let options = Options {
                    pictures,
                    sound,
                    table: table && pictures,
                    ended: true,
                    fill,
                    ..PLAIN
                };
                let table = options.table;
                let data = file(options).into();
                let info = Source::new(&data).open(&mut MediaReader::new(Bytes::len(&data) as u64));
                assert_eq!(info.seek == SeekState::Ready, table);
                assert!(info.tracks.iter().all(|t| t.track().is_some()));
                let (_, all) = check(&data, MediaReader::new, AAC);
                assert_eq!(all.len(), info.tracks.len());
            }
        }
    }
}

/// A table makes a scan unnecessary, but not what was read on the way.
#[test]
fn a_change_that_was_read_is_known_with_a_table() {
    let channels = |stream: &AnyStream| match stream {
        AnyStream::Audio(stream) => stream.media.channels.get(),
        _ => panic!("no sound"),
    };
    for fill in [0, 5000] {
        let data: Bytes = file(Options {
            table: true,
            change: Some(120),
            ended: true,
            fill,
            ..PLAIN
        })
        .into();
        let mut reader = MediaReader::new(data.len() as u64);
        let mut source = Source::new(&data);
        // The start of the file is described, not the end of what was read.
        let info = source.open(&mut reader);
        assert_eq!(info.seek, SeekState::Ready);
        assert_eq!(channels(&info.tracks[1].track().unwrap().stream), 2);
        if fill > 0 {
            // The change is not in the first read.
            source.rest(&mut reader);
        }
        for (ms, wanted) in [(8000, 1), (3000, 2), (6100, 1), (0, 2)] {
            reader.seek(at_ms(ms)).unwrap();
            let first = loop {
                match source.next(&mut reader).unwrap().unwrap() {
                    Event::Packet(s) if s.track == 2 => break s,
                    _ => {}
                }
            };
            let AnyPacket::Audio(first) = first.packet else {
                panic!("no sound");
            };
            assert_eq!(first.stream.media.channels.get(), wanted, "{ms}");
        }
    }
}

/// The description at the start and the picture are never in one read.
#[test]
fn a_seek_in_a_large_file_reads_two_places() {
    for table in [true, false] {
        let options = Options {
            table,
            change: Some(120),
            fill: 5000,
            ..PLAIN
        };
        let data = file(options).into();
        let mut reader = MediaReader::new(Bytes::len(&data) as u64);
        let mut source = Source::new(&data);
        let mut info = source.open(&mut reader);
        if !table {
            reader.scan().unwrap();
            info = source.open(&mut reader);
        }
        assert_eq!(info.seek, SeekState::Ready);
        for ms in [9000, 3000, 7000] {
            reader.seek(at_ms(ms)).unwrap();
            source.reads.clear();
            let units = by_track(source.rest(&mut reader));
            assert_eq!(units[&1][0].pts, ms / 2000 * 2000 * 1_000_000);
        }
    }
}

#[test]
fn sound_alone_has_places_to_seek_to() {
    let data = file(Options {
        pictures: false,
        ..PLAIN
    });
    let (info, all) = check(&data.into(), MediaReader::new, AAC);
    assert_eq!((info.tracks.len(), all.len()), (1, 1));
}

/// A recording that stopped at any byte plays and seeks up to there.
#[test]
fn an_interrupted_recording_is_scanned_up_to_its_end() {
    let whole = Bytes::from(file(PLAIN));
    let step = whole.len() / 40;
    for len in (step..whole.len()).step_by(step) {
        let data = whole.slice(..len);
        let mut source = Source::new(&data);
        let mut reader = MediaReader::new(len as u64);
        let info = source.open(&mut reader);
        assert_eq!(info.seek, SeekState::NeedsScan);
        // The last bytes only tell the time if a tag ends there.
        if let Some(length) = info.duration {
            assert_eq!(length.precision, Precision::Estimated);
        }
        reader.scan().unwrap();
        let length = source.open(&mut reader).duration.unwrap().duration();
        let length = length.as_millis() as i64;
        let part = 10_000 * len as i64 / whole.len() as i64;
        assert!((length - part).abs() < 100, "{length} {part}");
        reader.seek(at_ms(length - 100)).unwrap();
        let mut count = 0;
        let end = loop {
            match source.next(&mut reader) {
                Ok(Some(Event::Packet(_))) => count += 1,
                Ok(Some(_)) => {}
                end => break end,
            }
        };
        assert!(count > 0);
        assert!(matches!(end, Ok(None) | Err(Error::Truncated)), "{end:?}");
    }
}
