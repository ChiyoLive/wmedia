//! Tests with the codecs of the local Windows. The machines of CI may have
//! none, so they are ignored there. The codecs of wmedia tell what the result
//! should be.
use super::*;
use std::{
    f32::consts::TAU,
    sync::Arc,
    task::{Wake, Waker},
    thread::Thread,
    time::{Duration, Instant},
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use wmedia_core::{
    AnyFrame, Audio, Bytes, Codec, CodecParameters, ColorTags, Decoder, Encoder, Frame, FramePool,
    Nv12, Output, Packet, PcmBlock, Session, StreamDesc, SubmitError, TimeBase, Timestamp, Video,
    Yuv420p,
};
use wmedia_h264::{H264, LENGTH_PREFIXED, avc::AvcConfig};
use wmedia_h264_enc as software;

const LIMIT: Duration = Duration::from_secs(5);
// Neither is a multiple of 16.
const SIZE: [u32; 2] = [638, 362];

fn find(kind: CodecKind, hardware: bool) -> Option<CodecInfo> {
    let mut all = probe().unwrap().into_iter();
    all.find(|c| c.kind == kind && c.hardware == hardware)
}

fn system(kind: CodecKind) -> CodecInfo {
    find(kind, false).expect("Windows lacks a codec")
}

fn media(sample_rate: u32, channels: u32) -> Audio {
    Audio {
        sample_rate: sample_rate.try_into().unwrap(),
        channels: channels.try_into().unwrap(),
    }
}

/// Another tone in each channel.
fn tones(media: Audio, frames: usize) -> Vec<f32> {
    let channels = media.channels.get() as usize;
    let tone = |i: usize| {
        let (c, n) = (i % channels, i / channels);
        let step = (220 + 130 * c) as f32 / media.sample_rate.get() as f32;
        0.3 * (TAU * (n as f32 * step).fract()).sin()
    };
    (0..channels * frames).map(tone).collect()
}

fn blocks(media: Audio, samples: &[f32], start: i64) -> Vec<PcmBlock> {
    let channels = media.channels.get() as usize;
    let mut at = start;
    let blocks = samples.chunks(700 * channels).map(|part| {
        let mut block = PcmBlock::from_interleaved(media, part).unwrap();
        block.pts = Some(Timestamp {
            ticks: at,
            time_base: TimeBase::from_sample_rate(media.sample_rate),
        });
        at += block.frames() as i64;
        block
    });
    blocks.collect()
}

/// Sleep until there is output or room for input.
fn sleep(session: &impl Session) {
    let start = Instant::now();
    assert!(
        session.wait(LIMIT) || start.elapsed() < LIMIT,
        "nothing happens"
    );
}

/// Send everything and collect everything.
fn encode<E>(encoder: &mut E, input: impl IntoIterator<Item = E::Input>) -> Vec<Packet<E::Media>>
where
    E: Encoder + Session<Error: fmt::Debug>,
    E::Input: fmt::Debug,
{
    let mut packets = Vec::new();
    let mut drain = |encoder: &mut E| {
        loop {
            match encoder.receive().unwrap() {
                Output::Ready(packet) => packets.push(packet),
                Output::Pending => sleep(encoder),
                Output::NeedInput | Output::End => return,
            }
        }
    };
    for item in input {
        encoder.send(item).unwrap();
        drain(encoder);
    }
    encoder.finish().unwrap();
    drain(encoder);
    packets
}

fn decode<D>(decoder: &mut D, packets: &[Packet<D::Media>]) -> Vec<D::Frame>
where
    D: Decoder + Session<Error: fmt::Debug>,
    D::Media: Clone + fmt::Debug,
{
    let mut frames = Vec::new();
    for packet in packets {
        decoder.send(packet.clone()).unwrap();
        while let Output::Ready(frame) = decoder.receive().unwrap() {
            frames.push(frame);
        }
    }
    decoder.finish().unwrap();
    while let Output::Ready(frame) = decoder.receive().unwrap() {
        frames.push(frame);
    }
    assert!(matches!(decoder.receive(), Ok(Output::End)));
    frames
}

/// Ratio of the signal to the difference in dB.
fn ratio(expected: &[f32], found: &[f32]) -> f32 {
    assert_eq!(expected.len(), found.len());
    let power = |values: &mut dyn Iterator<Item = f32>| values.map(|v| v * v).sum::<f32>();
    let signal = power(&mut expected.iter().copied());
    let noise = power(&mut expected.iter().zip(found).map(|(a, b)| a - b));
    10. * (signal / noise.max(1e-20)).log10()
}

fn joined(blocks: &[PcmBlock], channel: usize) -> Vec<f32> {
    let parts: Vec<_> = blocks.iter().filter_map(|b| b.channel(channel)).collect();
    parts.concat()
}

#[test]
#[ignore = "needs the codecs of Windows"]
fn every_kind_is_listed_and_opens_only_as_itself() {
    let list = probe().unwrap();
    for kind in CodecKind::ALL {
        assert!(list.iter().any(|c| c.kind == *kind && !c.hardware));
    }
    assert!(list.iter().all(|c| !c.name.is_empty()));
    let wrong = AacDecoder::new(&system(CodecKind::AacEncoder)).err();
    assert!(matches!(
        wrong,
        Some(Error::Invalid {
            setting: "codec",
            ..
        })
    ));
    let mut gone = system(CodecKind::AacDecoder);
    gone.class ^= 1;
    assert_eq!(AacDecoder::new(&gone).err(), Some(Error::NotInstalled));
}

#[test]
#[ignore = "needs the codecs of Windows"]
fn aac_decoder_agrees_with_ours() {
    let mut decoder = AacDecoder::new(&system(CodecKind::AacDecoder)).unwrap();
    // The description changes without a reset in between.
    let mut packets = Vec::new();
    for (rate, channels, bitrate) in [(48_000, 2, 128_000), (44_100, 1, 96_000)] {
        let media = media(rate, channels);
        let mut encoder = wmedia_audio::aac::AacEncoder::new(media, bitrate).unwrap();
        let samples = tones(media, 20_000);
        packets.push(encode(&mut encoder, blocks(media, &samples, 5_000)));
    }
    for packets in [&packets.concat(), &packets[0], &packets[1]] {
        let mut ours = wmedia_audio::aac::AacDecoder::new();
        let expected = decode(&mut ours, packets);
        let found = decode(&mut decoder, packets);
        assert_eq!(expected.len(), found.len());
        for (a, b) in expected.iter().zip(&found) {
            assert_eq!(
                (a.media(), a.pts, a.frames()),
                (b.media(), b.pts, b.frames())
            );
        }
        assert!(ratio(&joined(&expected, 0), &joined(&found, 0)) > 90.);
        assert_eq!(decoder.extension_delay(), 0);
        assert!(matches!(
            decoder.send(packets[0].clone()),
            Err(SubmitError::Finished(_))
        ));
        decoder.reset().unwrap();
    }
}

#[test]
#[ignore = "needs the codecs of Windows"]
fn aac_decoder_goes_on_after_damage() {
    let media = media(48_000, 2);
    let mut encoder = wmedia_audio::aac::AacEncoder::new(media, 128_000).unwrap();
    let packets = encode(&mut encoder, blocks(media, &tones(media, 40_000), 0));
    let mut decoder = AacDecoder::new(&system(CodecKind::AacDecoder)).unwrap();
    let mut times = Vec::new();
    let mut errors = 0;
    for (n, packet) in packets.iter().enumerate() {
        let mut packet = packet.clone();
        if n % 5 == 3 {
            // Half of it, empty, and nonsense.
            packet.data = match n % 3 {
                0 => packet.data.slice(..packet.data.len() / 2),
                1 => Bytes::new(),
                _ => Bytes::from(vec![0x5a; 300]),
            };
        }
        match decoder.send(packet) {
            Ok(()) => {}
            Err(SubmitError::Failed(_, _)) => errors += 1,
            Err(error) => panic!("{error:?}"),
        }
        while let Output::Ready(block) = decoder.receive().unwrap() {
            times.push(block.pts.unwrap().ticks);
        }
    }
    decoder.finish().unwrap();
    while let Output::Ready(block) = decoder.receive().unwrap() {
        times.push(block.pts.unwrap().ticks);
    }
    println!(
        "{errors} errors, {} of {} blocks: {times:?}",
        times.len(),
        packets.len()
    );
    let expected: Vec<_> = packets.iter().map(|p| p.timing.pts.unwrap()).collect();
    assert!(times.iter().all(|t| expected.contains(t)));
    assert!(times.is_sorted_by(|a, b| a < b));
    assert!(times.len() + packets.len() / 5 + 1 >= packets.len());
}

#[test]
#[ignore = "needs the codecs of Windows"]
fn aac_encoder_covers_the_whole_input() {
    let codec = system(CodecKind::AacEncoder);
    for (rate, channels, bitrate) in [
        (48_000, 2, 192_000),
        (44_100, 1, 96_000),
        (48_000, 6, 768_000),
    ] {
        let media = media(rate, channels);
        let mut encoder = AacEncoder::new(&codec, media, bitrate).unwrap();
        for length in [1, 1024, 20_000] {
            let samples = tones(media, length);
            let packets = encode(&mut encoder, blocks(media, &samples, 300));
            assert_eq!(packets.len(), (length + 1024).div_ceil(1024));
            for (n, packet) in packets.iter().enumerate() {
                let start = 300 - i64::from(PRIMING) + 1024 * n as i64;
                assert_eq!(packet.timing.pts, Some(start));
                assert_eq!(packet.timing.duration, Some(1024));
            }
            let decoded = decode(&mut wmedia_audio::aac::AacDecoder::new(), &packets);
            for c in 0..channels as usize {
                // The channel for low frequencies loses the others.
                if channels == 6 && c == 3 {
                    continue;
                }
                let input: Vec<_> = samples
                    .iter()
                    .skip(c)
                    .step_by(channels as usize)
                    .copied()
                    .collect();
                let found = joined(&decoded, c);
                let found = &found[PRIMING as usize..][..length];
                let ratio = ratio(&input, found);
                assert!(
                    length == 1 || ratio > 20.,
                    "{media:?} {length} {c}: {ratio}"
                );
            }
            encoder.reset().unwrap();
        }
    }
    for (media, bitrate) in [
        (media(48_000, 3), 128_000),
        (media(32_000, 2), 128_000),
        (media(48_000, 2), 100_000),
        (media(48_000, 6), 192_000),
    ] {
        assert!(matches!(
            AacEncoder::new(&codec, media, bitrate).err(),
            Some(Error::Unsupported { .. } | Error::Invalid { .. })
        ));
    }
    let mut encoder = AacEncoder::new(&codec, media(48_000, 2), 128_000).unwrap();
    let mut input = blocks(media(48_000, 2), &tones(media(48_000, 2), 2_100), 0);
    encoder.send(input.remove(0)).unwrap();
    assert!(matches!(
        encoder.send(input.remove(1)),
        Err(SubmitError::Failed(_, Error::Discontinuity))
    ));
}

fn time() -> TimeBase {
    TimeBase::new(1, 30).unwrap()
}

/// A moving pattern.
fn pictures(frames: usize) -> Vec<Frame<Yuv420p>> {
    let size = Video::new(SIZE[0], SIZE[1]).unwrap();
    let mut pool = FramePool::<Yuv420p>::new(size, frames).unwrap();
    let one = |n: usize| {
        let mut frame = pool.try_acquire().unwrap();
        for plane in 0..3 {
            let (data, stride) = frame.plane_mut(plane).unwrap();
            for (i, sample) in data.iter_mut().enumerate() {
                let (x, y) = (i % stride + 3 * n, i / stride + n);
                *sample = (40 + 20 * plane + (x / 9 + y / 7) % 16 * 8 + x * y % 5) as u8;
            }
        }
        let mut frame = frame.freeze();
        frame.pts = Some(Timestamp {
            ticks: n as i64,
            time_base: time(),
        });
        frame
    };
    (0..frames).map(one).collect()
}

fn clip(frames: usize) -> Vec<Packet<Video>> {
    let mut config = software::H264Config::basic(software::RateControl::Cqp(24));
    config.mode = software::EncodingMode::Recording;
    config.profile = software::Profile::High;
    config.b_frames = 2;
    config.keyframe_interval = Some(12);
    config.color = Some(ColorTags::BT709);
    let size = Video::new(SIZE[0], SIZE[1]).unwrap();
    let mut encoder = software::H264Encoder::new(config, size, time(), time()).unwrap();
    encode(&mut encoder, pictures(frames))
}

/// The same packets as in MP4 files.
fn length_prefixed(packets: &[Packet<Video>]) -> Vec<Packet<Video>> {
    let first = &packets[0].stream;
    let config = AvcConfig::new(&first.codec.init_data).unwrap();
    let stream = Arc::new(StreamDesc {
        codec: CodecParameters {
            codec: H264::ID,
            framing: LENGTH_PREFIXED,
            init_data: config.record(),
        },
        ..(**first).clone()
    });
    let change = |p: &Packet<Video>| Packet {
        stream: stream.clone(),
        data: config.sample(&p.data, p.flags.random_access).unwrap(),
        ..p.clone()
    };
    packets.iter().map(change).collect()
}

fn samples(frame: &Frame<Yuv420p>) -> Vec<u8> {
    let [w, h] = SIZE.map(|v| v as usize);
    let mut all = Vec::new();
    for (plane, (w, h)) in [(w, h), (w / 2, h / 2), (w / 2, h / 2)]
        .into_iter()
        .enumerate()
    {
        let plane = frame.view().plane(plane).unwrap();
        let rows = plane.data.chunks(plane.stride).take(h);
        rows.for_each(|row| all.extend_from_slice(&row[..w]));
    }
    all
}

fn ours(packets: &[Packet<Video>]) -> Vec<Frame<Yuv420p>> {
    decode(&mut wmedia_h264_dec::H264Decoder::default(), packets)
}

fn same(expected: &[Frame<Yuv420p>], found: &[Frame<Yuv420p>]) {
    assert_eq!(expected.len(), found.len());
    for (a, b) in expected.iter().zip(found) {
        assert_eq!((a.pts, a.color, a.damaged), (b.pts, b.color, b.damaged));
        assert_eq!(a.view().size(), b.view().size());
        assert!(samples(a) == samples(b), "{:?}", a.pts);
    }
}

#[test]
#[ignore = "needs the codecs of Windows"]
fn h264_decoder_agrees_with_ours() {
    let packets = clip(50);
    let mp4 = length_prefixed(&packets);
    for low_latency in [true, false] {
        let codec = system(CodecKind::H264Decoder);
        let mut decoder = H264Decoder::new(&codec, H264DecoderConfig { low_latency }).unwrap();
        // Also from the middle, where nothing comes before the next IDR picture.
        for packets in [&packets[..], &mp4, &packets[5..], &mp4[17..]] {
            same(&ours(packets), &decode(&mut decoder, packets));
            decoder.reset().unwrap();
            // A jump with frames left inside.
            for packet in &packets[..10] {
                decoder.send(packet.clone()).unwrap();
                let _ = decoder.receive().unwrap();
            }
            decoder.reset().unwrap();
        }
    }
}

#[test]
#[ignore = "needs the codecs of Windows"]
fn h264_decoder_marks_frames_after_a_loss() {
    let mut packets = clip(36);
    // A P picture, because others refer to it.
    let lost = packets[13..]
        .iter()
        .position(|p| p.timing.pts > p.timing.dts)
        .unwrap()
        + 13;
    let time = packets[lost].timing.pts;
    packets.remove(lost);
    let codec = system(CodecKind::H264Decoder);
    let mut decoder = H264Decoder::new(&codec, H264DecoderConfig::default()).unwrap();
    let frames = decode(&mut decoder, &packets);
    for frame in &frames {
        let at = frame.pts.unwrap().ticks;
        if Some(at) > time && at < 24 {
            assert!(frame.damaged, "{at} after {time:?}");
        }
        assert!(!frame.damaged || (12..24).contains(&at), "{at}");
    }
    assert_eq!(frames.len(), 35);
    let mut stream = (*packets[0].stream).clone();
    stream.codec.init_data = Bytes::new();
    let missing = Packet {
        stream: Arc::new(stream),
        data: Bytes::from_static(&[0, 0, 0, 1, 0x65, 0x88, 0x84, 0, 0x10]),
        ..packets[0].clone()
    };
    let mut decoder = H264Decoder::new(&codec, H264DecoderConfig::default()).unwrap();
    assert!(matches!(
        decoder.send(missing),
        Err(SubmitError::Failed(_, Error::MissingParameterSet))
    ));
}

fn encoders() -> Vec<CodecInfo> {
    let all = probe().unwrap().into_iter();
    all.filter(|c| c.kind == CodecKind::H264Encoder).collect()
}

fn open(codec: &CodecInfo, config: H264Config) -> Result<H264Encoder, Error> {
    let size = Video::new(SIZE[0], SIZE[1]).unwrap();
    H264Encoder::new(codec, config, size, time(), time())
}

/// Mean squared error of all samples.
fn error(a: &Frame<Yuv420p>, b: &Frame<Yuv420p>) -> f64 {
    let (a, b) = (samples(a), samples(b));
    let sum: f64 = a
        .iter()
        .zip(&b)
        .map(|(a, b)| f64::from(a.abs_diff(*b)).powi(2))
        .sum();
    sum / a.len() as f64
}

#[test]
#[ignore = "needs the codecs of Windows"]
fn h264_encoders_keep_pictures_and_times() {
    let input = pictures(40);
    for codec in encoders() {
        for (profile, b_frames, low_latency) in [
            (Profile::Baseline, 0, true),
            (Profile::Main, 0, false),
            (Profile::High, 0, true),
            (Profile::High, 1, true),
            (Profile::High, 2, false),
        ] {
            let mut config = H264Config::new(RateControl::Cqp(20));
            (config.profile, config.b_frames) = (profile, b_frames);
            config.low_latency = low_latency;
            config.keyframe_interval = 15;
            config.color = Some(ColorTags::BT709);
            let mut encoder = match open(&codec, config) {
                Err(Error::Unsupported {
                    setting: "B frames",
                }) if codec.hardware && b_frames > 0 => continue,
                encoder => encoder.unwrap(),
            };
            for _ in 0..2 {
                let packets = encode(&mut encoder, input.iter().cloned().map(AnyFrame::from));
                assert_eq!(packets.len(), input.len());
                assert!(packets[0].flags.random_access);
                assert!(packets.iter().filter(|p| p.flags.random_access).count() >= 3);
                assert!(packets.iter().all(|p| p.timing.dts <= p.timing.pts));
                assert!(packets.is_sorted_by(|a, b| a.timing.dts < b.timing.dts));
                let reordered = !packets.is_sorted_by(|a, b| a.timing.pts < b.timing.pts);
                assert_eq!(reordered, b_frames > 0);
                let decoded = ours(&packets);
                for (a, b) in input.iter().zip(&decoded) {
                    assert_eq!((a.pts, b.color), (b.pts, Some(ColorTags::BT709)));
                    let error = error(a, b);
                    assert!(
                        error < 30.,
                        "{} {profile:?} {b_frames}: {error}",
                        codec.name
                    );
                }
                assert_eq!(decoded.len(), input.len());
                encoder.reset().unwrap();
            }
        }
    }
}

#[test]
#[ignore = "needs the codecs of Windows"]
fn h264_encoders_follow_requests() {
    let input = pictures(90);
    for codec in encoders() {
        let rate = RateControl::Cbr {
            bitrate: 3_000_000,
            vbv_size: Some(1_000_000),
        };
        let mut encoder = open(&codec, H264Config::new(rate)).unwrap();
        let mut packets = Vec::new();
        for (n, frame) in input.iter().enumerate() {
            if n == 20 {
                encoder.request_idr();
            }
            if n == 30 {
                assert!(encoder.set_bitrate(0).is_err());
                encoder.set_bitrate(400_000).unwrap();
            }
            encoder.send(frame.clone().into()).unwrap();
            loop {
                match encoder.receive().unwrap() {
                    Output::Ready(packet) => packets.push(packet),
                    Output::Pending => sleep(&encoder),
                    Output::NeedInput | Output::End => break,
                }
            }
            // A hardware encoder may ask for input before it is done.
            assert!(codec.hardware || packets.len() == n + 1);
        }
        encoder.finish().unwrap();
        loop {
            match encoder.receive().unwrap() {
                Output::Ready(packet) => packets.push(packet),
                Output::Pending => sleep(&encoder),
                Output::NeedInput | Output::End => break,
            }
        }
        assert_eq!(packets.len(), input.len());
        let mut sizes = [0; 3];
        let mut intra = Vec::new();
        for (n, packet) in packets.iter().enumerate() {
            assert_eq!(packet.timing.pts, Some(n as i64));
            sizes[n / 30] += packet.data.len();
            if packet.flags.random_access {
                intra.push(n);
            }
        }
        assert_eq!(intra, [0, 20], "{}", codec.name);
        assert!(sizes[2] * 2 < sizes[0], "{}: {sizes:?}", codec.name);
        let peak = RateControl::Vbr {
            bitrate: 3_000_000,
            max_bitrate: 4_000_000,
            vbv_size: None,
        };
        for rate in [RateControl::Quality(50), peak] {
            let mut other = open(&codec, H264Config::new(rate)).unwrap();
            assert!(other.set_bitrate(500_000).is_err());
        }
    }
}

#[test]
#[ignore = "needs the codecs of Windows"]
fn h264_encoders_refuse_what_they_lack() {
    let codec = system(CodecKind::H264Encoder);
    let base = H264Config::new(RateControl::Abr { bitrate: 1_000_000 });
    let change = |change: &dyn Fn(&mut H264Config)| {
        let mut config = base.clone();
        change(&mut config);
        open(&codec, config).err()
    };
    for config in [
        change(&|c| c.rate = RateControl::Cqp(9)),
        change(&|c| c.rate = RateControl::Quality(0)),
        change(&|c| c.rate = RateControl::Abr { bitrate: 0 }),
        change(&|c| c.b_frames = 3),
        change(&|c| (c.profile, c.b_frames) = (Profile::Baseline, 1)),
        change(&|c| c.keyframe_interval = 0),
        change(&|c| c.effort = Some(101)),
    ] {
        assert!(matches!(config, Some(Error::Invalid { .. })), "{config:?}");
    }
    let small = Video::new(16, 16).unwrap();
    let small = H264Encoder::new(&codec, base.clone(), small, time(), time()).err();
    assert!(
        matches!(small, Some(Error::Unsupported { .. })),
        "{small:?}"
    );
    let mut encoder = open(&codec, base).unwrap();
    let other = Video::new(64, 64).unwrap();
    let mut pool = FramePool::<Nv12>::new(other, 1).unwrap();
    let frame = pool.try_acquire().unwrap().freeze();
    assert!(matches!(
        encoder.send(frame.into()),
        Err(SubmitError::Unsupported(_))
    ));
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

#[test]
#[ignore = "needs the codecs of Windows"]
fn codecs_work_from_any_thread() {
    // SAFETY: a plain call. This thread is new, so it can choose.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.unwrap();
    let input = pictures(20);
    let packets: Vec<_> = encoders()
        .into_iter()
        .map(|codec| {
            let encoder = open(&codec, H264Config::new(RateControl::Quality(70))).unwrap();
            let input = input.clone();
            // A waker instead of waiting, on another thread.
            let run = move || {
                let mut encoder = encoder;
                encoder.set_waker(&Waker::from(Arc::new(Unpark(std::thread::current()))));
                let mut packets = Vec::new();
                let mut input = input.into_iter();
                loop {
                    match encoder.receive().unwrap() {
                        Output::Ready(packet) => packets.push(packet),
                        Output::Pending => std::thread::park_timeout(LIMIT),
                        Output::NeedInput => match input.next() {
                            Some(frame) => encoder.send(frame.into()).unwrap(),
                            None => encoder.finish().unwrap(),
                        },
                        Output::End => return packets,
                    }
                }
            };
            std::thread::spawn(run).join().unwrap()
        })
        .collect();
    let codec = system(CodecKind::H264Decoder);
    let mut decoder = H264Decoder::new(&codec, H264DecoderConfig::default()).unwrap();
    for packets in packets {
        assert_eq!(packets.len(), input.len());
        let expected = ours(&packets);
        let run = move || {
            for _ in 0..2 {
                same(&expected, &decode(&mut decoder, &packets));
                decoder.reset().unwrap();
            }
            decoder
        };
        decoder = std::thread::spawn(run).join().unwrap();
    }
    drop(decoder);
    // SAFETY: undoes the call above.
    unsafe { CoUninitialize() };
}

/// The driver accepts only one version of its interface at a time while
/// sessions open.
#[test]
#[cfg(feature = "h264_nvenc")]
#[ignore = "requires an NVIDIA GPU"]
fn h264_encoders_open_next_to_older_nvenc_sessions() {
    use crate::d3d::{Device, Interface};
    use crate::nvenc::{self, ApiVersion, Nvenc, Preset, Tuning};
    use std::sync::atomic::{AtomicBool, Ordering};
    let adapter = nvenc::probe().unwrap()[0].adapter.luid;
    let device = Device::on_adapter(adapter, Interface::D3d11).unwrap();
    let codec = encoders().into_iter().find(|c| c.hardware).unwrap();
    let size = Video::new(SIZE[0], SIZE[1]).unwrap();
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let other = scope.spawn(|| {
            let mut opened = 0;
            while !done.load(Ordering::Relaxed) {
                for api in ApiVersion::ALL {
                    let session = Nvenc::open_with(device.clone(), api)?;
                    let config = session.preset(
                        Preset::P1,
                        Tuning::LowLatency,
                        wmedia_core::PixelFormat::Nv12,
                    )?;
                    session.encoder(config, size, time(), time())?;
                    opened += 1;
                }
            }
            Ok::<_, nvenc::Error>(opened)
        });
        let config = H264Config::new(RateControl::Cqp(20));
        let result: Result<Vec<_>, _> = (0..12)
            .map(|_| open(&codec, config.clone()).map(drop))
            .collect();
        done.store(true, Ordering::Relaxed);
        assert!(other.join().unwrap().unwrap() > 0);
        result.unwrap();
    });
}
