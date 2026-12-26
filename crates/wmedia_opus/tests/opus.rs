//! Session contract, positions, lost packets and hostile input.
use rusty_opus::{
    Application, Bandwidth, OpusEncoder as Raw, SignalType, repacketizer::Repacketizer,
};
use std::sync::Arc;
use wmedia_core::{
    Audio, CodecId, Decoder, Encoder, Output, Packet, PacketFlags, PacketTiming, PcmBlock, Session,
    StreamDesc, SubmitError, TimeBase, Timestamp,
};
use wmedia_opus::{Error, Mode, Opus, OpusDecoder, OpusEncoder, OpusHead, PRIMING, PacketInfo};

const FRAME: usize = 960;

fn media(rate: u32, channels: u32) -> Audio {
    Audio {
        sample_rate: rate.try_into().unwrap(),
        channels: channels.try_into().unwrap(),
    }
}

// A chord with a slow swell, different in each channel.
fn music(channels: usize, frames: usize) -> Vec<f32> {
    (0..frames * channels)
        .map(|i| {
            let (n, c) = (i / channels, i % channels);
            let t = n as f32 / 48_000.;
            let tone = |f: f32| (t * f * std::f32::consts::TAU).sin();
            let swell = 0.6 + 0.4 * (t * 9.).sin();
            0.2 * swell * (tone(220.) + 0.6 * tone(277.2) + 0.3 * tone(1320. + 110. * c as f32))
        })
        .collect()
}

// Harmonics of a gliding pitch in syllables, about like a voice. The right side
// is quieter.
fn speech(channels: usize, frames: usize) -> Vec<f32> {
    let one = |i: usize| {
        let turns = (i / channels) as f32 / 48_000. * std::f32::consts::TAU;
        let pitch = 140. * turns + 19. * (1.3 * turns).sin();
        let voice: f32 = (1..20).map(|h| (pitch * h as f32).sin() / h as f32).sum();
        let side = if i.is_multiple_of(channels) {
            0.15
        } else {
            0.09
        };
        side * voice * (0.55 - 0.45 * (3. * turns).cos())
    };
    (0..frames * channels).map(one).collect()
}

fn encode(e: &mut OpusEncoder, pcm: &[f32], block: usize) -> Vec<Packet<Audio>> {
    let media = e.stream().media;
    let mut out = Vec::new();
    let mut input = pcm.chunks(block * media.channels.get() as usize);
    loop {
        match e.receive().unwrap() {
            Output::Ready(p) => out.push(p),
            Output::NeedInput => match input.next() {
                Some(b) => e
                    .send(PcmBlock::from_interleaved(media, b).unwrap())
                    .unwrap(),
                None => e.finish().unwrap(),
            },
            Output::End => return out,
            Output::Pending => panic!("synchronous session"),
        }
    }
}

fn blocks(d: &mut OpusDecoder) -> Vec<PcmBlock> {
    let mut out = Vec::new();
    while let Output::Ready(b) = d.receive().unwrap() {
        out.push(b);
    }
    out
}

fn decode(d: &mut OpusDecoder, packets: &[Packet<Audio>]) -> Vec<PcmBlock> {
    let one = |p: &Packet<Audio>| {
        d.send(p.clone()).unwrap();
        blocks(d)
    };
    packets.iter().flat_map(one).collect()
}

fn channel(blocks: &[PcmBlock], index: usize) -> Vec<f32> {
    let samples = blocks.iter().map(|b| b.channel(index).unwrap());
    samples.collect::<Vec<_>>().concat()
}

fn snr(clean: &[f32], other: &[f32]) -> f64 {
    assert_eq!(clean.len(), other.len());
    let sum = |f: &dyn Fn(f64, f64) -> f64| -> f64 {
        let pairs = clean.iter().zip(other);
        pairs.map(|(&a, &b)| f(a.into(), b.into())).sum()
    };
    10. * (sum(&|a, _| a * a) / sum(&|a, b| (a - b).powi(2)).max(1e-20)).log10()
}

