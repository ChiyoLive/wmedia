//! Round-trip the native recording layouts without a file or an external codec.
use std::sync::Arc;
use wmedia_aac::{Aac, AudioSpecificConfig};
use wmedia_core::{
    AnyPacket, AnyStream, Audio, Bytes, Packet, PacketFlags, PacketTiming, StreamDesc, TimeBase,
    Timestamp,
};
use wmedia_format::{
    AudioTrack, Container, Recording,
    demux::{Error, Event, Mp4Demuxer, Step},
};
use wmedia_h264::{H264, ParameterSets, Pps, Sps};

fn recording(kind: Container) -> Bytes {
    let mut mux = Recording::new(kind);
    let sets = ParameterSets::new(Sps::default(), Pps::default()).unwrap();
    let video = StreamDesc::for_codec::<H264>(&sets, TimeBase::new(1, 25).unwrap());
    let media = Audio {
        sample_rate: 48000.try_into().unwrap(),
        channels: 2.try_into().unwrap(),
    };
    let audio = StreamDesc::for_codec::<Aac>(
        &AudioSpecificConfig::lc(media).unwrap(),
        TimeBase::from_sample_rate(media.sample_rate),
    );
    let main = mux.add_audio(AudioTrack::new(audio.clone())).unwrap();
    let alternate = mux
        .add_audio(AudioTrack {
            name: "commentary".into(),
            first_valid_sample: Some(4800),
            ..AudioTrack::new(audio.clone())
        })
        .unwrap();

    let mut bytes = Vec::new();
    for (dts, pts) in [(0, 0), (1, 3), (2, 2), (3, 4), (4, 5)] {
        let key = matches!(dts, 0 | 3);
        let nal = if key { 0x65 } else { 0x41 };
        bytes.extend(
            mux.video(&Packet {
                stream: video.clone(),
                data: Bytes::from(vec![0, 0, 1, nal, dts as u8 + 1]),
                flags: PacketFlags { random_access: key },
                timing: PacketTiming {
                    pts: Some(pts),
                    dts: Some(dts),
                    duration: Some(1),
                },
            })
            .unwrap(),
        );
    }
    for (id, from) in [(main, -1024), (alternate, 4800)] {
        for i in 0..4 {
            let pts = from + i * 1024;
            let unit = Packet {
                stream: audio.clone(),
                data: Bytes::from_static(&[0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c]),
                flags: PacketFlags {
                    random_access: true,
                },
                timing: PacketTiming {
                    pts: Some(pts),
                    dts: Some(pts),
                    duration: Some(1024),
                },
            };
            bytes.extend(mux.audio(id, &unit).unwrap().into_bytes());
        }
    }
    if kind == Container::Mp4 {
        mux.end_audio(main, 3000).unwrap();
    }
    bytes.extend(mux.finish().unwrap().data);
    bytes.into()
}

