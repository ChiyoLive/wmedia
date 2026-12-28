//! FLV input from the wmedia recorder and hand-built tag streams.
use std::sync::Arc;
use wmedia_aac::{Aac, AudioSpecificConfig};
use wmedia_core::{
    AnyPacket, AnyStream, Audio, Bytes, CodecId, CodecParameters, Encoder, FramePool, FramingId,
    Output, Packet, PacketFlags, PacketTiming, StreamDesc, TimeBase, Timestamp, Video,
};
use wmedia_format::{
    AudioTrack, Container, Recording,
    demux::{Error, Event, FlvCodecMapping, FlvDemuxer, Sample},
    flv::{aac_payload, avc_payload},
};
use wmedia_h264_enc::{H264Config, H264Encoder, RateControl};

const FILE: &[u8] = b"FLV\x01\x05\0\0\0\x09\0\0\0\0";
const SILENCE: &[u8] = &[0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c];

fn tag(kind: u8, ms: u32, body: &[u8]) -> Vec<u8> {
    let mut out = vec![kind];
    out.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
    let [d, a, b, c] = ms.to_be_bytes();
    out.extend_from_slice(&[a, b, c, d, 0, 0, 0]);
    out.extend_from_slice(body);
    out.extend_from_slice(&(out.len() as u32).to_be_bytes());
    out
}

fn read(data: &Bytes, chunk: usize) -> Result<Vec<Event>, Error> {
    let mut demux = FlvDemuxer::new();
    let mut events = Vec::new();
    for pos in (0..data.len()).step_by(chunk) {
        demux.push(data.slice(pos..(pos + chunk).min(data.len())), |e| {
            events.push(e)
        })?;
    }
    demux.finish(|e| events.push(e))?;
    demux.finish(|_| panic!("finish twice"))?;
    assert_eq!(demux.push(Bytes::new(), |_| {}), Err(Error::Finished));
    Ok(events)
}

fn packet(event: &Event) -> &Sample {
    let Event::Packet(packet) = event else {
        panic!("expected packet")
    };
    packet
}

fn video(event: &Event) -> &Packet<Video> {
    let AnyPacket::Video(video) = &packet(event).packet else {
        panic!("expected video")
    };
    video
}

fn audio(event: &Event) -> &Packet<Audio> {
    let AnyPacket::Audio(audio) = &packet(event).packet else {
        panic!("expected audio")
    };
    audio
}

fn recording(width: u32) -> Bytes {
    let size = Video::new(width, 24).unwrap();
    let interval = TimeBase::new(1, 25).unwrap();
    let mut encoder = H264Encoder::new(
        H264Config::basic(RateControl::Crf(24)),
        size,
        interval,
        TimeBase::new(1, 90_000).unwrap(),
    )
    .unwrap();
    let mut pool = FramePool::new(size, 1).unwrap();
    let media = Audio {
        sample_rate: 48000.try_into().unwrap(),
        channels: 2.try_into().unwrap(),
    };
    let stream = StreamDesc::for_codec::<Aac>(
        &AudioSpecificConfig::lc(media).unwrap(),
        TimeBase::from_sample_rate(media.sample_rate),
    );
    let mut mux = Recording::new(Container::Flv);
    let id = mux.add_audio(AudioTrack::new(stream.clone())).unwrap();
    let mut out = Vec::new();
    for ticks in 0..2 {
        let mut handle = pool.try_acquire().unwrap();
        for plane in 0..3 {
            handle.plane_mut(plane).unwrap().0.fill(128);
        }
        let mut frame = handle.freeze();
        frame.pts = Some(Timestamp {
            ticks,
            time_base: interval,
        });
        encoder.send(frame).unwrap();
        let Output::Ready(pkt) = encoder.receive().unwrap() else {
            panic!()
        };
        out.extend_from_slice(&mux.video(&pkt).unwrap());
        if ticks == 0 {
            let audio = Packet {
                stream: stream.clone(),
                data: Bytes::from_static(SILENCE),
                timing: PacketTiming {
                    pts: Some(0),
                    dts: Some(0),
                    duration: Some(1024),
                },
                flags: PacketFlags {
                    random_access: true,
                },
            };
            out.extend_from_slice(&mux.audio(id, &audio).unwrap().into_bytes());
        }
    }
    out.extend_from_slice(&mux.finish().unwrap().data);
    Bytes::from(out)
}