// Packets from the library itself, which can do more than our encoder.
fn raw(channels: usize, bitrate: i32, frame: usize, voice: bool, copies: bool) -> Vec<Vec<u8>> {
    let application = if voice {
        Application::Voip
    } else {
        Application::Audio
    };
    let mut e = Raw::new(48_000, channels, application).unwrap();
    e.bitrate_bps = bitrate;
    if voice {
        e.signal_type = Some(SignalType::Voice);
    }
    if copies {
        (e.use_inband_fec, e.packet_loss_perc) = (true, 20);
        // Without this 60 ms can become a packet of three frames.
        e.force_bandwidth = Some(Bandwidth::Wideband);
    }
    let pcm = if copies {
        speech(channels, frame * 200)
    } else {
        music(channels, frame * 50)
    };
    let mut data = [0; 4000];
    pcm.chunks(frame * channels)
        .map(|x| {
            let n = e.encode(x, frame, &mut data).unwrap();
            data[..n].to_vec()
        })
        .collect()
}

fn packet(stream: &Arc<StreamDesc<Audio>>, data: &[u8], pts: Option<i64>) -> Packet<Audio> {
    Packet {
        stream: stream.clone(),
        data: data.to_vec().into(),
        timing: PacketTiming {
            pts,
            ..Default::default()
        },
        flags: PacketFlags::default(),
    }
}

fn described(head: OpusHead, time_base: TimeBase) -> Arc<StreamDesc<Audio>> {
    StreamDesc::for_codec::<Opus>(&head, time_base)
}

fn samples() -> TimeBase {
    TimeBase::new(1, 48_000).unwrap()
}

#[test]
fn encoder_contract_and_positions() {
    fn sendable<T: Send>(_: &T) {}
    let format = media(48_000, 2);
    let mut e = OpusEncoder::new(format, 96_000).unwrap();
    sendable(&e);
    let head = OpusHead::read(&e.stream().codec.init_data).unwrap();
    assert_eq!((head.media(), head.pre_skip), (format, 120));
    let pcm = music(2, 10_000);
    let whole = encode(&mut e, &pcm, FRAME);
    // 10000 samples and the priming.
    assert_eq!(whole.len(), 11);
    for (i, p) in whole.iter().enumerate() {
        let pts = i as i64 * 960 - i64::from(PRIMING);
        assert_eq!(p.timing.pts, Some(pts));
        assert_eq!(p.timing.duration, Some(960));
        let info = PacketInfo::read(&p.data).unwrap();
        assert_eq!((info.mode, info.samples()), (Mode::Celt, 960));
    }
    let block = PcmBlock::from_interleaved(format, &pcm).unwrap();
    assert!(matches!(
        e.send(block.clone()),
        Err(SubmitError::Finished(_))
    ));
    // The split into blocks does not matter, and reset forgets everything.
    for size in [1, 480, 1023, 20_000] {
        e.reset().unwrap();
        let again = encode(&mut e, &pcm, size);
        assert!(
            again
                .iter()
                .map(|p| &p.data)
                .eq(whole.iter().map(|p| &p.data))
        );
    }
    e.reset().unwrap();
    e.send(block.clone()).unwrap();
    assert!(matches!(e.send(block), Err(SubmitError::Full(_))));
    let mono = PcmBlock::from_interleaved(media(48_000, 1), &[0.; 10]).unwrap();
    assert!(matches!(e.send(mono), Err(SubmitError::Unsupported(_))));
    // Nothing in, nothing out.
    e.reset().unwrap();
    e.finish().unwrap();
    assert!(matches!(e.receive(), Ok(Output::End)));
    // The priming needs another packet when the input fills the last one.
    for (frames, count) in [(1, 1), (840, 1), (841, 2), (960, 2), (1800, 2), (1801, 3)] {
        e.reset().unwrap();
        assert_eq!(encode(&mut e, &pcm[..2 * frames], 500).len(), count);
    }
}