#[test]
fn recordings_preserve_two_sound_tracks_preroll_edits_and_packet_slices() {
    for kind in [Container::Mp4, Container::FragmentedMp4] {
        let flat = kind == Container::Mp4;
        let data = recording(kind);
        let mut tracks = Vec::new();
        let mut pictures = Vec::new();
        let mut sound = [Vec::new(), Vec::new()];
        Mp4Demuxer::read(&data, |event| match event {
            Event::Track(t) => tracks.push(t),
            Event::Packet(s) => {
                let track = &tracks[s.track as usize - 1];
                assert_eq!(track.id, s.track);
                let bytes = match (s.packet, &track.stream) {
                    (AnyPacket::Video(p), AnyStream::Video(desc)) => {
                        assert!(Arc::ptr_eq(&p.stream, desc));
                        assert_eq!(desc.codec.framing, wmedia_h264::LENGTH_PREFIXED);
                        assert_eq!(p.data[..4], 2u32.to_be_bytes());
                        assert_eq!(p.timing.duration, Some(1));
                        pictures.push((
                            p.timing.dts.unwrap(),
                            p.timing.pts.unwrap(),
                            p.flags.random_access,
                        ));
                        p.data
                    }
                    (AnyPacket::Audio(p), AnyStream::Audio(desc)) => {
                        assert!(Arc::ptr_eq(&p.stream, desc));
                        assert_eq!(desc.media.sample_rate.get(), 48000);
                        assert_eq!(p.timing.dts, p.timing.pts);
                        sound[s.track as usize - 2]
                            .push((p.timing.pts.unwrap(), p.timing.duration.unwrap()));
                        p.data
                    }
                    _ => panic!("wrong track"),
                };
                assert!(data.as_ptr_range().contains(&bytes.as_ptr()));
            }
            other => panic!("{other:?}"),
        })
        .unwrap();
        assert_eq!(tracks.len(), 3);
        assert_eq!(tracks[1].presentation, flat.then_some(0..3000));
        assert_eq!(tracks[2].presentation, flat.then_some(4800..8896));
        assert_eq!(
            pictures,
            [
                (0, 0, true),
                (1, 3, false),
                (2, 2, false),
                (3, 4, true),
                (4, 5, false)
            ]
        );
        if flat {
            assert_eq!(
                sound[0],
                [(-1024, 1024), (0, 1024), (1024, 1024), (2048, 952)]
            );
        } else {
            assert_eq!(sound[0], [(0, 1024), (1024, 1024), (2048, 1024)]);
        }
        assert_eq!(
            sound[1],
            [(4800, 1024), (5824, 1024), (6848, 1024), (7872, 1024)]
        );
    }
}

#[test]
fn seek_uses_sync_presentation_time_even_after_end() {
    let data = recording(Container::Mp4);
    let mut reader = Mp4Demuxer::new(data.len() as u64);
    let time = |ticks| Timestamp {
        ticks,
        time_base: TimeBase::new(1, 1000).unwrap(),
    };
    assert!(reader.seek(time(0)).is_err());
    while let Step::Event(_) = reader.poll(0, &data).unwrap() {}
    for (ms, dts) in [(199, 3), (159, 0), (160, 3), (-1, 0)] {
        reader.seek(time(ms)).unwrap();
        for id in 1..=3 {
            let Step::Event(Event::Track(track)) = reader.poll(0, &data).unwrap() else {
                panic!()
            };
            assert_eq!(track.id, id);
        }
        let Step::Event(Event::Packet(sample)) = reader.poll(0, &data).unwrap() else {
            panic!()
        };
        let AnyPacket::Video(video) = sample.packet else {
            panic!()
        };
        assert!(video.flags.random_access);
        assert_eq!(video.timing.dts, Some(dts));
        let mut first = [None, None];
        while let Step::Event(Event::Packet(s)) = reader.poll(0, &data).unwrap() {
            if let AnyPacket::Audio(p) = s.packet {
                first[s.track as usize - 2].get_or_insert(p.timing.pts.unwrap());
            }
        }
        if dts == 0 {
            assert_eq!(first, [Some(-1024), Some(4800)]);
        } else {
            // The unit at 7680 and the one before for the decoder.
            assert_eq!(first, [None, Some(5824)]);
        }
    }

    let data = recording(Container::FragmentedMp4);
    let mut reader = Mp4Demuxer::new(data.len() as u64);
    reader.poll(0, &data).unwrap();
    assert!(matches!(reader.seek(time(0)), Err(Error::Unsupported(_))));
}

fn name(data: &[u8], kind: &[u8; 4]) -> usize {
    data.windows(4).position(|w| w == kind).unwrap()
}

