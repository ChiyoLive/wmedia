//! Streams of the workspace encoder, intact and damaged.
use std::{sync::Arc, time::Duration};
use wmedia_core::{
    Bytes, CodecId, Decoder, Encoder, Frame, FramePool, Output, Packet, Session, StreamDesc,
    SubmitError, TimeBase, Video, Yuv420p,
};
use wmedia_h264::{LENGTH_PREFIXED, avc::AvcConfig, nal::annex_b_units};
use wmedia_h264_dec::{Error, H264Decoder};
use wmedia_h264_enc::{EncodingMode, H264Config, H264Encoder, Profile, RateControl};

type Planes = [Vec<u8>; 3];

struct Clip {
    packets: Vec<Packet<Video>>,
    // What the encoder predicts from, by presentation time.
    pictures: Vec<Planes>,
}

fn rows(size: Video, plane: usize) -> [usize; 2] {
    [size.width.get(), size.height.get()].map(|v| (v as usize).div_ceil(1 + usize::from(plane > 0)))
}

fn visible(size: Video, planes: [wmedia_core::Plane<'_>; 3]) -> Planes {
    let mut index = 0;
    planes.map(|plane| {
        let [w, h] = rows(size, index);
        index += 1;
        let lines = plane.data.chunks(plane.stride).take(h);
        lines.flat_map(|line| &line[..w]).copied().collect()
    })
}

fn decoded(frame: &Frame<Yuv420p>) -> Planes {
    let view = frame.view();
    visible(view.size(), [0, 1, 2].map(|i| view.plane(i).unwrap()))
}

// Texture that moves, a square that moves against it and some noise.
fn clip(config: H264Config, size: [u32; 2], frames: usize) -> Clip {
    let size = Video::new(size[0], size[1]).unwrap();
    let time = TimeBase::new(1, 30).unwrap();
    let mut encoder = H264Encoder::new(config, size, time, time).unwrap();
    let mut pool = FramePool::<Yuv420p>::new(size, 32).unwrap();
    let mut seed = 1u32;
    let mut clip = Clip {
        packets: Vec::new(),
        pictures: vec![Planes::default(); frames],
    };
    let drain = |encoder: &mut H264Encoder, clip: &mut Clip| {
        while let Output::Ready(packet) = encoder.receive().unwrap() {
            let at = packet.timing.pts.unwrap() as usize;
            clip.pictures[at] = visible(size, encoder.reconstruction().unwrap());
            clip.packets.push(packet);
        }
    };
    for n in 0..frames {
        let mut frame = pool.try_acquire().unwrap();
        for i in 0..3 {
            let [w, h] = rows(size, i);
            let (data, stride) = frame.plane_mut(i).unwrap();
            for y in 0..h {
                for x in 0..w {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let (a, b) = (x + 3 * n / 2, y + n / 2);
                    let square = (x + 40).wrapping_sub(5 * n) % 97 < 20 && y % 61 < 24;
                    let base = if square { 200 } else { 60 + (a * b / 7) % 90 };
                    data[y * stride + x] = (base as u32 + (seed >> 29)) as u8;
                }
            }
        }
        let mut frame = frame.freeze();
        frame.pts = Some(wmedia_core::Timestamp {
            ticks: n as i64,
            time_base: time,
        });
        encoder.send(frame).unwrap();
        drain(&mut encoder, &mut clip);
    }
    encoder.finish().unwrap();
    drain(&mut encoder, &mut clip);
    assert_eq!(clip.packets.len(), frames);
    clip
}

fn config(mode: EncodingMode) -> H264Config {
    let mut config = H264Config::basic(RateControl::Cqp(27));
    config.mode = mode;
    config.keyframe_interval = Some(10);
    config.threads.pictures = Some(0);
    config
}

fn configurations() -> Vec<H264Config> {
    let mut low = config(EncodingMode::ZeroLatency);
    low.slices = 3;
    let mut main = config(EncodingMode::Live);
    main.profile = Profile::Main;
    let mut high = config(EncodingMode::Recording);
    high.profile = Profile::High;
    high.b_frames = 2;
    vec![low, main, high]
}

/// Send a packet and receive all frames that are ready. Waits for room.
fn send(
    decoder: &mut H264Decoder,
    mut packet: Packet<Video>,
    frames: &mut Vec<Frame<Yuv420p>>,
) -> Result<(), Error> {
    loop {
        let result = decoder.send(packet);
        // Frames from earlier packets survive even if this submission fails.
        frames.extend(receive(decoder));
        match result {
            Ok(()) => return Ok(()),
            Err(SubmitError::Full(rejected)) => packet = rejected,
            Err(SubmitError::Failed(_, error)) => return Err(error),
            Err(error) => panic!("{error:?}"),
        }
        decoder.wait(Duration::MAX);
    }
}

/// Receive all frames up to the end.
fn finish(decoder: &mut H264Decoder) -> Vec<Frame<Yuv420p>> {
    decoder.finish().unwrap();
    let mut frames = Vec::new();
    loop {
        match decoder.receive().unwrap() {
            Output::Ready(frame) => frames.push(frame),
            Output::Pending => _ = decoder.wait(Duration::MAX),
            Output::End => return frames,
            Output::NeedInput => panic!("input is closed"),
        }
    }
}

/// Receive everything that is ready.
fn receive(decoder: &mut H264Decoder) -> Vec<Frame<Yuv420p>> {
    let mut frames = Vec::new();
    while let Output::Ready(frame) = decoder.receive().unwrap() {
        frames.push(frame);
    }
    frames
}

fn decode(packets: impl IntoIterator<Item = Packet<Video>>) -> Vec<Frame<Yuv420p>> {
    decode_with(H264Decoder::default(), packets)
}

fn decode_with(
    mut decoder: H264Decoder,
    packets: impl IntoIterator<Item = Packet<Video>>,
) -> Vec<Frame<Yuv420p>> {
    let mut frames = Vec::new();
    for packet in packets {
        send(&mut decoder, packet, &mut frames).unwrap();
    }
    frames.extend(finish(&mut decoder));
    assert!(matches!(decoder.receive(), Ok(Output::End)));
    frames
}

#[test]
fn pictures_match_the_encoder_in_display_order() {
    for config in configurations() {
        let mode = config.mode;
        let clip = clip(config, [178, 98], 24);
        let frames = decode(clip.packets.iter().cloned());
        assert_eq!(frames.len(), 24);
        for (n, frame) in frames.iter().enumerate() {
            assert_eq!(frame.pts.unwrap().ticks, n as i64);
            assert!(!frame.damaged);
            assert!(decoded(frame) == clip.pictures[n], "{mode:?} picture {n}");
        }
    }
}

#[test]
fn pictures_without_reordering_come_at_once() {
    let clip = clip(config(EncodingMode::ZeroLatency), [64, 64], 12);
    let mut decoder = H264Decoder::default();
    for packet in clip.packets {
        decoder.send(packet).unwrap();
        assert_eq!(receive(&mut decoder).len(), 1);
    }
}

#[test]
fn length_prefixed_packets_decode_the_same() {
    let clip = clip(config(EncodingMode::ZeroLatency), [64, 64], 12);
    let old = &clip.packets[0].stream;
    let avc = AvcConfig::new(&old.codec.init_data).unwrap();
    let mut stream = StreamDesc::clone(old);
    stream.codec.framing = LENGTH_PREFIXED;
    stream.codec.init_data = avc.record();
    let stream = Arc::new(stream);
    let packets = clip.packets.iter().map(|p| Packet {
        stream: stream.clone(),
        data: avc.sample(&p.data, p.flags.random_access).unwrap(),
        ..p.clone()
    });
    let frames = decode(packets);
    assert!(frames.iter().map(decoded).eq(clip.pictures));
}

#[test]
fn a_lost_picture_damages_the_ones_after_it_until_the_next_keyframe() {
    let clip = clip(config(EncodingMode::ZeroLatency), [64, 64], 20);
    let mut packets = clip.packets;
    packets.remove(4);
    let frames = decode(packets);
    assert_eq!(frames.len(), 19);
    for frame in frames {
        let n = frame.pts.unwrap().ticks as usize;
        assert_eq!(frame.damaged, (5..10).contains(&n), "picture {n}");
        if !frame.damaged {
            assert!(decoded(&frame) == clip.pictures[n]);
        }
    }
}

#[test]
fn a_lost_slice_is_filled_from_the_last_picture() {
    let mut config = config(EncodingMode::ZeroLatency);
    config.slices = 4;
    let clip = clip(config, [64, 64], 10);
    let mut packets = clip.packets;
    // Each slice is one row. Leave out the third of picture 6.
    let mut data = Vec::new();
    let slices = annex_b_units(&packets[6].data).enumerate();
    for (_, unit) in slices.filter(|&(i, _)| i != 2) {
        data.extend([0, 0, 1]);
        data.extend(unit);
    }
    packets[6].data = data.into();
    let frames = decode(packets);
    assert!(!frames[5].damaged && frames[6].damaged && frames[9].damaged);
    let (last, frame) = (decoded(&frames[5]), decoded(&frames[6]));
    // Filters reach three samples into the row from both sides.
    assert_eq!(frame[0][64 * 36..64 * 44], last[0][64 * 36..64 * 44]);
    assert_eq!(frame[0][..64 * 28], clip.pictures[6][0][..64 * 28]);
}

#[test]
fn decoding_starts_at_a_keyframe() {
    let clip = clip(config(EncodingMode::ZeroLatency), [64, 64], 14);
    let frames = decode(clip.packets.into_iter().skip(3));
    assert_eq!(frames.len(), 4);
    assert_eq!(frames[0].pts.unwrap().ticks, 10);
    assert!(frames.iter().all(|f| !f.damaged));
}

#[test]
fn the_size_can_change_and_frames_outlive_the_decoder() {
    let [a, b] = [[64, 64], [98, 50]].map(|size| {
        let mut config = config(EncodingMode::Recording);
        config.profile = Profile::High;
        config.b_frames = 2;
        clip(config, size, 9)
    });
    let packets = a.packets.iter().chain(&b.packets).cloned();
    let frames = decode(packets);
    let expected = a.pictures.into_iter().chain(b.pictures);
    assert!(frames.iter().map(decoded).eq(expected));
}

#[test]
fn sessions_apply_backpressure_and_restart() {
    let clip = clip(config(EncodingMode::ZeroLatency), [64, 64], 3);
    let [a, b, c] = <[_; 3]>::try_from(clip.packets).unwrap();
    let mut decoder = H264Decoder::default();
    assert!(matches!(decoder.receive(), Ok(Output::NeedInput)));
    decoder.send(a.clone()).unwrap();
    let Err(SubmitError::Full(b)) = decoder.send(b) else {
        panic!("the first picture is not received");
    };
    assert_eq!(receive(&mut decoder).len(), 1);
    decoder.send(b).unwrap();
    decoder.reset().unwrap();
    // The reference is gone, so nothing can come of this.
    decoder.send(c.clone()).unwrap();
    assert!(receive(&mut decoder).is_empty());
    decoder.finish().unwrap();
    decoder.finish().unwrap();
    assert!(matches!(decoder.send(c), Err(SubmitError::Finished(_))));
    assert!(matches!(decoder.receive(), Ok(Output::End)));
    decoder.reset().unwrap();
    let mut other = StreamDesc::clone(&a.stream);
    other.codec.codec = CodecId("hevc");
    let foreign = Packet {
        stream: Arc::new(other),
        ..a.clone()
    };
    assert!(matches!(
        decoder.send(foreign),
        Err(SubmitError::Unsupported(_))
    ));
    decoder.send(a).unwrap();
    assert_eq!(receive(&mut decoder).len(), 1);
}

#[test]
fn a_rejected_packet_keeps_the_picture_drained_to_make_room() {
    let clip = clip(config(EncodingMode::ZeroLatency), [64, 64], 2);
    let [first, mut second] = <[_; 2]>::try_from(clip.packets).unwrap();
    let mut decoder = H264Decoder::default();
    decoder.send(first).unwrap();

    // The first attempt meets a full queue. The retry has no AVC record.
    let mut stream = StreamDesc::clone(&second.stream);
    stream.codec.framing = LENGTH_PREFIXED;
    stream.codec.init_data = Bytes::new();
    second.stream = Arc::new(stream);
    let mut frames = Vec::new();
    assert_eq!(
        send(&mut decoder, second, &mut frames),
        Err(Error::InvalidConfiguration)
    );
    assert_eq!(frames.len(), 1);
    assert!(decoded(&frames[0]) == clip.pictures[0]);
}

#[test]
fn a_keyframe_without_parameter_sets_is_an_error() {
    let mut packet = clip(config(EncodingMode::ZeroLatency), [64, 64], 1)
        .packets
        .remove(0);
    let mut stream = StreamDesc::clone(&packet.stream);
    stream.codec.init_data = Bytes::new();
    packet.stream = Arc::new(stream);
    let mut data = Vec::new();
    for unit in annex_b_units(&packet.data).filter(|u| u[0] & 31 == 5) {
        data.extend([0, 0, 1]);
        data.extend(unit);
    }
    packet.data = data.into();
    let result = H264Decoder::default().send(packet);
    assert!(matches!(
        result,
        Err(SubmitError::Failed(_, Error::MissingParameterSet))
    ));
}

fn generator(mut seed: u32) -> impl FnMut(usize) -> usize {
    move |limit| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as usize % limit
    }
}