#[test]
fn positions_follow_the_first_block_and_gaps_are_refused() {
    let format = media(48_000, 1);
    let mut e = OpusEncoder::new(format, 64_000).unwrap();
    let millis = TimeBase::new(1, 1000).unwrap();
    let block = |ticks, time_base| {
        let mut b = PcmBlock::from_planar(format, &[&[0.1; 240]]).unwrap();
        b.pts = Some(Timestamp { ticks, time_base });
        b
    };
    e.send(block(1_000_000, samples())).unwrap();
    for ticks in [1_000_239, 1_000_241, 0] {
        let Err(SubmitError::Failed(_, error)) = e.send(block(ticks, samples())) else {
            panic!("expected a gap")
        };
        assert_eq!(error, Error::Discontinuity);
    }
    e.send(block(1_000_240, samples())).unwrap();
    // 1000480 samples are 20843.3 ms. A coarse clock may round that.
    e.send(block(20_843, millis)).unwrap();
    assert!(e.send(block(20_860, millis)).is_err());
    e.finish().unwrap();
    let Output::Ready(first) = e.receive().unwrap() else {
        panic!()
    };
    assert_eq!(first.timing.pts, Some(1_000_000 - 120));
    e.reset().unwrap();
    for ticks in [i64::MAX, i64::MIN] {
        assert!(matches!(
            e.send(block(ticks, samples())),
            Err(SubmitError::Failed(_, Error::Timestamp))
        ));
    }
    e.send(block(-500, samples())).unwrap();
}

#[test]
fn unsupported_settings_are_refused() {
    let refused =
        |rate, channels, bitrate| match OpusEncoder::new(media(rate, channels), bitrate).err() {
            Some(Error::Unsupported { setting } | Error::Invalid { setting, .. }) => setting,
            other => panic!("{other:?}"),
        };
    assert_eq!(refused(44_100, 2, 96_000), "this sample rate");
    assert_eq!(refused(48_000, 3, 96_000), "more than two channels");
    assert_eq!(refused(48_000, 1, 63_999), "bitrate");
    assert_eq!(refused(48_000, 2, 510_001), "bitrate");
    assert!(OpusDecoder::new(media(44_100, 2)).is_err());
    assert!(OpusDecoder::new(media(48_000, 3)).is_err());
}

#[test]
fn sound_returns_at_its_position() {
    for channels in [1, 2] {
        for bitrate in [64_000, 96_000, 510_000] {
            let pcm = music(channels, 48_000);
            let format = media(48_000, channels as u32);
            let packets = encode(&mut OpusEncoder::new(format, bitrate).unwrap(), &pcm, FRAME);
            let mut d = OpusDecoder::new(format).unwrap();
            let out = decode(&mut d, &packets);
            assert_eq!(out[0].pts.unwrap().ticks, -120);
            for c in 0..channels {
                let input: Vec<f32> = pcm.iter().skip(c).step_by(channels).copied().collect();
                let sound = channel(&out, c);
                // Where the position says, and not one sample beside it.
                let at = |delay: usize| snr(&input[..40_000], &sound[delay..][..40_000]);
                let best = at(120);
                assert!(best > 15., "{channels} {bitrate}: {best:.1} dB");
                assert!(best > at(119) && best > at(121));
            }
        }
    }
}

#[test]
fn speech_and_difficult_input_keep_the_mode_and_the_rate() {
    let noise = |n: usize| ((n as u32).wrapping_mul(2_654_435_761) >> 8) as f32 / 8e6 - 1.;
    type Signal = fn(usize, f32) -> f32;
    let inputs: [(&str, Signal); 6] = [
        ("silence", |_, _| 0.),
        ("noise", |_, r| r),
        // Pulses through a resonance, about like a voice.
        ("voice", |n, _| {
            let t = (n % 400) as f32;
            0.6 * (-t / 60.).exp() * (t * 0.08).sin() * ((n / 9600) % 2) as f32
        }),
        ("square", |n, _| if (n / 50) % 2 == 0 { 1. } else { -1. }),
        ("beyond full scale", |_, r| r * 1e9),
        ("not numbers", |n, r| match n % 700 {
            0 => f32::NAN,
            1 => f32::INFINITY,
            2 => f32::NEG_INFINITY,
            3 => f32::MIN_POSITIVE / 2.,
            _ => r * 0.3,
        }),
    ];
    for (name, f) in inputs {
        for (channels, bitrate) in [(1, 64_000), (2, 64_000), (2, 96_000), (2, 510_000)] {
            let format = media(48_000, channels);
            let pcm: Vec<f32> = (0..48_000)
                .flat_map(|n| (0..channels).map(move |_| f(n, noise(n))))
                .collect();
            let packets = encode(&mut OpusEncoder::new(format, bitrate).unwrap(), &pcm, 960);
            let bytes: usize = packets.iter().map(|p| p.data.len()).sum();
            let rate = bytes as f64 * 8. * 50. / packets.len() as f64;
            assert!(rate < f64::from(bitrate) * 1.2, "{name}: {rate:.0} bit/s");
            for p in &packets {
                assert_eq!(PacketInfo::read(&p.data).unwrap().mode, Mode::Celt);
            }
            let out = decode(&mut OpusDecoder::new(format).unwrap(), &packets);
            assert!(channel(&out, 0).iter().all(|v| v.is_finite()), "{name}");
        }
    }
}

