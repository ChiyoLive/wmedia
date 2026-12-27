use super::*;
use wmedia_core::{AnyPacket, CodecId, CodecParameters, FramingId, StreamDesc};

fn id(n: u32) -> Vec<u8> {
    n.to_be_bytes()
        .into_iter()
        .skip_while(|&b| b == 0)
        .collect()
}

fn elem(n: u32, payload: impl AsRef<[u8]>) -> Vec<u8> {
    let payload = payload.as_ref();
    let mut out = id(n);
    let size = payload.len();
    if size < 127 {
        out.push(size as u8 | 0x80);
    } else {
        assert!(size < 0x3fff);
        out.extend_from_slice(&(0x4000 | size as u16).to_be_bytes());
    }
    out.extend_from_slice(payload);
    out
}

fn header() -> Vec<u8> {
    elem(EBML, elem(0x4282, b"webm"))
}

fn file(tracks: Vec<u8>, body: Vec<u8>) -> Bytes {
    let segment = elem(0x18538067, [elem(0x1654ae6b, tracks), body].concat());
    Bytes::from([header(), segment].concat())
}

fn track(n: u8, kind: u8, codec: &str, fields: Vec<u8>) -> Vec<u8> {
    elem(
        TRACK_ENTRY,
        [
            elem(0xd7, [n]),
            elem(0x83, [kind]),
            elem(0x86, codec),
            fields,
        ]
        .concat(),
    )
}

fn vp9() -> Vec<u8> {
    track(
        1,
        1,
        "V_VP9",
        [
            elem(
                0xe0,
                [elem(0xb0, [64]), elem(0xba, [48]), elem(0x53c0, [1])].concat(),
            ),
            elem(0x23e383, 40_000_000_u32.to_be_bytes()),
        ]
        .concat(),
    )
}

fn cluster(time: u8, block: Vec<u8>) -> Vec<u8> {
    elem(0x1f43b675, [elem(TIMESTAMP, [time]), block].concat())
}

fn simple(flags: u8, frames: &[u8]) -> Vec<u8> {
    elem(SIMPLE_BLOCK, [&[0x81, 0, 0, flags], frames].concat())
}

fn events(input: Bytes, split: usize) -> Result<Vec<Event>> {
    let mut events = Vec::new();
    let mut reader = MatroskaDemuxer::new();
    reader.push(input.slice(..split), |e| events.push(e))?;
    reader.push(input.slice(split..), |e| events.push(e))?;
    reader.finish(|e| events.push(e))?;
    reader.finish(|_| panic!("finish twice"))?;
    assert_eq!(reader.push(Bytes::new(), |_| {}), Err(Error::Finished));
    Ok(events)
}

fn packet(e: &Event) -> &super::super::Sample {
    let Event::Packet(sample) = e else {
        panic!("expected packet")
    };
    sample
}

fn video(e: &Event) -> &wmedia_core::Packet<Video> {
    let AnyPacket::Video(video) = &packet(e).packet else {
        panic!("expected video")
    };
    video
}

fn audio(e: &Event) -> &wmedia_core::Packet<Audio> {
    let AnyPacket::Audio(audio) = &packet(e).packet else {
        panic!("expected audio")
    };
    audio
}

