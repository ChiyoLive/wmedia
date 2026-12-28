//! Flat and fragmented MP4 from [Recording], with and without its patch.
use super::*;
use wmedia_format::{
    AudioTrack, Container, Content, Finished, Journal, Recording, Recovery, TrackId, TrackReport,
};

struct File {
    data: Vec<u8>,
    end: Finished,
}

impl File {
    fn patched(&self) -> Bytes {
        let mut data = self.data.clone();
        let patch = self.end.patch.as_ref().unwrap();
        data[patch.offset as usize..][..patch.data.len()].copy_from_slice(&patch.data);
        data.into()
    }

    fn plain(&self) -> Bytes {
        self.data.clone().into()
    }

    /// As after a crash of an fMP4 recording.
    fn without_end(&self) -> Bytes {
        let len = self.data.len() - self.end.data.len();
        self.data[..len].to_vec().into()
    }
}

/// Ten seconds. The first sound track runs all the time, and the second has
/// the given valid range on the clock of the pictures.
fn record(kind: Container, dts: i64, guest: Range<i64>) -> File {
    let video = pictures(dts, 600, 120);
    let mut mux = Recording::new(kind);
    let add = |mux: &mut Recording, name: &str, default, first| {
        let track = AudioTrack {
            name: name.into(),
            default,
            first_valid_sample: first,
            ..AudioTrack::new(sound_stream())
        };
        mux.add_audio(track).unwrap()
    };
    let main = add(&mut mux, "声音", false, None);
    let mut other = None;
    if kind == Container::FragmentedMp4 {
        other = Some(add(&mut mux, "声音", true, Some(guest.start)));
    }
    let origin = dts * 800;
    let main_units = sound(origin + 576, 468);
    let count = (guest.end - guest.start) / 1024 + 2;
    let guest_units = sound(guest.start - 1024, count);
    let (mut a, mut b) = (main_units.iter().peekable(), guest_units.iter().peekable());
    let mut data = Vec::new();
    for p in &video {
        data.extend_from_slice(&mux.video(p).unwrap());
        let now = p.timing.dts.unwrap() * 800;
        while let Some(s) = a.next_if(|s| s.timing.pts.unwrap() <= now) {
            data.extend_from_slice(&mux.audio(main, s).unwrap().into_bytes());
        }
        if now >= guest.start - 1024 && other.is_none() {
            other = Some(add(&mut mux, "声音", true, Some(guest.start)));
        }
        while let Some(s) = b.next_if(|s| s.timing.pts.unwrap() <= now) {
            data.extend_from_slice(&mux.audio(other.unwrap(), s).unwrap().into_bytes());
            if b.peek().is_none() && kind == Container::Mp4 {
                mux.end_audio(other.unwrap(), guest.end).unwrap();
            }
        }
    }
    let end = mux.finish().unwrap();
    data.extend_from_slice(&end.data);
    File { data, end }
}

const GUEST: Range<i64> = 100_000..220_300;

/// A recording that stopped at any byte plays and seeks up to there.
#[test]
fn an_interrupted_recording_is_scanned_up_to_its_end() {
    let whole = record(Container::FragmentedMp4, 0, GUEST).without_end();
    let step = whole.len() / 40;
    for len in (step..whole.len()).step_by(step) {
        let data = whole.slice(..len);
        let mut source = Source::new(&data);
        let mut reader = MediaReader::new(len as u64);
        if source.open(&mut reader).seek == SeekState::NeedsScan {
            reader.scan().unwrap();
            source.open(&mut reader);
        }
        let info = reader.info().unwrap();
        assert_eq!(info.seek, SeekState::Ready);
        let length = info.duration.unwrap().duration().as_millis() as i64;
        let part = 10_000 * len as i64 / whole.len() as i64;
        assert!((length - part).abs() < 700, "{length} {part}");
        reader.seek(at_ms(length - 100)).unwrap();
        let mut pictures = 0;
        let end = loop {
            match source.next(&mut reader) {
                Ok(Some(Event::Packet(s))) => pictures += u32::from(s.track == 1),
                Ok(Some(_)) => {}
                end => break end,
            }
        };
        assert!((1..=240).contains(&pictures), "{pictures}");
        assert!(matches!(end, Ok(None) | Err(Error::Truncated)), "{end:?}");
    }
}