#[test]
fn recording_round_trip_preserves_snapshot_framing_and_time() {
    let bytes = recording(32);
    for chunk in [1, 5, 13, 73, bytes.len()] {
        let out = read(&bytes, chunk).unwrap();
        assert_eq!(out.len(), 5);
        let (Event::Track(v), Event::Track(a)) = (&out[0], &out[1]) else {
            panic!()
        };
        let (AnyStream::Video(vs), AnyStream::Audio(as_)) = (&v.stream, &a.stream) else {
            panic!()
        };
        assert_eq!((v.id, a.id), (1, 2));
        assert_eq!(vs.time_base.ratio(), (1, 1000));
        assert_eq!(vs.media, Video::new(32, 24).unwrap());
        assert_eq!(vs.codec.framing, wmedia_h264::LENGTH_PREFIXED);
        assert_eq!(as_.codec.framing.0, "aac/raw");
        assert_eq!(packet(&out[2]).track, 1);
        assert_eq!(packet(&out[3]).track, 2);
        let first = video(&out[2]);
        assert!(Arc::ptr_eq(&first.stream, vs));
        assert!(first.flags.random_access);
        assert!(Arc::ptr_eq(&audio(&out[3]).stream, as_));
        assert_eq!(audio(&out[3]).data.as_ref(), SILENCE);
        let second = video(&out[4]);
        assert!(!second.flags.random_access);
        assert_eq!(second.timing.pts, Some(40));
        assert_eq!(second.timing.dts, Some(40));
        assert_eq!(second.timing.duration, None);
        if chunk == bytes.len() {
            assert!(bytes.as_ptr_range().contains(&first.data.as_ptr()));
            assert!(bytes.as_ptr_range().contains(&audio(&out[3]).data.as_ptr()));
        }
    }
}

#[test]
fn a_new_avc_configuration_does_not_modify_earlier_packets() {
    let first = recording(32);
    let second = recording(48);
    let bytes = Bytes::from([first.as_ref(), &second[FILE.len()..]].concat());
    let out = read(&bytes, 1).unwrap();
    // The AAC configuration repeated between the two video sequences.
    assert_eq!(out.len(), 9);
    let first = video(&out[2]);
    let second = video(&out[6]);
    let Event::Track(track) = &out[5] else {
        panic!()
    };
    let AnyStream::Video(stream) = &track.stream else {
        panic!()
    };
    assert!(Arc::ptr_eq(stream, &second.stream));
    assert!(!Arc::ptr_eq(&first.stream, &second.stream));
    assert_eq!(first.stream.media.width.get(), 32);
    assert_eq!(second.stream.media.width.get(), 48);
    assert_ne!(first.stream.codec.init_data, second.stream.codec.init_data);
}

#[test]
fn signed_composition_offsets_and_shared_clock_wrap() {
    let source = read(&recording(32), 128).unwrap();
    let picture = video(&source[2]);
    let init = &picture.stream.codec.init_data;
    let mut negative = avc_payload(true, false, 0, &picture.data).unwrap();
    negative[2..5].copy_from_slice(&(-20i32).to_be_bytes()[1..]);
    let data = Bytes::from(
        [
            FILE.to_vec(),
            tag(9, 0, &avc_payload(true, true, 0, init).unwrap()),
            tag(8, 0, &aac_payload(true, &[0x11, 0x90])),
            tag(9, u32::MAX - 4, &negative),
            tag(8, 0, &aac_payload(false, SILENCE)),
            tag(9, 0, &[b"\x90avc1".as_slice(), init].concat()),
            tag(9, 8, &[b"\x93avc1".as_slice(), &picture.data].concat()),
            tag(
                9,
                9,
                &[b"\x91avc1\xff\xff\xfe".as_slice(), &picture.data].concat(),
            ),
        ]
        .concat(),
    );
    let out = read(&data, 1).unwrap();
    let wrap = 1i64 << 32;
    assert_eq!(video(&out[2]).timing.dts, Some(wrap - 5));
    assert_eq!(video(&out[2]).timing.pts, Some(wrap - 25));
    assert_eq!(audio(&out[3]).timing.pts, Some(wrap));
    assert_eq!(video(&out[5]).timing.pts, Some(wrap + 8));
    assert_eq!(video(&out[6]).timing.pts, Some(wrap + 7));
    assert_eq!(video(&out[6]).data, picture.data);
}

