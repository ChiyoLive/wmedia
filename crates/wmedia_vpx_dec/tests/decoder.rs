//! The sessions, with small synthetic clips. The expected checksums are those
//! of libvpx's output. The conformance streams run in `wmedia_bench`.
use std::time::Duration;
use wmedia_core::{
    AnyFrame, AnyPacket, Bytes, Decoder, Output, Packet, PixelFormat, Session, SubmitError,
    Threads, Video,
};
use wmedia_format::demux::{Event, MatroskaDemuxer};
use wmedia_vpx_dec::{
    AlphaDecoder, Error, Vp8Decoder, Vp8DecoderConfig, Vp9Decoder, Vp9DecoderConfig,
};

// FFmpeg made them from its testsrc2 and a moving gradient as the alpha.
const VP8: (&[u8], u64) = (include_bytes!("data/alpha_vp8.webm"), 0x024a_00d1_d15f_f929);
const VP9: (&[u8], u64) = (include_bytes!("data/alpha_vp9.webm"), 0x9190_f5e4_fcdd_e92c);

type Sample = (Packet<Video>, Option<Bytes>);

fn samples(file: &'static [u8]) -> Vec<Sample> {
    let mut samples = Vec::new();
    let mut demuxer = MatroskaDemuxer::new();
    let mut emit = |event| {
        if let Event::Packet(sample) = event
            && let AnyPacket::Video(packet) = sample.packet
        {
            samples.push((packet, sample.alpha));
        }
    };
    demuxer.push(Bytes::from_static(file), &mut emit).unwrap();
    demuxer.finish(&mut emit).unwrap();
    assert_eq!(samples.len(), 10);
    samples
}

fn all_threads() -> Vec<Threads> {
    #[allow(unused_mut)]
    let mut all = vec![Threads::default()];
    #[cfg(feature = "rayon")]
    {
        let pool = rayon_core::ThreadPoolBuilder::new().num_threads(3).build();
        all.push(Threads::pool(std::sync::Arc::new(pool.unwrap())));
    }
    all
}

fn vp8(threads: &Threads) -> Vp8Decoder {
    let mut config = Vp8DecoderConfig::default();
    config.threads = threads.clone();
    Vp8Decoder::new(config)
}

fn vp9(threads: &Threads) -> Vp9Decoder {
    let mut config = Vp9DecoderConfig::default();
    config.threads = threads.clone();
    Vp9Decoder::new(config)
}

// Take what is ready, or everything after the end of the input.
fn drain<S: Session<Error = Error>, F>(
    session: &mut S,
    mut receive: impl FnMut(&mut S) -> Result<Output<F>, Error>,
    to_end: bool,
    frames: &mut Vec<F>,
) {
    loop {
        match receive(session).unwrap() {
            Output::Ready(frame) => frames.push(frame),
            Output::Pending if to_end => {
                session.wait(Duration::from_secs(1));
            }
            Output::End | Output::NeedInput | Output::Pending => return,
        }
    }
}

fn transparent<D>(mut decoder: AlphaDecoder<D>, samples: &[Sample]) -> Vec<AnyFrame>
where
    D: Decoder<Media = Video, Frame: Into<AnyFrame>> + Session<Error = Error>,
{
    let mut frames = Vec::new();
    // The second round shows that nothing is left of the first one.
    for _ in 0..2 {
        frames.clear();
        for (packet, alpha) in samples {
            while let Err(error) = decoder.send(packet.clone(), alpha.as_ref()) {
                let SubmitError::Full(same) = error else {
                    panic!("{error:?}");
                };
                assert_eq!(same.timing.pts, packet.timing.pts);
                decoder.wait(Duration::from_millis(1));
                drain(&mut decoder, AlphaDecoder::receive, false, &mut frames);
            }
        }
        decoder.finish().unwrap();
        drain(&mut decoder, AlphaDecoder::receive, true, &mut frames);
        assert!(matches!(decoder.receive(), Ok(Output::End)));
        decoder.reset().unwrap();
    }
    frames
}

fn plane(frame: &AnyFrame, index: usize) -> Vec<u8> {
    let (width, height) = frame.format().shape(frame.size(), index).unwrap();
    let plane = frame.plane(index).unwrap();
    let rows = plane.data.chunks(plane.stride).take(height);
    rows.flat_map(|row| &row[..width]).copied().collect()
}

fn checksum(frames: &[AnyFrame]) -> u64 {
    let planes = frames.iter().flat_map(|f| (0..4).map(|i| plane(f, i)));
    planes.flatten().fold(0xcbf2_9ce4_8422_2325, |h, v| {
        (h ^ u64::from(v)).wrapping_mul(0x100_0000_01b3)
    })
}

fn check(frames: &[AnyFrame], samples: &[Sample], expected: u64) {
    assert_eq!(frames.len(), samples.len());
    for (frame, (packet, _)) in frames.iter().zip(samples) {
        assert_eq!(frame.format(), PixelFormat::Yuva420p);
        assert_eq!(frame.pts.map(|pts| pts.ticks), packet.timing.pts);
        assert!(!frame.damaged);
    }
    assert_eq!(checksum(frames), expected);
}

#[test]
fn colors_and_alpha_equal_those_of_libvpx() {
    for threads in &all_threads() {
        let (file, expected) = VP8;
        let samples_8 = samples(file);
        let decoder = AlphaDecoder::new(vp8(threads), vp8(threads));
        check(&transparent(decoder, &samples_8), &samples_8, expected);
        let (file, expected) = VP9;
        let samples_9 = samples(file);
        let decoder = AlphaDecoder::new(vp9(threads), vp9(threads));
        check(&transparent(decoder, &samples_9), &samples_9, expected);
    }
}

#[test]
fn a_picture_without_alpha_is_opaque() {
    for threads in &all_threads() {
        let mut samples = samples(VP9.0);
        let whole = transparent(AlphaDecoder::new(vp9(threads), vp9(threads)), &samples);
        // From the second keyframe on there is none. One before is garbage.
        samples[3].1 = Some(Bytes::from_static(&[0]));
        samples[6..].iter_mut().for_each(|(_, alpha)| *alpha = None);
        let frames = transparent(AlphaDecoder::new(vp9(threads), vp9(threads)), &samples);
        assert_eq!(frames.len(), 10);
        for (i, (frame, whole)) in frames.iter().zip(&whole).enumerate() {
            for index in 0..3 {
                assert_eq!(plane(frame, index), plane(whole, index), "{i}");
            }
            assert_eq!(frame.damaged, (3..6).contains(&i), "{i}");
            if i < 3 {
                assert_eq!(plane(frame, 3), plane(whole, 3), "{i}");
            }
            if i >= 6 {
                assert!(plane(frame, 3).iter().all(|&v| v == 255), "{i}");
            }
        }
    }
}

#[test]
fn a_decoder_works_without_the_alpha() {
    for threads in &all_threads() {
        let samples = samples(VP8.0);
        let mut decoder = vp8(threads);
        let mut frames = Vec::new();
        for (packet, _) in &samples {
            while let Err(error) = decoder.send(packet.clone()) {
                assert!(matches!(error, SubmitError::Full(_)));
                decoder.wait(Duration::from_millis(1));
                drain(&mut decoder, Decoder::receive, false, &mut frames);
            }
        }
        decoder.finish().unwrap();
        drain(&mut decoder, Decoder::receive, true, &mut frames);
        assert_eq!(frames.len(), 10);
        let (packet, _) = samples[0].clone();
        assert!(matches!(
            decoder.send(packet),
            Err(SubmitError::Finished(_))
        ));
    }
}