/// Everything that [Recording] knows is in the file.
fn compare(info: &MediaInfo, reports: &[TrackReport], origin: i64) {
    assert_eq!(info.tracks[0].kind, TrackKind::Video);
    assert_eq!(info.tracks[0].frame_rate, Some((60, 1)));
    assert_eq!(info.tracks[0].rotation, Some(0));
    let flat = info.format == Format::Mp4;
    let there = |r: &&TrackReport| !flat || matches!(r.content, Content::Sound { .. });
    let reports: Vec<_> = reports.iter().filter(there).collect();
    assert_eq!(info.tracks.len(), 1 + reports.len());
    for (track, report) in info.tracks[1..].iter().zip(reports) {
        assert_eq!(TrackId(track.id), report.id);
        assert_eq!(track.kind, TrackKind::Audio);
        assert_eq!(track.name.as_deref(), Some(&*report.name));
        assert_eq!(track.enabled, Some(report.default));
        assert_eq!((track.default, &track.language), (None, &None));
        let Content::Sound { valid, .. } = &report.content else {
            panic!()
        };
        let valid = valid.start - origin..valid.end - origin;
        let base = TimeBase::new(1, 48_000).unwrap();
        let start = track.start.unwrap();
        assert_eq!((start.ticks, start.time_base), (valid.start, base));
        if flat {
            let length = track.duration.unwrap();
            assert_eq!(length.ticks as i64, valid.end - valid.start);
            assert_eq!(length.precision, Precision::Exact);
            assert_eq!(track.track().unwrap().presentation, Some(valid));
        }
    }
}

#[test]
fn a_flat_recording_tells_all_and_seeks_anywhere() {
    let file = record(Container::Mp4, 1000, GUEST_AT.0..GUEST_AT.1);
    for data in [file.plain(), file.patched()] {
        let (info, all) = check(&data, MediaReader::new, AAC);
        assert_eq!(info.format, Format::Mp4);
        compare(&info, &file.end.tracks, 1000 * 800);
        assert_eq!(all[&1].len(), 600);
        // The first unit of sound comes before the first picture.
        assert_eq!(info.start.unwrap().ticks, 33_333_333);
        let end = info.start.unwrap().ticks + info.duration.unwrap().ticks as i64;
        assert!((10_010_000_000..10_040_000_000).contains(&end), "{end}");
        assert_eq!(info.duration.unwrap().precision, Precision::Exact);
    }
    // The information needs neither the samples nor many reads.
    let data = file.patched();
    let mut source = Source::new(&data);
    source.open(&mut MediaReader::new(data.len() as u64));
    assert!(source.reads.len() <= 4, "{:?}", source.reads);
}

const GUEST_AT: (i64, i64) = (900_000, 1_020_300);

#[test]
fn a_fragmented_recording_seeks_with_its_index_or_after_a_scan() {
    let file = record(Container::FragmentedMp4, 0, GUEST);
    let (patched, wanted) = check(&file.patched(), MediaReader::new, AAC);
    assert_eq!(patched.format, Format::FragmentedMp4);
    compare(&patched, &file.end.tracks, 0);
    assert_eq!(patched.duration.unwrap().precision, Precision::Declared);
    // Without the patch the last fragments tell the duration.
    let (plain, units) = check(&file.plain(), MediaReader::new, AAC);
    assert!(units == wanted);
    assert_eq!(plain.duration.unwrap().precision, Precision::Exact);
    let close = |a: &MediaInfo, b: &MediaInfo| {
        assert_eq!(a.start, b.start);
        let (a, b) = (a.duration.unwrap().ticks, b.duration.unwrap().ticks);
        assert!(a.abs_diff(b) < 1000, "{a} {b}");
    };
    close(&patched, &plain);
    // Without the index only a scan does.
    let cut = file.without_end();
    let mut reader = MediaReader::new(cut.len() as u64);
    let info = Source::new(&cut).open(&mut reader);
    assert_eq!((info.seek, info.duration), (SeekState::NeedsScan, None));
    let (scanned, units) = check(&cut, MediaReader::new, AAC);
    assert!(units == wanted);
    assert_eq!(scanned.duration.unwrap().precision, Precision::Exact);
    close(&patched, &scanned);
}