#[test]
fn split_anywhere_in_live_webm() {
    let input = Bytes::from(
        [
            header(),
            id(0x18538067),
            vec![1, 255, 255, 255, 255, 255, 255, 255],
            elem(
                0x1654ae6b,
                [vp9(), track(2, 17, "S_TEXT/UTF8", vec![])].concat(),
            ),
            id(0x1f43b675),
            vec![0xff],
            elem(TIMESTAMP, [1]),
            elem(SIMPLE_BLOCK, [0x82, 0, 0, 0x80, 1]),
            elem(SIMPLE_BLOCK, [0x81, 0xff, 0xfe, 0x80, 8, 9]),
            elem(0xec, [0; 130]),
            id(0x1f43b675),
            vec![0x7f, 0xff],
            elem(TIMESTAMP, [39]),
            simple(0, &[12]),
        ]
        .concat(),
    );
    for split in 0..=input.len() {
        let out = events(input.clone(), split).unwrap();
        assert_eq!(out.len(), 4);
        let Event::Track(track) = &out[0] else {
            panic!()
        };
        let AnyStream::Video(desc) = &track.stream else {
            panic!()
        };
        assert!(track.alpha);
        assert!(matches!(out[1], Event::Unsupported { track: 2, .. }));
        let a = video(&out[2]);
        assert_eq!(a.data.as_ref(), &[8, 9]);
        assert!(Arc::ptr_eq(&a.stream, desc));
        assert_eq!(a.timing.pts, Some(-1_000_000));
        assert_eq!(a.timing.dts, None);
        assert_eq!(a.timing.duration, Some(40_000_000));
        assert!(a.flags.random_access);
        let b = video(&out[3]);
        assert!(!b.flags.random_access);
        assert_eq!(b.timing.pts, Some(39_000_000));
        if split == 0 {
            assert_eq!(b.data.as_ptr(), input[input.len() - 1..].as_ptr());
        }
    }
}

#[test]
fn block_group_reference_alpha_duration_and_signed_padding() {
    let additions = elem(
        0x75a1,
        [
            elem(0xa6, [elem(0xa5, [9]), elem(0xee, [2])].concat()),
            elem(0xa6, elem(0xa5, [99, 100])),
        ]
        .concat(),
    );
    let block = elem(0xa1, [0x81, 0, 0, 0, 3]);
    let a = elem(
        BLOCK_GROUP,
        [additions, block.clone(), elem(0x9b, [12])].concat(),
    );
    let b = elem(
        BLOCK_GROUP,
        [block, elem(0xfb, [255]), elem(0x75a2, [0xfe])].concat(),
    );
    let input = file(vp9(), cluster(4, [a, b].concat()));
    let out = events(input.clone(), 0).unwrap();
    let a = packet(&out[1]);
    let alpha = a.alpha.as_ref().unwrap();
    assert_eq!(alpha.as_ref(), &[99, 100]);
    assert!(input.as_ptr_range().contains(&alpha.as_ptr()));
    assert!(video(&out[1]).flags.random_access);
    assert_eq!(video(&out[1]).timing.duration, Some(12_000_000));
    assert!(!video(&out[2]).flags.random_access);
    assert_eq!(packet(&out[2]).discard_padding_ns, -2);
}

#[test]
fn xiph_fixed_and_ebml_lacing_share_the_packet_clock() {
    let xiph = simple(0x82, &[&[1, 255, 0][..], &[1; 255], &[2, 2]].concat());
    let ebml = simple(0x86, &[3, 0x82, 0xbe, 0xc0, 3, 3, 4, 5, 5, 6, 6, 6]);
    let fixed = simple(0x84, &[1, 7, 7, 8, 8]);
    let input = file(vp9(), cluster(0, [xiph, ebml, fixed].concat()));
    let out = events(input, 48).unwrap();
    let frames = out[1..].iter().map(video).collect::<Vec<_>>();
    assert_eq!(frames.len(), 8);
    for (i, size) in [255, 2, 2, 1, 2, 3, 2, 2].into_iter().enumerate() {
        assert_eq!(frames[i].data.as_ref(), vec![i as u8 + 1; size]);
    }
    assert_eq!(frames[5].timing.pts, Some(120_000_000));
    assert_eq!(frames[7].timing.pts, Some(40_000_000));
}