#[test]
fn decoder_contract() {
    fn sendable<T: Send>(_: &T) {}
    let format = media(48_000, 2);
    let packets = encode(
        &mut OpusEncoder::new(format, 96_000).unwrap(),
        &music(2, 9_000),
        960,
    );
    let mut d = OpusDecoder::new(format).unwrap();
    sendable(&d);
    assert_eq!(d.media(), format);
    let first = decode(&mut d, &packets);
    d.send(packets[0].clone()).unwrap();
    assert!(matches!(
        d.send(packets[1].clone()),
        Err(SubmitError::Full(_))
    ));
    d.finish().unwrap();
    assert!(matches!(
        d.send(packets[1].clone()),
        Err(SubmitError::Finished(_))
    ));
    assert_eq!(blocks(&mut d).len(), 1);
    assert!(matches!(d.receive(), Ok(Output::End)));
    d.reset().unwrap();
    assert!(matches!(d.receive(), Ok(Output::NeedInput)));
    assert_eq!(channel(&decode(&mut d, &packets), 1), channel(&first, 1));
    // Other formats, and a description that cannot be read.
    let mut other = StreamDesc::clone(&packets[0].stream);
    other.codec.codec = CodecId("aac");
    let wrong = packet(&Arc::new(other.clone()), &packets[0].data, None);
    assert!(matches!(d.send(wrong), Err(SubmitError::Unsupported(_))));
    other.codec.codec = CodecId("opus");
    other.codec.init_data = b"Opus"[..].into();
    let wrong = packet(&Arc::new(other), &packets[0].data, None);
    assert!(matches!(
        d.send(wrong),
        Err(SubmitError::Failed(_, Error::Truncated))
    ));
}

#[test]
fn positions_and_gain_come_from_the_stream() {
    let data = raw(2, 96_000, FRAME, false, false);
    let head = OpusHead::new(2).unwrap();
    let mut d = OpusDecoder::new(media(48_000, 2)).unwrap();
    let plain = described(head, samples());
    let normal: Vec<_> = data.iter().map(|p| packet(&plain, p, None)).collect();
    let normal = decode(&mut d, &normal);
    assert!(normal.iter().all(|b| b.pts.is_none()));
    d.reset().unwrap();
    // -6.02 dB, and a clock in milliseconds.
    let mut quiet = head;
    quiet.output_gain = -1541;
    let quiet = described(quiet, TimeBase::new(1, 1000).unwrap());
    let mut packets: Vec<_> = data.iter().map(|p| packet(&quiet, p, None)).collect();
    packets[0].timing.pts = Some(500);
    packets[3].timing.pts = Some(1000);
    let half = decode(&mut d, &packets);
    let at = |i: usize| half[i].pts.unwrap();
    assert_eq!(at(0).time_base, samples());
    assert_eq!(
        [0, 1, 2, 3, 4].map(|i| at(i).ticks),
        [24_000, 24_960, 25_920, 48_000, 48_960]
    );
    let twice: Vec<f32> = channel(&half, 0).iter().map(|v| v * 2.).collect();
    assert!(snr(&channel(&normal, 0), &twice) > 60.);
    packets[0].timing.pts = Some(i64::MAX);
    assert!(matches!(
        d.send(packets[0].clone()),
        Err(SubmitError::Failed(_, Error::Timestamp))
    ));
}

