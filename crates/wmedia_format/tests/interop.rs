//! Exercise a downstream codec and an independent mapping through public APIs.
use external_codec::{Config, DemoEncoder};
use std::sync::Arc;
use wmedia_core::{
    Bytes, CodecId, CodecParameters, Encoder, Frame, FramePool, FramingId, Output, Packet, Session,
    StreamDesc, SubmitError, TimeBase, Timestamp, Video, Yuv420p,
};
use wmedia_format::Mp4CodecMapping;

// A toy entry for a fixed size video. No actual MP4 boxes are written.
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
        Ok(params.init_data.clone())
    }

    fn stream_desc(
        &self,
        entry: Bytes,
        time_base: TimeBase,
    ) -> Result<StreamDesc<Video>, Self::Error> {
        if entry.len() != 1 {
            return Err("invalid entry");
        }
        Ok(StreamDesc {
            media: self.0,
            codec: CodecParameters {
                codec: CodecId("example.org/demo"),
                framing: FramingId("example.org/demo/frame-v1"),
                init_data: entry,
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
    assert_eq!(mapping.sample_entry(&queued.stream).unwrap().as_ref(), &[1]);
    let entry = mapping.sample_entry(&recording.stream).unwrap();
    assert_eq!(entry.as_ref(), &[2]);
    let mut parsed = mapping
        .stream_desc(entry, recording.stream.time_base)
        .unwrap();
    assert_eq!(parsed, *recording.stream);
    parsed.codec.framing = FramingId("example.org/unknown");
    assert!(mapping.sample_entry(&parsed).is_err());
}
