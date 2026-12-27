//! Matroska files made here, for what FFmpeg does not write.
use super::*;

fn elem(id: u32, payload: impl AsRef<[u8]>) -> Vec<u8> {
    let payload = payload.as_ref();
    let id = id.to_be_bytes();
    let used = id.iter().position(|&b| b != 0).unwrap();
    let size = (1u64 << 56 | payload.len() as u64).to_be_bytes();
    [&id[used..], &size, payload].concat()
}

const UNKNOWN: [u8; 8] = [1, 255, 255, 255, 255, 255, 255, 255];
const FRAME: i64 = 40;
const COUNT: i64 = 250;
const GOP: i64 = 50;

#[derive(Clone, Copy, PartialEq)]
enum Index {
    None,
    Tail,
    /// More than one read.
    Large,
    /// Named by a second SeekHead only.
    Chained,
    /// The positions are those of blocks.
    Wrong,
}

/// Ten seconds of pictures in BlockGroups and sound in laces of two. A
/// cluster has a second.
fn file(index: Index, live: bool) -> Bytes {
    let sound = sound_stream();
    let entry = |n: u8, kind: u8, codec: &str, more: Vec<u8>| {
        let common = [elem(0xd7, [n]), elem(0x83, [kind]), elem(0x86, codec), more];
        elem(0xae, common.concat())
    };
    let size = elem(0xe0, [elem(0xb0, [64]), elem(0xba, [48])].concat());
    let tracks = [
        entry(1, 1, "V_VP8", [size, elem(0x22b59c, "und")].concat()),
        entry(2, 2, "A_AAC", elem(0x63a2, &sound.codec.init_data)),
        entry(3, 17, "S_TEXT/UTF8", elem(0x536e, "字幕")),
        entry(4, 2, "A_FLAC", elem(0x22b59d, "zh-Hant")),
    ];
    let info = match live {
        true => vec![],
        false => elem(0x4489, 10_000f64.to_be_bytes()),
    };
    let head = [elem(0x1549a966, info), elem(0x1654ae6b, tracks.concat())].concat();
    let seek = |id: u32, at: usize| {
        let place = elem(0x53ac, (at as u64).to_be_bytes());
        elem(
            0x114d9b74,
            elem(0x4dbb, [elem(0x53ab, id.to_be_bytes()), place].concat()),
        )
    };
    let start = seek(0, 0).len() + head.len();

    let mut clusters = Vec::new();
    let mut cues = Vec::new();
    let mut unit = 0;
    for n in 0..COUNT / 25 {
        let place = start + clusters.len();
        let time = n * 25 * FRAME;
        let mut body = elem(0xe7, (time as u32).to_be_bytes());
        for i in n * 25..(n + 1) * 25 {
            // The time of the block can be before that of its cluster.
            let at = ((i * FRAME - time) as i16).to_be_bytes();
            let data = [i as u8, (i >> 8) as u8].repeat(100);
            let block = elem(0xa1, [&[0x81, at[0], at[1], 0][..], &data].concat());
            let mut group = [block, elem(0x9b, [FRAME as u8])].concat();
            if i % GOP != 0 {
                group.extend(elem(0xfb, [0xd8]));
            } else {
                let shift = if index == Index::Wrong { 30 } else { 0 };
                let at = elem(0xf1, ((place + shift) as u64).to_be_bytes());
                let at = elem(0xb7, [elem(0xf7, [1]), at].concat());
                let time = elem(0xb3, ((i * FRAME) as u32).to_be_bytes());
                cues.extend(elem(0xbb, [time, at].concat()));
            }
            body.extend(elem(0xa0, group));
            while unit * 1024 / 48 <= i * FRAME {
                let at = ((unit * 1024 / 48 - time) as i16).to_be_bytes();
                // Two frames with fixed sizes.
                let data = [unit as u8, (unit >> 8) as u8, 1].repeat(2);
                let lace = [&[0x82, at[0], at[1], 0x84, 1][..], &data].concat();
                body.extend(elem(0xa3, lace));
                body.extend(elem(0xa3, [0x84, at[0], at[1], 0x80, 7]));
                unit += 2;
            }
        }
        if live {
            clusters.extend([&[0x1f, 0x43, 0xb6, 0x75][..], &UNKNOWN, &body].concat());
        } else {
            clusters.extend(elem(0x1f43b675, body));
        }
    }
    let end = start + clusters.len();
    if index == Index::Large {
        cues.extend(elem(0xec, vec![0; 200_000]));
    }
    let cues = elem(0x1c53bb6b, cues);
    let (first, tail) = match index {
        Index::None => (seek(0, 0), vec![]),
        Index::Tail | Index::Large | Index::Wrong => (seek(0x1c53bb6b, end), cues),
        Index::Chained => {
            let next = seek(0x1c53bb6b, end + seek(0, 0).len());
            (seek(0x114d9b74, end), [next, cues].concat())
        }
    };
    let segment = [first, head, clusters, tail].concat();
    let header = elem(0x1a45dfa3, elem(0x4282, "matroska"));
    let segment = match live {
        true => [&[0x18, 0x53, 0x80, 0x67][..], &UNKNOWN, &segment].concat(),
        false => elem(0x18538067, segment),
    };
    [header, segment].concat().into()
}

