//! Tests on the local GPUs. CI has none, so they are ignored there. The
//! software decoder tells what the pictures should be.
pub(super) mod h265;
pub(super) mod open;

use super::*;
use crate::{
    d3d::{Download, Frame},
    nvenc,
};
use std::{sync::Arc, task::Wake, thread::Thread};
use wmedia_core::{
    AnyFrame, Bytes, CodecParameters, ColorTags, Encoder, FramePool, PixelFormat, TimeBase,
    Timestamp, Yuv420p,
};
use wmedia_h264_enc::{EncodingMode, H264Config, H264Encoder, Profile, RateControl};

const LIMIT: Duration = Duration::from_secs(5);
// Neither is a multiple of 16.
const SIZE: [u32; 2] = [636, 362];

fn device(interface: Interface) -> Device {
    let gpus = probe().unwrap();
    let gpu = gpus
        .iter()
        .find(|g| g.interface == interface && g.h264.is_ok());
    Device::on_adapter(gpu.expect("no GPU decodes H.264").adapter.luid, interface).unwrap()
}

/// A moving pattern in a stream with B pictures.
fn clip([width, height]: [u32; 2], frames: usize) -> Vec<Packet<Video>> {
    let size = Video::new(width, height).unwrap();
    let time = TimeBase::new(1, 30).unwrap();
    let mut config = H264Config::basic(RateControl::Cqp(20));
    config.mode = EncodingMode::Recording;
    config.profile = Profile::High;
    config.b_frames = 2;
    config.keyframe_interval = Some(12);
    config.color = Some(ColorTags::BT709);
    let mut encoder = H264Encoder::new(config, size, time, time).unwrap();
    let mut pool = FramePool::<Yuv420p>::new(size, 48).unwrap();
    let mut packets = Vec::new();
    for n in 0..frames {
        let mut frame = pool.try_acquire().unwrap();
        for plane in 0..3 {
            let (data, stride) = frame.plane_mut(plane).unwrap();
            for (i, sample) in data.iter_mut().enumerate() {
                let (x, y) = (i % stride + 3 * n, i / stride + n);
                *sample = (40 + (x / 9 + y / 7) % 16 * 10 + x * y % 5) as u8;
            }
        }
        let mut frame = frame.freeze();
        frame.pts = Some(Timestamp {
            ticks: n as i64,
            time_base: time,
        });
        encoder.send(frame).unwrap();
        while let Output::Ready(packet) = encoder.receive().unwrap() {
            packets.push(packet);
        }
    }
    encoder.finish().unwrap();
    while let Output::Ready(packet) = encoder.receive().unwrap() {
        packets.push(packet);
    }
    assert_eq!(packets.len(), frames);
    packets
}

/// Decode everything and pass on each frame.
fn play<D>(decoder: &mut D, packets: &[Packet<Video>], mut frame: impl FnMut(D::Frame))
where
    D: Decoder<Media = Video> + Session<Error: fmt::Debug>,
{
    let mut rest = packets.iter().cloned();
    let mut next = rest.next();
    loop {
        match decoder.receive().unwrap() {
            Output::Ready(ready) => {
                frame(ready);
                continue;
            }
            Output::End => return,
            Output::Pending | Output::NeedInput => {}
        }
        let Some(packet) = next.take() else {
            decoder.finish().unwrap();
            decoder.wait(LIMIT);
            continue;
        };
        match decoder.send(packet) {
            Ok(()) => next = rest.next(),
            Err(SubmitError::Full(packet)) => {
                // False also means that the decoder has room again.
                let start = std::time::Instant::now();
                assert!(
                    decoder.wait(LIMIT) || start.elapsed() < LIMIT,
                    "nothing happens"
                );
                next = Some(packet);
            }
            Err(error) => panic!("{error:?}"),
        }
    }
}