#[test]
fn a_damaged_index_at_the_end_is_the_same_as_none() {
    let file = record(Container::FragmentedMp4, 0, GUEST);
    let index = file.data.len() - file.end.data.len();
    for at in (index..file.data.len()).step_by(3) {
        let mut data = file.data.clone();
        data[at] ^= 0x55;
        let data = Bytes::from(data);
        let mut reader = MediaReader::new(data.len() as u64);
        let mut source = Source::new(&data);
        let info = source.open(&mut reader);
        if info.seek == SeekState::NeedsScan {
            reader.scan().unwrap();
            // The box itself can have lost its size.
            match source.next(&mut reader) {
                Ok(Some(Event::Info)) => {}
                other => {
                    assert!(other.is_err());
                    continue;
                }
            }
        }
        // A wrong place is an error and never a wrong packet.
        reader.seek(at_ms(7000)).unwrap();
        loop {
            match source.next(&mut reader) {
                Ok(Some(Event::Packet(s))) => {
                    let unit = Unit::new(s.track, s.packet);
                    let at = source.reads.last().unwrap();
                    assert!(at.end <= index as u64 || unit.data.len() < 1000);
                }
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => break,
            }
        }
    }
}

/// The example of the requirements: a first IDR with PTS 0 and DTS −2, and a
/// guest who is valid from 10 to 11 seconds.
#[test]
fn b_frames_and_a_late_guest_keep_their_places() {
    let file = record(Container::Mp4, -2, 480_000 - 192_000..528_000 - 192_000);
    let (info, all) = check(&file.patched(), MediaReader::new, AAC);
    let guest = info.tracks[2].track().unwrap();
    assert_eq!(guest.presentation, Some(289_600..337_600));
    // The unit that only prepares the decoder.
    let unit = &all[&3][0];
    assert_eq!(unit.timing.pts, Some(289_600 - 1024));
    assert_eq!(info.tracks[0].start.unwrap().ticks, 2);
}

/// A finished and a recovered file read the same.
#[test]
fn a_recovered_file_is_read_like_a_finished_one() {
    let video = pictures(0, 240, 60);
    let units = sound(0, 180);
    let journal = Journal {
        session: [3; 16],
        keep_index: true,
    };
    let mut mux = Recording::new(Container::Mp4)
        .with_journal(journal)
        .unwrap();
    let id = mux.add_audio(AudioTrack::new(sound_stream())).unwrap();
    let (mut media, mut log) = (Vec::new(), Vec::new());
    let mut next = units.iter().peekable();
    for (i, p) in video.iter().enumerate() {
        media.extend_from_slice(&mux.video(p).unwrap());
        while let Some(s) = next.next_if(|s| s.timing.pts.unwrap() <= i as i64 * 800) {
            media.extend_from_slice(&mux.audio(id, s).unwrap().into_bytes());
        }
        if i % 60 == 59 {
            log.extend_from_slice(&mux.checkpoint().unwrap().journal);
        }
    }
    let end = mux.finish().unwrap();
    let put = |file: &mut [u8], patch: &wmedia_format::Patch| {
        file[patch.offset as usize..][..patch.data.len()].copy_from_slice(&patch.data);
    };
    let mut finished = [&media[..], &end.data].concat();
    put(&mut finished, &end.patch.unwrap());
    // It went on for a moment and stopped in the middle of the index.
    let broken = &finished[..finished.len() - end.data.len() / 2];
    let mut recovery = Recovery::new(&log, broken.len() as u64).unwrap();
    while let Some(range) = recovery.next_read() {
        let part = &broken[range.start as usize..range.end as usize];
        recovery.check(part).unwrap();
    }
    let recovered = recovery.finish().unwrap();
    let mut file = [&broken[..recovered.media as usize], &recovered.data].concat();
    put(&mut file, &recovered.patch);
    let (a, units_a) = check(&finished.into(), MediaReader::new, AAC);
    let (b, units_b) = check(&file.into(), MediaReader::new, AAC);
    assert!(units_a == units_b);
    assert_eq!(format!("{a:?}"), format!("{b:?}"));
    let long = b.start.unwrap().ticks as u128 + b.duration.unwrap().duration().as_nanos();
    assert!(long.abs_diff(recovered.duration.as_nanos()) < 1000);
}