#[test]
fn codec_delay_and_lace_duration_use_nanoseconds() {
    let mut opus = b"OpusHead".to_vec();
    opus.extend_from_slice(&[1, 1, 0x38, 1, 0x80, 0xbb, 0, 0, 0, 0, 0]);
    let audio_track = track(
        1,
        2,
        "A_OPUS",
        [
            elem(0x56aa, 6_500_000_u32.to_be_bytes()),
            elem(0x63a2, opus),
        ]
        .concat(),
    );
    let info = elem(INFO, elem(0x2ad7b1, 1001_u16.to_be_bytes()));
    let group = elem(
        BLOCK_GROUP,
        [
            elem(0x75a2, [20]),
            elem(0x9b, [1]),
            elem(0xa1, [0x81, 0, 0, 4, 2, 8, 8, 8]),
        ]
        .concat(),
    );
    let input = file(
        audio_track,
        [info, cluster(1, [simple(0x84, &[1, 8, 0]), group].concat())].concat(),
    );
    let out = events(input, 19).unwrap();
    let first = audio(&out[1]);
    assert_eq!(first.timing.pts, Some(1001 - 6_500_000));
    assert_eq!(first.timing.dts, first.timing.pts);
    assert_eq!(first.timing.duration, Some(20_000_000));
    assert_eq!(audio(&out[2]).timing.pts, Some(13_501_001));
    assert_eq!(audio(&out[2]).timing.duration, Some(10_000_000));
    assert_eq!(
        out[3..]
            .iter()
            .map(|e| audio(e).timing.duration.unwrap())
            .sum::<u64>(),
        1001
    );
    assert_eq!(packet(&out[3]).discard_padding_ns, 0);
    assert_eq!(packet(&out[5]).discard_padding_ns, 20);
}

#[test]
fn aac_clock_accumulates_samples_before_rounding() {
    let aac = track(1, 2, "A_AAC", elem(0x63a2, [0x12, 0x10]));
    let input = file(aac, cluster(0, simple(0x84, &[3, 1, 2, 3, 4])));
    let out = events(input, 0).unwrap();
    assert_eq!(
        audio(&out[4]).timing.pts,
        Some(3 * 1024 * 1_000_000_000 / 44_100)
    );
}

#[test]
fn cues_are_segment_relative_and_a_failed_seek_preserves_partial_input() {
    let first = cluster(5, simple(0x80, &[5]));
    let second = cluster(17, simple(0x80, &[17]));
    let tracks = elem(0x1654ae6b, vp9());
    let cue = |time: u8, skip: usize| {
        let pos = (tracks.len() + skip) as u32;
        elem(
            CUE_POINT,
            [
                elem(
                    0xb7,
                    [elem(0xf7, [1]), elem(0xf1, pos.to_be_bytes())].concat(),
                ),
                elem(0xb3, [time]),
            ]
            .concat(),
        )
    };
    let cues = elem(0x1c53bb6b, [cue(5, 0), cue(17, first.len())].concat());
    let input = file(
        vp9(),
        [first.clone(), second.clone(), cues.clone()].concat(),
    );
    let offset = input.len() - cues.len() - second.len();
    let mut demux = MatroskaDemuxer::new();
    let at = |ticks| Timestamp {
        ticks,
        time_base: TimeBase::new(1, 1000).unwrap(),
    };
    demux.push(input.slice(..offset - 1), |_| {}).unwrap();
    assert_eq!(demux.seek(1, at(100)), Ok(None));
    let mut out = Vec::new();
    demux
        .push(input.slice(offset - 1..), |e| out.push(e))
        .unwrap();
    assert_eq!(out.len(), 2);
    demux.finish(|_| {}).unwrap();
    assert_eq!(
        demux.seek(1, at(0)),
        Ok(Some((offset - first.len()) as u64))
    );
    assert_eq!(
        demux.seek(1, at(16)),
        Ok(Some((offset - first.len()) as u64))
    );
    assert_eq!(demux.seek(1, at(17)), Ok(Some(offset as u64)));
    out.clear();
    demux.push(input.slice(offset..), |e| out.push(e)).unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(video(&out[0]).data.as_ref(), &[17]);
    demux.finish(|_| {}).unwrap();
}