fn times(info: &MediaInfo) -> (i64, u128) {
    let length = info.duration.unwrap().duration();
    (info.start.unwrap().ticks, length.as_millis())
}

#[test]
fn cues_are_found_and_blocks_replace_them() {
    let (info, wanted) = check(&file(Index::Tail, false), MediaReader::new, AAC);
    assert_eq!(times(&info), (0, 10_000));
    assert_eq!(info.duration.unwrap().precision, Precision::Declared);
    assert_eq!(wanted[&1].len(), COUNT as usize);
    for live in [false, true] {
        let data = file(Index::None, live);
        let (info, units) = check(&data, MediaReader::new, AAC);
        assert!(units == wanted);
        assert_eq!(info.duration.unwrap().precision, Precision::Exact);
        // The last lace of sound can end after the pictures.
        assert!((10_000..10_043).contains(&times(&info).1), "{info:?}");
    }
    for index in [Index::Chained, Index::Large] {
        let (_, units) = check(&file(index, false), MediaReader::new, AAC);
        assert!(units == wanted);
    }
}

#[test]
fn every_track_is_listed_with_the_defaults_of_the_format() {
    let data = file(Index::Tail, false);
    let info = Source::new(&data).open(&mut MediaReader::new(data.len() as u64));
    let kinds: Vec<_> = info.tracks.iter().map(|t| (t.id, t.kind)).collect();
    use TrackKind::*;
    assert_eq!(kinds, [(1, Video), (2, Audio), (3, Other), (4, Audio)]);
    let names: Vec<_> = info.tracks.iter().map(|t| t.name.as_deref()).collect();
    assert_eq!(names, [None, None, Some("字幕"), None]);
    let languages = info.tracks.iter().map(|t| t.language.as_deref());
    let wanted = [None, Some("eng"), Some("eng"), Some("zh-Hant")];
    assert_eq!(languages.collect::<Vec<_>>(), wanted);
    for track in &info.tracks {
        assert_eq!((track.enabled, track.default), (Some(true), Some(true)));
        let unknown = matches!(track.description, Description::Unsupported(_));
        assert_eq!(unknown, track.id > 2);
    }
}

#[test]
fn a_damaged_or_wrong_index_gives_no_wrong_packets() {
    let data = file(Index::Wrong, false);
    let mut reader = MediaReader::new(data.len() as u64);
    let mut source = Source::new(&data);
    assert_eq!(source.open(&mut reader).seek, SeekState::Ready);
    reader.seek(at_ms(5000)).unwrap();
    while let Ok(event) = source.next(&mut reader) {
        assert!(matches!(event, Some(Event::Track(_))), "{event:?}");
    }
    // Looping still works.
    reader.seek(at_ms(0)).unwrap();
    assert!(source.rest(&mut reader).len() > COUNT as usize);

    let good = file(Index::Tail, false);
    let cues = good
        .windows(4)
        .rposition(|w| w == [0x1c, 0x53, 0xbb, 0x6b])
        .unwrap();
    for at in cues..good.len() {
        let mut data = good.to_vec();
        data[at] ^= 0x55;
        let data = Bytes::from(data);
        let mut source = Source::new(&data);
        let mut reader = MediaReader::new(data.len() as u64);
        let info = source.open(&mut reader);
        if info.seek == SeekState::NeedsScan {
            reader.scan().unwrap();
            while !matches!(source.next(&mut reader), Ok(Some(Event::Info)) | Err(_)) {}
        }
        if reader.seek(at_ms(7000)).is_ok() {
            while let Ok(Some(_)) = source.next(&mut reader) {}
        }
    }
}

/// A recording that stopped at any byte plays and seeks up to there.
#[test]
fn an_interrupted_recording_is_scanned_up_to_its_end() {
    let whole = file(Index::None, true);
    let step = whole.len() / 40;
    for len in (step..whole.len()).step_by(step) {
        let data = whole.slice(..len);
        let mut source = Source::new(&data);
        let mut reader = MediaReader::new(len as u64);
        assert_eq!(source.open(&mut reader).seek, SeekState::NeedsScan);
        reader.scan().unwrap();
        let info = source.open(&mut reader);
        let (_, length) = times(&info);
        let part = 10_000.0 * len as f64 / whole.len() as f64;
        assert!((length as f64 - part).abs() < 100.0, "{length} {part}");
        reader.seek(at_ms(length as i64 - 1)).unwrap();
        let mut pictures = 0;
        let end = loop {
            match source.next(&mut reader) {
                Ok(Some(Event::Packet(s))) => pictures += u32::from(s.track == 1),
                Ok(Some(_)) => {}
                end => break end,
            }
        };
        assert!((1..=GOP as u32).contains(&pictures), "{pictures}");
        assert!(matches!(end, Ok(None) | Err(Error::Truncated)), "{end:?}");
    }
}