#[test]
fn random_damage_never_stops_the_decoder() {
    let mut random = generator(77);
    for config in configurations() {
        let clip = clip(config, [98, 64], 24);
        for round in 0..150 {
            let mut decoder = H264Decoder::default();
            let mut frames = 0;
            for packet in &clip.packets {
                let mut packet = packet.clone();
                let mut data = packet.data.to_vec();
                match random(6) {
                    0 => {
                        let at = random(data.len());
                        data[at] ^= 1 << random(8);
                    }
                    1 => data.truncate(random(data.len())),
                    2 if round % 2 > 0 => {
                        let at = random(data.len());
                        for byte in data.iter_mut().skip(at).take(8) {
                            *byte = random(256) as u8;
                        }
                    }
                    _ => {}
                }
                packet.data = data.into();
                let _ = decoder.send(packet);
                frames += receive(&mut decoder).len();
            }
            decoder.finish().unwrap();
            frames += receive(&mut decoder).len();
            // Damaged headers can split a picture, but not without limit.
            assert!(frames <= 4 * clip.packets.len());
        }
    }
}

#[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
mod threads {
    use super::*;
    use std::{
        sync::{Mutex, mpsc},
        task::{Wake, Waker},
    };
    use wmedia_core::Threads;
    use wmedia_h264_dec::H264DecoderConfig;