#[test]
fn skips_extensions_and_isolates_unsupported_tracks_across_config_changes() {
    let mut header = b"FLV\x01\x05\0\0\0\x0e".to_vec();
    header.extend_from_slice(&[9, 8, 7, 6, 5, 0, 0, 0, 0]);
    let data = Bytes::from(
        [
            header,
            tag(18, 0, &[5; 4096]),
            tag(15, 0, &[9, 9]),
            tag(9, 0, &[0x12, 1]),
            tag(9, 0, &[0x22, 2]),
            tag(8, 0, &aac_payload(true, &[0x11, 0x90])),
            tag(8, 0, &aac_payload(false, SILENCE)),
            tag(8, 0, &aac_payload(true, &[0x11, 0x90])),
            tag(8, 20, &aac_payload(true, &[0x12, 0x10])),
            tag(8, 20, &aac_payload(false, SILENCE)),
        ]
        .concat(),
    );
    let out = read(&data, 3).unwrap();
    assert_eq!(out.len(), 5);
    assert!(matches!(out[0], Event::Unsupported { track: 1, .. }));
    assert_eq!(audio(&out[2]).stream.media.sample_rate.get(), 48000);
    assert_eq!(audio(&out[4]).stream.media.sample_rate.get(), 44100);
    assert!(!Arc::ptr_eq(&audio(&out[2]).stream, &audio(&out[4]).stream));
}

#[test]
fn enhanced_vp8_and_opus_publish_before_the_first_coded_packet() {
    let key = [0, 0, 0, 0x9d, 1, 0x2a, 32, 0, 24, 0, 111];
    let data = Bytes::from(
        [
            FILE.to_vec(),
            tag(9, 0, b"\x90vp08"),
            tag(9, 0, b"\xd4vp08metadata"),
            tag(8, 0, b"\x90Opus"),
            tag(8, 0, b"\x94Opus\x01\x02\0\0\0\x03"),
            tag(9, 0, &[b"\x91vp08".as_slice(), &key].concat()),
            tag(8, 0, b"\x91Opus\x08\x01"),
            tag(9, 0, b"\x92vp08"),
            tag(8, 0, b"\x92Opus"),
        ]
        .concat(),
    );
    let out = read(&data, 2).unwrap();
    assert_eq!(out.len(), 4);
    assert!(matches!(&out[0],Event::Track(t) if t.id==2));
    assert!(matches!(&out[1],Event::Track(t) if t.id==1));
    let picture = video(&out[2]);
    assert_eq!(picture.data.as_ref(), key);
    assert_eq!(picture.stream.media, Video::new(32, 24).unwrap());
    assert_eq!(audio(&out[3]).stream.media.channels.get(), 2);
    assert_eq!(audio(&out[3]).data.as_ref(), &[8, 1]);
}

#[test]
fn empty_av1_start_waits_for_a_sequence_header() {
    let data = Bytes::from(
        [
            FILE.to_vec(),
            tag(9, 0, b"\x90av01"),
            tag(
                9,
                0,
                b"\x90av01\x81\0\x0c\0\x0a\x0a\x00\x00\x00\x03\x2d\xff\xcd\xaf\x98\x04",
            ),
        ]
        .concat(),
    );
    let events = read(&data, 1).unwrap();
    let [Event::Track(track)] = events.as_slice() else {
        panic!()
    };
    let AnyStream::Video(stream) = &track.stream else {
        panic!()
    };
    assert_eq!(stream.codec.codec.0, "av1");
    assert_eq!(stream.media, Video::new(96, 64).unwrap());
}

#[test]
fn an_empty_aac_configuration_is_no_configuration() {
    let config = tag(8, 0, &[0xaf, 0, 0x11, 0x90]);
    let sound = |ms| tag(8, ms, &[&[0xaf, 1], SILENCE].concat());
    for empty in [&b"\xaf\0"[..], b"\x90mp4a"] {
        // Before the real one, and later it does not end the track.
        let empty = tag(8, 0, empty);
        let parts = [FILE, &empty, &config, &sound(0), &empty, &sound(21)];
        let events = read(&parts.concat().into(), 7).unwrap();
        assert!(matches!(events[0], Event::Track(_)));
        assert_eq!(
            events[1..]
                .iter()
                .map(|e| audio(e).data.len())
                .sum::<usize>(),
            12
        );
        // Nothing can be decoded without a real one.
        let result = read(&[FILE, &empty, &sound(0)].concat().into(), 7);
        assert_eq!(
            result.unwrap_err(),
            Error::Invalid("missing FLV sequence header")
        );
    }
}