/// The samples of all planes in the order of yuv420p.
fn samples(frame: &AnyFrame) -> Vec<u8> {
    let [w, h] = [frame.size().width, frame.size().height].map(|v| v.get() as usize);
    let rows = |plane: usize, bytes: usize, rows: usize| {
        let plane = frame.plane(plane).unwrap();
        let rows = plane.data.chunks(plane.stride).take(rows);
        rows.flat_map(|row| row[..bytes].to_vec())
            .collect::<Vec<_>>()
    };
    let mut all = rows(0, w, h);
    let (w, h) = (w.div_ceil(2), h.div_ceil(2));
    if frame.format() == PixelFormat::Nv12 {
        let chroma = rows(1, 2 * w, h);
        all.extend(chroma.iter().step_by(2));
        all.extend(chroma.iter().skip(1).step_by(2));
    } else {
        all.extend(rows(1, w, h));
        all.extend(rows(2, w, h));
    }
    all
}

type Expected = Vec<(AnyFrame, Vec<u8>)>;

fn software(packets: &[Packet<Video>]) -> Expected {
    let mut all = Vec::new();
    play(&mut wmedia_h264_dec::H264Decoder::default(), packets, |f| {
        let frame = AnyFrame::from(f);
        let samples = samples(&frame);
        all.push((frame, samples));
    });
    all
}

fn same(frame: &AnyFrame, (expected, pixels): &(AnyFrame, Vec<u8>)) {
    assert_eq!(
        (frame.pts, frame.size(), frame.color, frame.damaged),
        (
            expected.pts,
            expected.size(),
            expected.color,
            expected.damaged
        )
    );
    assert!(samples(frame) == *pixels, "{:?} differs", frame.pts);
}

fn decoder(device: &Device, frames: u8) -> H264Decoder {
    let config = DecoderConfig {
        frames,
        ..Default::default()
    };
    H264Decoder::new(device.clone(), config).unwrap()
}

#[test]
#[ignore = "requires a GPU that decodes H.264"]
fn frames_are_the_same_as_in_software() {
    let mut packets = clip(SIZE, 40);
    // The size changes inside of the stream.
    packets.extend(clip([320, 240], 20));
    let expected = software(&packets);
    assert_eq!(expected.len(), 60);
    for interface in [Interface::D3d12, Interface::D3d11] {
        let device = device(interface);
        let mut download = Download::new(&device).unwrap();
        let mut decoder = decoder(&device, 1);
        for _ in 0..2 {
            let mut expected = expected.iter();
            play(&mut decoder, &packets, |frame| {
                let frame = download.frame(&frame).unwrap();
                same(&frame, expected.next().unwrap());
            });
            assert_eq!(expected.len(), 0);
            // The second round begins in the middle of nothing.
            decoder.reset().unwrap();
            for packet in &packets[..5] {
                decoder.send(packet.clone()).unwrap();
                decoder.wait(LIMIT);
                let _ = decoder.receive().unwrap();
            }
            decoder.reset().unwrap();
        }
    }
}

#[test]
#[ignore = "requires a GPU that decodes H.264"]
fn frames_stay_unchanged_while_they_are_held() {
    let packets = clip(SIZE, 70);
    let expected = software(&packets);
    for interface in [Interface::D3d12, Interface::D3d11] {
        let device = device(interface);
        let mut download = Download::new(&device).unwrap();
        let mut decoder = decoder(&device, 3);
        let mut rest = packets.iter().cloned();
        let mut next = rest.next();
        let mut held: Vec<Frame> = Vec::new();
        // Nothing is returned, so the decoder must stop.
        while let Some(packet) = next.take() {
            match decoder.send(packet) {
                Ok(()) => next = rest.next(),
                Err(SubmitError::Full(packet)) => next = Some(packet),
                Err(error) => panic!("{error:?}"),
            }
            match decoder.receive().unwrap() {
                Output::Ready(frame) => held.push(frame),
                Output::Pending if !decoder.wait(Duration::from_millis(200)) => break,
                _ => {}
            }
        }
        assert!(next.is_some() && held.len() >= 3, "{}", held.len());
        // A frame that comes back in another thread wakes the decoder.
        let first = held.remove(0);
        let copy = download.frame(&first).unwrap();
        same(&copy, &expected[0]);
        std::thread::scope(|scope| {
            scope.spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                drop(first);
            });
            assert!(decoder.wait(LIMIT));
        });
        let mut count = 1;
        for frame in held.drain(..) {
            let copy = download.frame(&frame).unwrap();
            same(&copy, &expected[count]);
            count += 1;
        }
        let rest: Vec<_> = next.into_iter().chain(rest).collect();
        play(&mut decoder, &rest, |frame| {
            let copy = download.frame(&frame).unwrap();
            same(&copy, &expected[count]);
            count += 1;
        });
        assert_eq!(count, 70);
    }
}

