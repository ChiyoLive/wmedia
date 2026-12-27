//! Exercise a downstream codec and an independent mapping through public APIs.
use external_codec::{Config, DemoEncoder};
use std::sync::Arc;
use wmedia_core::{
    AnyPacket, AnyStream, Bytes, CodecId, CodecParameters, Encoder, Frame, FramePool, FramingId,
    Output, Packet, Session, StreamDesc, SubmitError, TimeBase, Timestamp, Video, Yuv420p,
};
use wmedia_format::demux::{Event, Mp4Demuxer, Step};
use wmedia_format::{Container, Mp4CodecMapping, Recording};

// Synthetic visual entry with a private revision byte.
struct Mapping(Video);
impl Mp4CodecMapping for Mapping {
    type Media = Video;
    type Error = &'static str;

    fn sample_entry(&self, desc: &StreamDesc<Video>) -> Result<Bytes, Self::Error> {
        let params = &desc.codec;
        if desc.media != self.0
            || params.codec != CodecId("example.org/demo")
            || params.framing != FramingId("example.org/demo/frame-v1")
            || params.init_data.len() != 1
        {
            return Err("unsupported descriptor");
        }
        let mut entry = vec![0_u8; 87];
        entry[..4].copy_from_slice(&87u32.to_be_bytes());
        entry[4..8].copy_from_slice(b"demo");
        entry[15] = 1;
        entry[24..26].copy_from_slice(&(self.0.width.get() as u16).to_be_bytes());
        entry[26..28].copy_from_slice(&(self.0.height.get() as u16).to_be_bytes());
        entry[86] = params.init_data[0];
        Ok(entry.into())
    }

    fn stream_desc(
        &self,
        entry: Bytes,
        time_base: TimeBase,
    ) -> Result<StreamDesc<Video>, Self::Error> {
        if entry.len() != 87 || &entry[4..8] != b"demo" {
            return Err("invalid entry");
        }
        Ok(StreamDesc {
            media: self.0,
            codec: CodecParameters {
                codec: CodecId("example.org/demo"),
                framing: FramingId("example.org/demo/frame-v1"),
                init_data: entry.slice(86..),
            },
            time_base,
        })
    }
}

fn fixture() -> (Config, DemoEncoder, Frame<Yuv420p>) {
    let size = Video {
        width: 16.try_into().unwrap(),
        height: 16.try_into().unwrap(),
    };
    let config = Config { size, revision: 1 };
    let encoder = DemoEncoder::new(&config, TimeBase::new(1, 90_000).unwrap());
    let mut pool = FramePool::new(size, 1).unwrap();
    let mut frame = pool.try_acquire().unwrap().freeze();
    frame.pts = Some(Timestamp {
        ticks: 23110,
        time_base: TimeBase::new(1, 30).unwrap(),
    });
    (config, encoder, frame)
}

fn take(enc: &mut DemoEncoder) -> Packet<Video> {
    let Output::Ready(packet) = enc.receive().unwrap() else {
        panic!("expected packet")
    };
    packet
}

#[test]
fn retry_drain_and_reset() {
    let (_, mut enc, frame) = fixture();
    assert!(matches!(enc.receive(), Ok(Output::NeedInput)));
    assert!(enc.send(frame.clone()).is_ok());
    let Err(SubmitError::Full(retry)) = enc.send(frame) else {
        panic!("expected backpressure")
    };
    let first = take(&mut enc);
    assert_eq!(first.timing.pts, Some(23110 * 3000));
    assert!(enc.send(retry).is_ok());
    enc.finish().unwrap();
    enc.finish().unwrap();
    let second = take(&mut enc);
    assert!(Arc::ptr_eq(&first.stream, &second.stream));
    assert!(matches!(enc.receive(), Ok(Output::End)));
    let (_, _, another) = fixture();
    let Err(SubmitError::Finished(another)) = enc.send(another) else {
        panic!("closed")
    };
    enc.reset().unwrap();
    assert!(enc.send(another).is_ok());
    enc.reset().unwrap();
    assert!(matches!(enc.receive(), Ok(Output::NeedInput)));
}

#[test]
fn late_join_after_dropped_update_preserves_both_snapshots() {
    let (mut config, mut enc, frame) = fixture();
    let mapping = Mapping(config.size);
    assert!(enc.send(frame.clone()).is_ok());
    config.revision = 2;
    enc.configure(&config);
    let queued = take(&mut enc);
    assert!(enc.send(frame.clone()).is_ok());
    drop(take(&mut enc));
    assert!(enc.send(frame).is_ok());
    let live = take(&mut enc);
    let mut recording = live.clone();
    assert!(recording.flags.random_access);
    recording.timing.pts = Some(0);
    assert_ne!(live.timing, recording.timing);
    assert!(Arc::ptr_eq(&live.stream, &recording.stream));
    assert_eq!(live.data.as_ptr(), recording.data.as_ptr());
    assert_eq!(mapping.sample_entry(&queued.stream).unwrap()[86], 1);
    let entry = mapping.sample_entry(&recording.stream).unwrap();
    assert_eq!(entry[86], 2);
    let mut parsed = mapping
        .stream_desc(entry, recording.stream.time_base)
        .unwrap();
    assert_eq!(parsed, *recording.stream);
    parsed.codec.framing = FramingId("example.org/unknown");
    assert!(mapping.sample_entry(&parsed).is_err());
}

#[test]
fn downstream_codec_reaches_real_mp4_tables() {
    let (config, mut enc, frame) = fixture();
    enc.send(frame).unwrap();
    let mut packet = take(&mut enc);
    let mapping = Mapping(config.size);
    let entry = mapping.sample_entry(&packet.stream).unwrap();
    packet.timing.duration = Some(3000);
    for kind in [Container::Mp4, Container::FragmentedMp4] {
        let mut mux = Recording::mapped_video(kind, packet.stream.clone(), &mapping).unwrap();
        let mut bytes = mux.video(&packet).unwrap().to_vec();
        bytes.extend_from_slice(&mux.finish().unwrap().data);
        assert!(bytes.windows(entry.len()).any(|s| s == entry.as_ref()));
        assert!(bytes.windows(10).any(|s| s == b"mdatsample"));

        let bytes = Bytes::from(bytes);
        let mut reader =
            Mp4Demuxer::new(bytes.len() as u64).with_video_mapping(*b"demo", Mapping(config.size));
        let Step::Event(Event::Track(track)) = reader.poll(0, &bytes).unwrap() else {
            panic!("missing private track")
        };
        let AnyStream::Video(desc) = track.stream else {
            panic!("expected video")
        };
        assert_eq!(desc, packet.stream);
        let Step::Event(Event::Packet(sample)) = reader.poll(0, &bytes).unwrap() else {
            panic!("missing private sample")
        };
        assert_eq!(sample.track, track.id);
        let AnyPacket::Video(read) = sample.packet else {
            panic!("expected video")
        };
        assert!(Arc::ptr_eq(&read.stream, &desc));
        assert_eq!(read.data, packet.data);
        assert_eq!(read.flags, packet.flags);
        // Recording rebases decode time to the first sample.
        assert_eq!(read.timing.dts, Some(0));
        assert_eq!(read.timing.pts, Some(0));
        assert_eq!(read.timing.duration, packet.timing.duration);
        assert!(matches!(reader.poll(0, &bytes).unwrap(), Step::End));
    }
}