#[test]
fn header_body_and_previous_size_must_be_complete() {
    let seq = tag(8, 0, &aac_payload(true, &[0x11, 0x90]));
    let bytes = Bytes::from([FILE.to_vec(), seq].concat());
    for n in 0..bytes.len() {
        if n == FILE.len() {
            continue;
        }
        assert_eq!(read(&bytes.slice(..n), 1).unwrap_err(), Error::Truncated);
    }
    for index in [0, 4, 8, 12, 13, 21, bytes.len() - 1] {
        let mut bad = bytes.to_vec();
        bad[index] ^= if index == 8 { 8 } else { 0x80 };
        let mut reader = FlvDemuxer::new();
        let result = reader.push(Bytes::from(bad), |_| panic!("published corrupt tag"));
        assert!(matches!(result, Err(Error::Invalid(_))), "bad byte {index}");
    }
    let mut bad = bytes.to_vec();
    bad[3] = 2;
    assert!(matches!(
        read(&Bytes::from(bad), 1),
        Err(Error::Unsupported(_))
    ));
}

#[test]
fn malformed_payloads_fail_and_filtered_tags_are_never_decoded() {
    for body in [
        vec![],
        vec![0x17],
        vec![0x17, 1],
        vec![0x17, 0, 0, 0, 0],
        vec![0x17, 1, 0, 0, 0, 1],
        vec![0x91, 0],
        vec![0x91, b'h', b'v', b'c', b'1', 1, 2],
    ] {
        let data = Bytes::from([FILE.to_vec(), tag(9, 0, &body)].concat());
        assert!(matches!(read(&data, 1), Err(Error::Invalid(_))));
    }
    let data = Bytes::from(
        [
            FILE.to_vec(),
            tag(0x28, 0, &[0xaf, 0, 0x11, 0x90]),
            tag(0x28, 0, &[0xaf, 1, 7]),
            tag(8, 0, &aac_payload(true, &[0x11, 0x90])),
            tag(8, 0, &aac_payload(false, SILENCE)),
        ]
        .concat(),
    );
    let out = read(&data, 1).unwrap();
    assert!(matches!(out[0], Event::Unsupported { track: 2, .. }));
    assert_eq!(out.len(), 3);
    assert_eq!(audio(&out[2]).data.as_ref(), SILENCE);
    let large = tag(8, 0, &aac_payload(true, &vec![0; (1 << 20) + 1]));
    let data = Bytes::from([FILE.to_vec(), large].concat());
    assert!(matches!(read(&data, 91), Err(Error::Limit(_))));
}

struct Custom;

impl FlvCodecMapping for Custom {
    type Media = Video;
    type Error = ();

    fn stream_desc(&self, entry: Bytes, time_base: TimeBase) -> Result<StreamDesc<Video>, ()> {
        if entry.as_ref() != [0x12, 8] && entry.as_ref() != b"\x90demo\x01" {
            return Err(());
        }
        Ok(StreamDesc {
            media: Video::new(32, 24).unwrap(),
            time_base,
            codec: CodecParameters {
                codec: CodecId("test/private"),
                framing: FramingId("test/frame"),
                init_data: Bytes::new(),
            },
        })
    }
}

#[test]
fn legacy_and_fourcc_mappings_survive_reset() {
    let mut demux = FlvDemuxer::new()
        .with_video_mapping(2u8, Custom)
        .with_video_mapping(*b"demo", Custom);
    for tags in [
        tag(9, 3, &[0x12, 8]),
        [tag(9, 0, b"\x90demo\x01"), tag(9, 3, b"\x91demo\x08")].concat(),
    ] {
        let mut out = Vec::new();
        demux
            .push(Bytes::from([FILE.to_vec(), tags].concat()), |e| out.push(e))
            .unwrap();
        demux.finish(|_| {}).unwrap();
        assert_eq!(out.len(), 2);
        let picture = video(&out[1]);
        assert_eq!(picture.stream.codec.codec.0, "test/private");
        assert_eq!(picture.data.as_ref(), &[8]);
        assert_eq!(picture.timing.pts, Some(3));
        demux.reset();
    }
}