struct Custom;

impl MatroskaCodecMapping for Custom {
    type Media = Video;
    type Error = ();

    fn stream_desc(
        &self,
        entry: Bytes,
        time_base: TimeBase,
    ) -> std::result::Result<StreamDesc<Video>, ()> {
        assert_eq!(entry[0], 0xd7);
        Ok(StreamDesc {
            media: Video::new(10, 20).unwrap(),
            codec: CodecParameters {
                codec: CodecId("test/video"),
                framing: FramingId("test/frame"),
                init_data: Bytes::new(),
            },
            time_base,
        })
    }
}

#[test]
fn registered_mapping_survives_reset_and_header_stripping_restores_each_frame() {
    let settings = elem(
        0x5034,
        [elem(0x4254, [3]), elem(0x4255, [0, 0, 1])].concat(),
    );
    let track = track(1, 1, "V_PRIVATE", elem(0x6d80, elem(0x6240, settings)));
    let input = file(track, cluster(1, simple(0x84, &[1, 2, 3])));
    let mut demux = MatroskaDemuxer::new().with_video_mapping("V_PRIVATE", Custom);
    for _ in 0..2 {
        let mut out = Vec::new();
        demux.push(input.clone(), |e| out.push(e)).unwrap();
        demux.finish(|_| {}).unwrap();
        assert_eq!(video(&out[1]).stream.codec.codec, CodecId("test/video"));
        assert_eq!(video(&out[1]).data.as_ref(), &[0, 0, 1, 2]);
        assert_eq!(video(&out[2]).data.as_ref(), &[0, 0, 1, 3]);
        assert_eq!(video(&out[2]).timing.pts, None);
        demux.reset();
    }
}

#[test]
fn unsupported_encodings_do_not_leak_ciphertext_or_disable_other_tracks() {
    let encrypted = track(2, 1, "V_VP9", elem(0x6d80, elem(0x6240, elem(0x5035, []))));
    let input = file(
        [encrypted, vp9()].concat(),
        cluster(
            0,
            [
                elem(SIMPLE_BLOCK, [0x82, 0, 0, 0x80, 47]),
                simple(0x80, &[3]),
            ]
            .concat(),
        ),
    );
    let out = events(input, 0).unwrap();
    assert!(matches!(out[0], Event::Unsupported { track: 2, .. }));
    assert!(matches!(out[1], Event::Track(_)));
    assert_eq!(out.len(), 3);
    assert_eq!(video(&out[2]).data.as_ref(), &[3]);
}

#[test]
fn detects_truncation_at_every_byte_and_checks_master_boundaries() {
    let input = file(vp9(), cluster(1, simple(0x80, &[1, 2, 3])));
    for n in 0..input.len() {
        assert_eq!(
            events(input.slice(..n), n / 2).unwrap_err(),
            Error::Truncated
        );
    }
    let empty = file(vp9(), elem(0x1f43b675, []));
    assert_eq!(events(empty, 0).unwrap_err(), Error::Truncated);
    let invalid = file(vp9(), cluster(1, vec![0xa3, 0x8f, 0x81]));
    assert!(matches!(events(invalid, 0), Err(Error::Invalid(_))));
    let bad_time = file(
        vp9(),
        elem(
            0x1f43b675,
            [elem(TIMESTAMP, u64::MAX.to_be_bytes()), simple(0x80, &[1])].concat(),
        ),
    );
    assert_eq!(events(bad_time, 0).unwrap_err(), TIME);
    let missing_time = file(vp9(), elem(0x1f43b675, simple(0x80, &[1])));
    assert!(matches!(events(missing_time, 0), Err(Error::Invalid(_))));
}