#[test]
fn mono_output_survives_alternating_channels() {
    let stream = described(OpusHead::new(2).unwrap(), samples());
    for (bitrate, voice) in [(64_000, false), (16_000, true)] {
        let mixed = raw(2, bitrate, FRAME, voice, false);
        let mono = raw(1, bitrate, FRAME, voice, false);
        // Runs of both kinds from two encoders.
        let packets: Vec<_> = mixed
            .iter()
            .zip(&mono)
            .enumerate()
            .map(|(i, (a, b))| packet(&stream, if i / 5 % 2 == 0 { a } else { b }, None))
            .collect();
        let stereo = decode(&mut OpusDecoder::new(media(48_000, 2)).unwrap(), &packets);
        let one = decode(&mut OpusDecoder::new(media(48_000, 1)).unwrap(), &packets);
        let average: Vec<f32> = channel(&stereo, 0)
            .iter()
            .zip(channel(&stereo, 1))
            .map(|(l, r)| (l + r) / 2.)
            .collect();
        // Speech is mixed in whole numbers, so the last bits differ.
        let limit = if voice { 60. } else { 100. };
        let same = snr(&average, &channel(&one, 0));
        assert!(same > limit, "{bitrate} bit/s: {same:.1} dB");
    }
}

#[test]
fn lost_packets_are_concealed_in_time() {
    let stream = described(OpusHead::new(2).unwrap(), samples());
    let packets: Vec<_> = raw(2, 96_000, FRAME, false, false)
        .iter()
        .enumerate()
        .map(|(i, p)| packet(&stream, p, Some(i as i64 * 960)))
        .collect();
    let mut d = OpusDecoder::new(media(48_000, 2)).unwrap();
    // Before the first packet there is only silence.
    d.lost(120).unwrap();
    let silence = blocks(&mut d);
    assert_eq!((silence.len(), silence[0].frames()), (1, 120));
    assert_eq!(silence[0].channel(0), Some(&[0.; 120][..]));
    d.reset().unwrap();
    let clean = decode(&mut d, &packets);
    for early in [false, true] {
        d.reset().unwrap();
        let mut out = decode(&mut d, &packets[..20]);
        d.lost(480).unwrap();
        d.lost(480).unwrap();
        if early {
            // Nothing else has arrived yet.
            out.extend(blocks(&mut d));
            assert_eq!(out.len(), 21);
        }
        out.extend(decode(&mut d, &packets[21..]));
        for (i, b) in out.iter().enumerate() {
            assert_eq!(b.pts.unwrap().ticks, i as i64 * 960);
        }
        assert_eq!(out.len(), packets.len());
        let at = |i: usize| snr(clean[i].channel(0).unwrap(), out[i].channel(0).unwrap());
        assert!(at(19) > 100.);
        // The sound goes on instead of stopping, and the damage fades.
        let level = |b: &PcmBlock| b.channel(0).unwrap().iter().map(|v| v * v).sum::<f32>();
        assert!(level(&out[20]) > 0.2 * level(&clean[20]));
        assert!(at(30) > 20., "{:.1} dB", at(30));
    }
    // A long loss fades to a soft noise, in blocks of at most 120 ms.
    d.lost(48_000).unwrap();
    let long = blocks(&mut d);
    assert_eq!(long.iter().map(PcmBlock::frames).sum::<usize>(), 48_000);
    assert!(long.iter().all(|b| b.frames() <= 5760));
    let end = long.last().unwrap().channel(0).unwrap();
    let power = end.iter().map(|v| v * v).sum::<f32>() / end.len() as f32;
    assert!(power.sqrt() < 0.03, "{power}");
    assert!(matches!(d.lost(100), Err(Error::Invalid { .. })));
    // A loss at the end still counts after finish.
    d.lost(960).unwrap();
    d.finish().unwrap();
    assert_eq!(blocks(&mut d).len(), 1);
    assert!(matches!(d.receive(), Ok(Output::End)));
}