    fn pool(threads: usize) -> Arc<rayon_core::ThreadPool> {
        let builder = rayon_core::ThreadPoolBuilder::new();
        Arc::new(builder.num_threads(threads).build().unwrap())
    }

    fn decoder(pool: &Arc<rayon_core::ThreadPool>, pictures: Option<u8>) -> H264Decoder {
        let mut config = H264DecoderConfig::default();
        config.threads = Threads::pool(pool.clone());
        config.threads.pictures = pictures;
        H264Decoder::new(config)
    }

    fn same(a: &[Frame<Yuv420p>], b: &[Frame<Yuv420p>]) -> bool {
        let all = |f: &Frame<Yuv420p>| (f.pts, f.damaged, decoded(f));
        a.iter().map(all).eq(b.iter().map(all))
    }

    #[test]
    fn sessions_sharing_a_pool_keep_their_own_picture_limits() {
        let packets = clip(config(EncodingMode::ZeroLatency), [64, 64], 8).packets;
        let expected = decode(packets.iter().cloned());
        let pool = pool(4);
        // Keep every worker busy so neither session can complete a
        // picture while we check backpressure. Dropping the senders
        // releases the workers even if an assertion fails.
        let gates = [(); 4].map(|_| {
            let (ready, started) = mpsc::channel();
            let (go, gate) = mpsc::channel::<()>();
            pool.spawn(move || {
                let _ = ready.send(());
                let _ = gate.recv();
            });
            started.recv_timeout(Duration::from_secs(20)).unwrap();
            go
        });
        let mut sessions = [(decoder(&pool, None), 5), (decoder(&pool, Some(4)), 4)];
        for (session, limit) in &mut sessions {
            for packet in &packets[..*limit] {
                session.send(packet.clone()).unwrap();
            }
            assert!(matches!(
                session.send(packets[*limit].clone()),
                Err(SubmitError::Full(_))
            ));
        }
        drop(gates);
        for (session, limit) in sessions {
            let frames = decode_with(session, packets[limit..].iter().cloned());
            assert!(same(&frames, &expected));
        }
    }