#[test]
fn a_huge_void_is_skipped_but_a_block_is_bounded_before_allocation() {
    let start = [
        header(),
        id(0x18538067),
        vec![0xff],
        elem(0x1654ae6b, vp9()),
        id(0x1f43b675),
        vec![0xff],
    ]
    .concat();
    let with_size = |id| Bytes::from([start.clone(), vec![id, 1, 0, 0, 1, 0, 0, 0, 0]].concat());
    let mut demux = MatroskaDemuxer::new();
    demux.push(with_size(0xec), |_| {}).unwrap();
    demux.push(Bytes::from_static(&[0, 0, 0]), |_| {}).unwrap();
    assert_eq!(demux.finish(|_| {}), Err(Error::Truncated));
    demux.reset();
    assert!(matches!(
        demux.push(with_size(0xa3), |_| {}),
        Err(Error::Limit(_))
    ));
}

#[test]
fn malformed_laces_are_rejected_before_emitting_a_frame() {
    for bad in [
        simple(0x82, &[1, 255]),
        simple(0x84, &[2, 1, 2]),
        simple(0x86, &[2, 0x81, 0xbc, 1]),
        simple(0x86, &[1, 0]),
        simple(0x82, &[0, 1]),
    ] {
        let mut demux = MatroskaDemuxer::new();
        let result = demux.push(file(vp9(), cluster(0, bad)), |e| {
            assert!(!matches!(e, Event::Packet(_)))
        });
        assert!(result.is_err());
    }
}

#[test]
fn a_codec_state_change_disables_only_its_track() {
    let private = track(2, 2, "A_AAC", elem(0x63a2, [0x12, 0x10]));
    let group = elem(
        BLOCK_GROUP,
        [elem(0xa1, [0x81, 0, 0, 0, 8]), elem(0xa4, [1, 2, 3])].concat(),
    );
    let data = cluster(
        1,
        [
            group,
            simple(0x80, &[5]),
            elem(SIMPLE_BLOCK, [0x82, 0, 0, 0x80, 12]),
        ]
        .concat(),
    );
    let out = events(file([vp9(), private].concat(), data), 0).unwrap();
    assert_eq!(out.len(), 4);
    assert!(matches!(out[2], Event::Unsupported { track: 1, .. }));
    assert_eq!(audio(&out[3]).data.as_ref(), &[12]);
}

#[test]
fn multibyte_track_numbers_and_all_256_lace_slots() {
    let track = elem(
        TRACK_ENTRY,
        [
            elem(0xd7, 300u16.to_be_bytes()),
            elem(0x83, [2]),
            elem(0x86, "A_AAC"),
            elem(0x63a2, [0x12, 0x10]),
        ]
        .concat(),
    );
    let block = elem(
        SIMPLE_BLOCK,
        [&[0x41, 0x2c, 0, 0, 0x84, 255][..], &[42; 256]].concat(),
    );
    let out = events(file(track, cluster(0, block)), 6).unwrap();
    assert_eq!(out.len(), 257);
    assert_eq!(packet(&out[256]).track, 300);
    assert_eq!(
        audio(&out[256]).timing.pts,
        Some(255 * 1024 * 1_000_000_000 / 44_100)
    );
}

#[test]
fn ebml_integers_cover_all_widths() {
    for n in 1..=8 {
        let mut data = [0xff; 8];
        data[0] >>= n - 1;
        assert_eq!(
            ebml::vint(&mut &data[..n]).unwrap(),
            ((1u64 << (7 * n)) - 1, n)
        );
        let raw = [&[0xa3][..], &data[..n]].concat();
        assert_eq!(ebml::Header::parse(&raw).unwrap().size, None);
        assert_eq!(ebml::signed(&[255; 8][..n]).unwrap(), -1);
    }
    assert!(matches!(ebml::Header::parse(&[0]), Err(Error::Invalid(_))));
    assert!(matches!(
        ebml::Header::parse(&[0xff, 0x80]),
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        ebml::Header::parse(&[0x08, 0, 0, 0, 0, 0x80]),
        Err(Error::Invalid(_))
    ));
}