/// The wanted default has no sound and is left out, so another one is chosen.
#[test]
fn the_real_default_is_enabled() {
    let mut mux = Recording::new(Container::Mp4);
    let tracks = [("a", false), ("b", true), ("c", false)].map(|(name, default)| {
        let track = AudioTrack {
            name: name.into(),
            default,
            ..AudioTrack::new(sound_stream())
        };
        mux.add_audio(track).unwrap()
    });
    let mut data = Vec::new();
    for p in &pictures(0, 10, 10) {
        data.extend_from_slice(&mux.video(p).unwrap());
    }
    for (id, first) in [(tracks[0], 4000), (tracks[2], 2000)] {
        for s in &sound(first, 3) {
            data.extend_from_slice(&mux.audio(id, s).unwrap().into_bytes());
        }
    }
    let end = mux.finish().unwrap();
    data.extend_from_slice(&end.data);
    let data = Bytes::from(data);
    let info = Source::new(&data).open(&mut MediaReader::new(data.len() as u64));
    compare(&info, &end.tracks, 0);
    let enabled: Vec<_> = info.tracks.iter().map(|t| (t.id, t.enabled)).collect();
    assert_eq!(
        enabled,
        [(1, Some(true)), (2, Some(true)), (4, Some(false))]
    );
}

#[test]
fn an_unknown_track_is_listed_and_the_others_work() {
    for kind in [Container::Mp4, Container::FragmentedMp4] {
        let mut data = record(kind, 0, GUEST).patched().to_vec();
        let entry = data.windows(4).position(|w| w == b"mp4a").unwrap();
        data[entry..entry + 4].copy_from_slice(b"abcd");
        let (info, units) = check(&data.into(), MediaReader::new, AAC);
        let track = &info.tracks[1];
        assert!(matches!(track.description, Description::Unsupported(_)));
        assert_eq!((track.id, track.kind), (2, TrackKind::Audio));
        assert_eq!(
            track.codec_tag,
            Some(wmedia_format::demux::CodecTag::Mp4(*b"abcd"))
        );
        assert_eq!(track.name.as_deref(), Some("声音"));
        assert!(units.keys().copied().eq([1, 3]));
    }
}

#[test]
fn what_is_no_media_file_is_an_error() {
    for (data, error) in [
        (&b""[..], Error::Unsupported("file format")),
        (b"RIFF\0\0\0\0WAVEfmt ", Error::Invalid("RIFF size")),
        (b"\0\0\0\x08free", Error::Invalid("missing moov")),
        (b"\0\0\0\x10ftypiso6", Error::Truncated),
    ] {
        let data = Bytes::from_static(data);
        let mut reader = MediaReader::new(data.len() as u64);
        assert_eq!(Source::new(&data).next(&mut reader).unwrap_err(), error);
        assert!(reader.info().is_none());
        assert!(reader.seek(at_ms(0)).is_err());
    }
}

/// Port the original audio timeline to a 24 kHz core description. Timing
/// still uses 48 kHz ticks and only the frame routing is under test here.
#[test]
fn a_possible_implicit_extension_can_depend_on_the_first_audio_packet() {
    for kind in [Container::Mp4, Container::FragmentedMp4] {
        let mut bytes = record(kind, 0, GUEST).patched().to_vec();
        let esds = bytes.windows(4).position(|w| w == b"esds").unwrap();
        let asc = esds
            + bytes[esds..]
                .windows(3)
                .position(|w| w == [2, 0x11, 0x90])
                .unwrap()
            + 1;
        bytes[asc..asc + 2].copy_from_slice(&[0x13, 0x10]);
        let mut reader = MediaReader::new(bytes.len() as u64);
        let mut source = Source::new(&bytes.into());
        let info = source.open(&mut reader);
        let id = info
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Audio)
            .unwrap()
            .id;
        let first = source
            .rest(&mut reader)
            .into_iter()
            .find(|p| p.track == id)
            .unwrap();
        reader
            .seek(Timestamp {
                ticks: 7,
                time_base: TimeBase::new(1, 1).unwrap(),
            })
            .unwrap();
        let after = source
            .rest(&mut reader)
            .into_iter()
            .find(|p| p.track == id)
            .unwrap();
        assert_eq!(
            after.pts == first.pts,
            cfg!(all(feature = "aac_dec", feature = "he_aac_dec"))
        );
    }
}