    #[test]
    fn threads_do_not_change_the_frames() {
        let pools = [1, 3, 8].map(pool);
        for config in configurations() {
            let packets = clip(config, [178, 98], 24).packets;
            let expected = decode(packets.iter().cloned());
            for pool in &pools {
                for pictures in [None, Some(0), Some(1), Some(5)] {
                    let frames = decode_with(decoder(pool, pictures), packets.iter().cloned());
                    assert!(same(&frames, &expected), "{pictures:?}");
                }
                // A caller on the only thread of the pool must not wait for
                // itself.
                let frames = pool.install(|| decode_with(decoder(pool, None), packets.clone()));
                assert!(same(&frames, &expected));
            }
        }
    }

    #[test]
    fn threads_do_not_change_damaged_frames() {
        let pool = pool(4);
        let mut random = generator(5);
        for config in configurations() {
            let clip = clip(config, [98, 64], 24);
            for _ in 0..60 {
                let mut packets = clip.packets.clone();
                for packet in &mut packets {
                    let mut data = packet.data.to_vec();
                    // Leave the start code and the type of the first unit.
                    let at = 6 + random(data.len() - 6);
                    match random(8) {
                        0 => data[at] ^= 1 << random(8),
                        1 => data.truncate(at),
                        _ => {}
                    }
                    packet.data = data.into();
                }
                let run = |mut decoder: H264Decoder| {
                    let mut frames = Vec::new();
                    for packet in &packets {
                        let _ = send(&mut decoder, packet.clone(), &mut frames);
                    }
                    frames.extend(finish(&mut decoder));
                    frames
                };
                let expected = run(H264Decoder::default());
                assert!(same(&run(decoder(&pool, None)), &expected));
            }
        }
    }