#[test]
fn sparse_quicktime_without_ftyp_accepts_co64_and_extended_size() {
    let gap = 1u64 << 32;
    let mut data = recording(Container::Mp4).to_vec();
    assert_eq!(&data[4..8], b"ftyp");
    data[4..8].copy_from_slice(b"wide");
    let mut from = 0;
    for _ in 0..3 {
        let at = from + name(&data[from..], b"co64");
        let count = u32::from_be_bytes(data[at + 8..at + 12].try_into().unwrap()) as usize;
        from = at + 12 + count * 8;
        for value in data[at + 12..from].as_chunks_mut::<8>().0 {
            let offset = u64::from_be_bytes(*value);
            value.copy_from_slice(&(gap + offset).to_be_bytes());
        }
    }
    let data = Bytes::from(data);
    let mut reader = Mp4Demuxer::new(gap + data.len() as u64);
    let prefix = Bytes::from_static(b"\0\0\0\x01free\0\0\0\x01\0\0\0\0");
    let mut offset = 0;
    let mut window = Bytes::new();
    let mut packets = 0;
    for _ in 0..100 {
        match reader.poll(offset, &window).unwrap() {
            Step::Read(range) if range.start == 0 => {
                window = prefix.slice(..range.end as usize);
            }
            Step::Read(range) => {
                assert!(range.start >= gap);
                offset = range.start.saturating_sub(3).max(gap);
                let end = (range.end - gap + 2).min(data.len() as u64);
                window = data.slice((offset - gap) as usize..end as usize);
            }
            Step::Event(Event::Track(_)) => {}
            Step::Event(Event::Packet(_)) => packets += 1,
            Step::End => {
                assert_eq!(packets, 13);
                return;
            }
            other => panic!("{other:?}"),
        }
    }
    panic!("stalled at {offset}");
}

#[test]
fn unknown_sound_track_does_not_block_other_tracks() {
    for kind in [Container::Mp4, Container::FragmentedMp4] {
        let mut data = recording(kind).to_vec();
        let entry = name(&data, b"mp4a");
        data[entry..entry + 4].copy_from_slice(b"abcd");
        let mut packets = [0; 3];
        let mut skipped = Vec::new();
        Mp4Demuxer::read(&data.into(), |event| match event {
            Event::Unsupported { track, .. } => skipped.push(track),
            Event::Packet(s) => packets[s.track as usize - 1] += 1,
            Event::Track(_) => {}
            other => panic!("{other:?}"),
        })
        .unwrap();
        assert_eq!(packets, [5, 0, 4]);
        assert_eq!(skipped, [2]);
    }
}

#[test]
fn bad_counts_offsets_and_sizes_fail_without_requesting_unbounded_data() {
    let clip = recording(Container::Mp4);
    for (kind, delta, value) in [
        (b"stsc", 12, 0u32),
        (b"stsc", 16, 0),
        (b"stsc", 20, 4),
        (b"stsz", 12, u32::MAX),
        (b"stsz", 16, u32::MAX),
        (b"stts", 12, 4),
        (b"ctts", 12, 6),
        (b"stss", 12, 0),
        (b"co64", 12, u32::MAX),
        (b"co64", 16, 1),
    ] {
        let mut data = clip.to_vec();
        let at = name(&clip, kind) + delta;
        data[at..at + 4].copy_from_slice(&value.to_be_bytes());
        assert!(
            Mp4Demuxer::read(&data.into(), |_| {}).is_err(),
            "{kind:?} + {delta}"
        );
    }
    let mut data = recording(Container::FragmentedMp4).to_vec();
    let at = name(&data, b"trun") + 8;
    data[at..at + 4].fill(255);
    assert!(Mp4Demuxer::read(&data.into(), |_| {}).is_err());

    let mut reader = Mp4Demuxer::new(u64::MAX);
    let header = Bytes::from_static(b"\xff\xff\xff\xffmoov");
    assert!(matches!(reader.poll(0, &header), Err(Error::Limit(_))));
    for raw in [
        &b"\0\0\0\x01mdat"[..],
        b"\0\0\0\x07moov",
        b"\0\0\0\0mdat",
        b"bad",
    ] {
        assert!(Mp4Demuxer::read(&Bytes::copy_from_slice(raw), |_| {}).is_err());
    }
}