#[test]
fn the_next_packet_repairs_lost_speech() {
    let stream = described(OpusHead::new(2).unwrap(), samples());
    // Channels, samples of a frame and frames of a packet.
    for (channels, frame, frames) in [
        (1, 480, 1),
        (1, 960, 1),
        (1, 1920, 1),
        (1, 2880, 1),
        (2, 960, 1),
        (2, 2880, 1),
        (1, 960, 2),
        (2, 960, 2),
    ] {
        let length = frame * frames;
        let data = raw(channels, 16_000 * channels as i32, frame, true, true);
        let packets: Vec<_> = data
            .chunks_exact(frames)
            .map(|parts| {
                let mut join = Repacketizer::new();
                parts.iter().for_each(|p| join.cat(p).unwrap());
                packet(&stream, &join.out().unwrap(), None)
            })
            .collect();
        for p in &packets {
            let info = PacketInfo::read(&p.data).unwrap();
            assert_ne!(info.mode, Mode::Celt);
            assert_eq!(
                (info.stereo, info.frames, usize::from(info.frame_samples)),
                (channels == 2, frames as u8, frame)
            );
        }
        let mut d = OpusDecoder::new(media(48_000, channels as u32)).unwrap();
        let clean = channel(&decode(&mut d, &packets), 0);
        // Lose some packets before every fifth one. The copy is that of the last
        // lost frame. If nothing else has arrived yet, there is no copy.
        let mut run = |lost: usize, early: bool| {
            d.reset().unwrap();
            let (mut out, mut ends) = (Vec::new(), Vec::new());
            for (i, p) in packets.iter().enumerate() {
                if i >= 5 && i % 5 >= 5 - lost {
                    d.lost(length as u32).unwrap();
                    if early {
                        out.extend(blocks(&mut d));
                    }
                } else {
                    if i >= 5 && i % 5 == 0 {
                        ends.push(i * length);
                    }
                    out.extend(decode(&mut d, std::slice::from_ref(p)));
                }
            }
            out.extend(blocks(&mut d));
            let out = channel(&out, 0);
            assert_eq!(out.len(), clean.len());
            let copies = |x: &[f32]| -> Vec<f32> {
                let parts = ends.iter().skip(1).map(|&end| &x[end - frame..end]);
                parts.collect::<Vec<_>>().concat()
            };
            snr(&copies(&clean), &copies(&out))
        };
        for lost in [1, 3] {
            let (with, without) = (run(lost, false), run(lost, true));
            // Behind a longer concealment the phase is off, so the gain is small.
            let gain = if lost * frames == 1 { 2. } else { 0. };
            assert!(
                with > without + gain,
                "{channels} channels, {frames} x {frame}, {lost} lost: {with:.1} and {without:.1} dB"
            );
        }
    }
}

#[test]
fn damaged_packets_never_stop_the_session() {
    let mut s = 0x2545_f491_4f6c_dd1du64;
    let mut random = |n: usize| {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        (s >> 11) as usize % n
    };
    let stream = described(OpusHead::new(2).unwrap(), samples());
    let good = [
        raw(2, 96_000, 960, false, false),
        raw(1, 24_000, 960, true, true),
        raw(2, 24_000, 2880, true, true),
        raw(1, 64_000, 120, false, false),
    ];
    let (mut refused, mut accepted) = (0, 0);
    for round in 0..200 {
        let mut d = OpusDecoder::new(media(48_000, 1 + round % 2)).unwrap();
        for p in &good[random(4)] {
            let mut data = p.clone();
            match random(8) {
                0 => data.truncate(random(p.len())),
                1 => {
                    let at = random(p.len());
                    data[at] ^= 1 << random(8);
                }
                2 => data = (0..random(300)).map(|_| random(256) as u8).collect(),
                3 => d.lost(120 * random(30) as u32).unwrap(),
                _ => {}
            }
            let intact = data == *p;
            match d.send(packet(&stream, &data, None)) {
                Ok(()) => accepted += 1,
                Err(SubmitError::Failed(back, Error::Damaged)) if !intact => {
                    assert_eq!(&back.data[..], data);
                    refused += 1;
                    d.lost(960).unwrap();
                }
                other => panic!("{other:?}"),
            }
            for b in blocks(&mut d) {
                assert!(b.channel(0).unwrap().iter().all(|v| v.is_finite()));
            }
        }
    }
    assert!(refused > 100 && accepted > 1000);
}