    #[test]
    fn a_decoder_can_be_reset_or_dropped_while_threads_work() {
        let pool = pool(3);
        let clip = clip(config(EncodingMode::ZeroLatency), [178, 98], 12);
        let expected = decode(clip.packets.iter().cloned());
        let mut decoder = decoder(&pool, None);
        for count in [1, 2, 3, 3] {
            for packet in &clip.packets[..count] {
                decoder.send(packet.clone()).unwrap();
            }
            decoder.reset().unwrap();
        }
        let frames = decode_with(decoder, clip.packets.iter().cloned());
        assert!(same(&frames, &expected));
        let mut decoder = self::decoder(&pool, None);
        decoder.send(clip.packets[0].clone()).unwrap();
        decoder.send(clip.packets[1].clone()).unwrap();
        drop(decoder);
    }

    struct Bell(Mutex<mpsc::Sender<()>>);

    impl Wake for Bell {
        fn wake(self: Arc<Self>) {
            let _ = self.0.lock().unwrap().send(());
        }
    }

    #[test]
    fn calls_do_not_block_and_the_waker_tells_about_progress() {
        const SECONDS: Duration = Duration::from_secs(20);
        let clip = clip(config(EncodingMode::ZeroLatency), [64, 64], 3);
        let expected = decode(clip.packets.iter().cloned());
        let [a, b, c] = <[_; 3]>::try_from(clip.packets).unwrap();
        // The only thread is busy until told otherwise.
        let pool = pool(1);
        let (go, gate) = mpsc::channel::<()>();
        pool.spawn(move || _ = gate.recv());
        let mut decoder = decoder(&pool, Some(2));
        let (bell, rings) = mpsc::channel();
        decoder.set_waker(&Waker::from(Arc::new(Bell(Mutex::new(bell)))));

        assert!(matches!(decoder.receive(), Ok(Output::NeedInput)));
        assert!(!decoder.wait(SECONDS), "there is nothing to wait for");
        decoder.send(a).unwrap();
        assert!(matches!(decoder.receive(), Ok(Output::Pending)));
        decoder.send(b).unwrap();
        let Err(SubmitError::Full(c)) = decoder.send(c) else {
            panic!("two pictures are in work");
        };
        assert!(matches!(decoder.receive(), Ok(Output::Pending)));
        assert!(!decoder.wait(Duration::from_millis(5)));
        assert!(rings.try_recv().is_err());

        // Without another packet the frames come as soon as they are done.
        go.send(()).unwrap();
        let mut frames = Vec::new();
        while frames.len() < 2 {
            rings.recv_timeout(SECONDS).unwrap();
            frames.extend(receive(&mut decoder));
        }
        assert!(matches!(decoder.receive(), Ok(Output::NeedInput)));
        decoder.send(c).unwrap();
        decoder.finish().unwrap();
        assert!(decoder.wait(SECONDS));
        frames.extend(receive(&mut decoder));
        assert!(matches!(decoder.receive(), Ok(Output::End)));
        assert!(same(&frames, &expected));
    }
}