#[test]
fn compact_sizes_and_signed_composition_offsets() {
    let mut data = recording(Container::Mp4).to_vec();
    let at = name(&data, b"stsz");
    // Five six-byte samples packed into three bytes. Keep the total length
    // of the original stsz box with a free box after stz2.
    data[at - 4..at].copy_from_slice(&23u32.to_be_bytes());
    data[at..at + 4].copy_from_slice(b"stz2");
    data[at + 11] = 4;
    data[at + 16..at + 19].copy_from_slice(&[0x66, 0x66, 0x60]);
    data[at + 19..at + 23].copy_from_slice(&17u32.to_be_bytes());
    data[at + 23..at + 27].copy_from_slice(b"free");
    let at = name(&data, b"ctts");
    data[at + 4] = 1;
    data[at + 32..at + 36].copy_from_slice(&(-1i32).to_be_bytes());

    let mut pts = Vec::new();
    Mp4Demuxer::read(&data.into(), |event| {
        if let Event::Packet(s) = event
            && let AnyPacket::Video(p) = s.packet
        {
            assert_eq!(p.data.len(), 6);
            pts.push(p.timing.pts.unwrap());
        }
    })
    .unwrap();
    assert_eq!(pts, [0, 3, 1, 4, 5]);
}

#[test]
fn two_runs_inherit_trex_and_continue_at_the_previous_byte() {
    let init = recording(Container::FragmentedMp4);
    let mut data = init[..name(&init, b"moof") - 4].to_vec();
    let at = name(&data, b"trex");
    data[at + 16..at + 20].copy_from_slice(&9u32.to_be_bytes());
    data[at + 20..at + 24].copy_from_slice(&6u32.to_be_bytes());
    data[at + 24..at + 28].copy_from_slice(&0x01010000u32.to_be_bytes());
    // A negative data_offset points to mdat immediately before the moof.
    // The sync flag on the first sample overrides the default.
    data.extend_from_slice(b"\0\0\0\x1amdat");
    for value in 1..=3 {
        data.extend_from_slice(&[0, 0, 0, 2, 0x65, value]);
    }
    let word = |v: u32| v.to_be_bytes();
    let atom = |name: &[u8; 4], payload: &[u8]| {
        [word(payload.len() as u32 + 8).as_slice(), name, payload].concat()
    };
    let header = atom(b"tfhd", &[word(0x020000), word(1)].concat());
    let first = atom(
        b"trun",
        &[
            word(0x01000805),
            word(2),
            (-18i32).to_be_bytes(),
            word(0x02000000),
            word(0),
            (-2i32).to_be_bytes(),
        ]
        .concat(),
    );
    let second = atom(b"trun", &[word(0), word(1)].concat());
    let traf = atom(b"traf", &[header, first, second].concat());
    let mfhd = atom(b"mfhd", &[word(0), word(1)].concat());
    data.extend(atom(b"moof", &[mfhd, traf].concat()));

    let mut output = Vec::new();
    Mp4Demuxer::read(&data.into(), |event| {
        if let Event::Packet(s) = event
            && let AnyPacket::Video(p) = s.packet
        {
            assert_eq!(p.timing.duration, Some(9));
            output.push((
                p.data[5],
                p.timing.dts.unwrap(),
                p.timing.pts.unwrap(),
                p.flags.random_access,
            ));
        }
    })
    .unwrap();
    assert_eq!(
        output,
        [(1, 0, 0, true), (2, 9, 7, false), (3, 18, 18, false)]
    );
}

#[test]
fn external_references_never_read_local_packets() {
    let mut data = recording(Container::Mp4).to_vec();
    let at = name(&data, b"url ");
    data[at + 7] = 0;
    let mut skipped = Vec::new();
    Mp4Demuxer::read(&data.into(), |event| match event {
        Event::Unsupported { track, .. } => skipped.push(track),
        Event::Packet(sample) => assert_ne!(sample.track, 1),
        _ => {}
    })
    .unwrap();
    assert_eq!(skipped, [1]);
}