#[test]
#[ignore = "requires a GPU that decodes H.264"]
fn many_frames_can_be_held() {
    let packets = clip([320, 240], 90);
    let expected = software(&packets);
    for interface in [Interface::D3d12, Interface::D3d11] {
        let device = device(interface);
        let mut decoder = decoder(&device, 64);
        let mut frames = std::collections::VecDeque::new();
        let mut download = Download::new(&device).unwrap();
        let mut count = 0;
        let mut check = |frame: Frame| {
            same(&download.frame(&frame).unwrap(), &expected[count]);
            count += 1;
        };
        play(&mut decoder, &packets, |frame| {
            frames.push_back(frame);
            if frames.len() > 64 {
                check(frames.pop_front().unwrap());
            }
        });
        // The decoder is gone, but its frames are not.
        drop(decoder);
        frames.into_iter().for_each(check);
        assert_eq!(count, 90);
        let many = DecoderConfig {
            frames: 65,
            ..Default::default()
        };
        let error = H264Decoder::new(device, many).err();
        assert_eq!(error, Some(Error::TooManyFrames));
    }
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

#[test]
#[ignore = "requires a GPU that decodes H.264"]
fn a_finished_picture_wakes_the_application() {
    let packets = clip(SIZE, 30);
    for interface in [Interface::D3d12, Interface::D3d11] {
        let mut decoder = decoder(&device(interface), 4);
        decoder.set_waker(&Waker::from(Arc::new(Unpark(std::thread::current()))));
        let mut rest = packets.iter().cloned();
        let mut count = 0;
        loop {
            match decoder.receive().unwrap() {
                Output::Ready(_) => count += 1,
                Output::NeedInput => match rest.next() {
                    Some(packet) => decoder.send(packet).unwrap(),
                    None => decoder.finish().unwrap(),
                },
                Output::Pending => {
                    let start = std::time::Instant::now();
                    std::thread::park_timeout(LIMIT);
                    assert!(start.elapsed() < LIMIT, "nobody woke the application");
                }
                Output::End => break,
            }
        }
        assert_eq!(count, 30);
    }
}

/// The headers are intact, so only the decoder of the samples can notice.
#[test]
#[ignore = "requires a GPU that decodes H.264"]
fn errors_inside_of_slices_are_found_on_request() {
    let mut packets = clip(SIZE, 36);
    let mut data = packets[14].data.to_vec();
    let middle = data.len() / 2;
    data[middle..middle + 24].fill(0x5a);
    packets[14].data = data.into();
    let marked = |damaged: &mut Vec<_>, frame: Option<Timestamp>, is: bool| {
        damaged.extend(frame.filter(|_| is).map(|pts| pts.ticks));
    };
    let mut expected = Vec::new();
    for (frame, _) in software(&packets) {
        marked(&mut expected, frame.pts, frame.damaged);
    }
    // Up to the next IDR picture.
    assert!(!expected.is_empty() && expected.len() < 12, "{expected:?}");
    for interface in [Interface::D3d12, Interface::D3d11] {
        let device = device(interface);
        let config = DecoderConfig {
            detect_errors: true,
            ..Default::default()
        };
        let reports = capabilities(&device, Format::H264).unwrap().error_reports;
        assert_eq!(reports, interface == Interface::D3d12);
        let detecting = H264Decoder::new(device.clone(), config);
        if reports {
            let mut damaged = Vec::new();
            play(&mut detecting.unwrap(), &packets, |frame| {
                marked(&mut damaged, frame.pts, frame.damaged);
            });
            assert_eq!(damaged, expected);
        } else {
            assert_eq!(detecting.err(), Some(Error::NoErrorReports));
        }
        let mut count = 0;
        play(&mut decoder(&device, 1), &packets, |frame| {
            assert!(!frame.damaged);
            count += 1;
        });
        assert_eq!(count, 36);
        // A lost picture is found without reports.
        let mut rest = packets.clone();
        rest.remove(12 + 3);
        let mut damaged = 0;
        play(&mut decoder(&device, 1), &rest, |frame| {
            damaged += usize::from(frame.damaged);
        });
        assert!(damaged > 0);
        assert!(!device.lost());
    }
}

/// NVIDIA's driver claims these sizes and then loses the device.
#[test]
#[ignore = "requires a GPU that decodes H.264"]
fn refused_streams_leave_the_device_alive() {
    let packets = clip([32, 64], 2);
    for interface in [Interface::D3d12, Interface::D3d11] {
        let device = device(interface);
        let stream = &packets[0].stream;
        assert_eq!(check(&device, stream), Err(Error::NoDecoder));
        let result = decoder(&device, 1).send(packets[0].clone());
        assert!(matches!(
            result,
            Err(SubmitError::Failed(_, Error::NoDecoder))
        ));
        assert!(!device.lost());
        assert_eq!(check(&device, &clip(SIZE, 1)[0].stream), Ok(()));
        let empty = StreamDesc {
            codec: CodecParameters {
                init_data: Bytes::new(),
                ..stream.codec.clone()
            },
            ..StreamDesc::clone(stream)
        };
        assert_eq!(check(&device, &empty), Err(Error::MissingParameterSet));
    }
}

#[test]
#[ignore = "requires an NVIDIA GPU"]
fn decoded_frames_are_encoded_in_place() {
    let packets = clip(SIZE, 60);
    let expected = software(&packets);
    for interface in [Interface::D3d12, Interface::D3d11] {
        let device = device(interface);
        for tuning in [nvenc::Tuning::LowLatency, nvenc::Tuning::HighQuality] {
            let nvenc = nvenc::Nvenc::open(device.clone()).unwrap();
            let mut config = nvenc
                .preset(nvenc::Preset::P4, tuning, PixelFormat::Nv12)
                .unwrap();
            config.rate.mode = nvenc::RateMode::ConstantQp;
            config.rate.constant_qp = nvenc::Qp::all(12);
            let size = Video::new(SIZE[0], SIZE[1]).unwrap();
            let time = TimeBase::new(1, 30).unwrap();
            let mut encoder = nvenc.encoder(config, size, time, time).unwrap();
            let mut coded = Vec::new();
            // The encoder keeps the frames, and the decoder waits for them.
            let mut decoder = decoder(&device, 40);
            play(&mut decoder, &packets, |frame| {
                let mut picture = frame.into();
                while let Err(error) = encoder.send(picture) {
                    let SubmitError::Full(rejected) = error else {
                        panic!("{error:?}");
                    };
                    picture = rejected;
                    assert!(encoder.wait(LIMIT));
                    while let Output::Ready(packet) = encoder.receive().unwrap() {
                        coded.push(packet);
                    }
                }
            });
            encoder.finish().unwrap();
            loop {
                match encoder.receive().unwrap() {
                    Output::Ready(packet) => coded.push(packet),
                    Output::Pending => _ = encoder.wait(LIMIT),
                    Output::NeedInput | Output::End => break,
                }
            }
            let result = software(&coded);
            assert_eq!(result.len(), 60);
            for ((_, a), (frame, b)) in expected.iter().zip(&result) {
                let error: u64 = a
                    .iter()
                    .zip(b)
                    .map(|(a, b)| u64::from(a.abs_diff(*b)).pow(2))
                    .sum();
                let error = error as f64 / a.len() as f64;
                assert!(error < 4.0, "{interface:?} {:?} {error}", frame.pts);
            }
        }
    }
}
