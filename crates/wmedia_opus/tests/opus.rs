//! Session contract, positions, lost packets and hostile input.
#[path = "opus/settings.rs"]
mod settings;

use std::sync::Arc;
use wmedia_core::{
    Audio, CodecId, Decoder, Encoder, Output, Packet, PacketFlags, PacketTiming, PcmBlock, Session,
    StreamDesc, SubmitError, TimeBase, Timestamp,
};
use wmedia_opus::{Bandwidth, ChannelMode, Fec, FrameDuration, OpusEncoderConfig, OpusPacket};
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

// Stateful sequences for the session tests. Fixed, independently encoded
// pulse packets below also check the decoder against scalar libopus.
fn raw(channels: usize, bitrate: u32, frame: usize, voice: bool, copies: bool) -> Vec<Vec<u8>> {
    let mut config = if voice {
        OpusEncoderConfig::voice(bitrate)
    } else {
        OpusEncoderConfig::low_delay(bitrate)
    };
    config.frame_duration = match frame {
        120 => FrameDuration::Ms2_5,
        480 => FrameDuration::Ms10,
        960 => FrameDuration::Ms20,
        1920 => FrameDuration::Ms40,
        2880 => FrameDuration::Ms60,
        _ => unreachable!(),
    };
    if channels == 2 {
        config.channels = ChannelMode::Stereo;
    }
    if voice {
        config.bandwidth = Some(Bandwidth::Wide);
    }
    if copies {
        config.fec = Fec::On;
        config.packet_loss_percent = 20;
    }
    let mut encoder = OpusEncoder::with_config(media(48_000, channels as u32), config).unwrap();
    let pcm = if copies {
        speech(channels, frame * 200)
    } else {
        music(channels, frame * 50)
    };
    encode(&mut encoder, &pcm, frame)
        .into_iter()
        .take(pcm.len() / (channels * frame))
        .map(|p| p.data.to_vec())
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

fn speech_and_copy() -> (&'static [u8], &'static [u8]) {
    // Scalar libopus 1.6.1, two 10 ms speech packets with LBRR enabled.
    let plain = &[
        32, 131, 15, 194, 188, 198, 179, 41, 239, 164, 200, 218, 228, 191, 159,
    ][..];
    let copy = &[
        32, 196, 85, 66, 188, 198, 179, 38, 155, 85, 205, 178, 64, 81, 246, 213, 30, 253, 107, 112,
        252, 18, 193, 184,
    ][..];
    (plain, copy)
}

#[test]
fn a_new_stream_gain_starts_with_the_following_packet() {
    // Scalar libopus 1.6.1, every 120th sample after applying OpusHead gain.
    // Keep one signed 16-bit step for rounding.
    let check = |d: &mut OpusDecoder, range, samples: [i32; 4]| {
        let Output::Ready(b) = d.receive().unwrap() else {
            panic!()
        };
        assert_eq!(b.frames(), 480);
        assert_eq!(d.final_range(), range);
        for (i, expected) in samples.into_iter().enumerate() {
            let actual = b.channel(0).unwrap()[120 * i + 119] * 32768.;
            assert!(
                (actual - expected as f32).abs() <= 1.,
                "{actual} vs {expected}"
            );
        }
    };
    let (plain, copy) = speech_and_copy();
    let mut head = OpusHead::new(1).unwrap();
    let mut d = OpusDecoder::new(head.media()).unwrap();
    d.send(packet(&described(head, samples()), plain, Some(0)))
        .unwrap();
    check(&mut d, 0x7fea2a00, [32, -224, -2013, 454]);
    d.lost(960).unwrap();
    head.output_gain = -1541;
    d.send(packet(&described(head, samples()), copy, Some(1440)))
        .unwrap();
    d.lost(480).unwrap();
    // Both the concealed and the recovered 10 ms precede the new gain.
    check(&mut d, 0, [-101, 276, 10, 13]);
    check(&mut d, 0x16296a25, [74, -560, -3754, -102]);
    check(&mut d, 0x056c03d8, [-7, 1008, 64, 78]);
    check(&mut d, 0, [-753, -216, 170, 354]);

    // After reset the first supplied OpusHead also governs its copy.
    d.reset().unwrap();
    head.output_gain = 1541;
    d.lost(480).unwrap();
    d.send(packet(&described(head, samples()), copy, Some(480)))
        .unwrap();
    check(&mut d, 0x16296a25, [190, -1348, -8711, -24]);
    check(&mut d, 0x056c03d8, [120, 5399, 292, 236]);
}

#[test]
fn an_unusable_copy_keeps_the_same_playout_as_immediate_concealment() {
    let (plain, copy) = speech_and_copy();
    let joined = OpusPacket::join(&[plain, copy]).unwrap();
    let celt = &[0xfc, 0xff, 0xfe][..];
    let stream = described(OpusHead::new(2).unwrap(), samples());
    for channels in [1, 2] {
        let mut d = OpusDecoder::new(media(48_000, channels)).unwrap();
        for (prior, next, loss) in [
            (None, plain, 480),
            (Some(plain), joined.as_slice(), 960), // Only the second frame has a copy.
            (Some(plain), &[32, 0x40][..], 960),   // A one-byte frame runs PLC.
            (Some(celt), copy, 960),               // SILK cannot recover a CELT loss.
            (Some(plain), copy, 120),              // The gap cannot hold a whole copy.
        ] {
            let mut play = |wait| {
                d.reset().unwrap();
                if let Some(data) = prior {
                    decode(
                        &mut d,
                        &[packet(
                            &stream,
                            data,
                            Some(-i64::from(PacketInfo::read(data).unwrap().samples())),
                        )],
                    );
                }
                d.lost(loss).unwrap();
                let following = packet(&stream, next, Some(i64::from(loss)));
                if wait {
                    d.send(following.clone()).unwrap();
                }
                let Output::Ready(gap) = d.receive().unwrap() else {
                    panic!()
                };
                assert_eq!(gap.frames(), loss as usize);
                assert_eq!(d.final_range(), 0);
                assert_eq!(d.last_source(), Some(wmedia_opus::DecodeSource::Plc));
                if !wait {
                    d.send(following).unwrap();
                }
                let Output::Ready(after) = d.receive().unwrap() else {
                    panic!()
                };
                assert_eq!(after.pts.unwrap().ticks, i64::from(loss));
                assert_eq!(d.last_source(), Some(wmedia_opus::DecodeSource::Packet));
                [gap, after]
            };
            let early = play(false);
            let queued = play(true);
            for c in 0..channels as usize {
                assert_eq!(channel(&early, c), channel(&queued, c));
            }
        }
    }
}

#[test]
fn a_copy_can_cover_only_one_channel_or_part_of_a_long_frame() {
    let stream = described(OpusHead::new(2).unwrap(), samples());
    let mut d = OpusDecoder::new(stream.media).unwrap();
    // Final ranges from scalar libopus 1.6.1 with decode_fec=1. The short
    // synthetic frames signal just the side or just the middle. The 40 ms
    // speech packet protects only the second half of the preceding frame.
    for (data, range) in [
        (&[0x44, 0x10, 0][..], 0x03dc24ac),
        (&[0x44, 0x40, 0][..], 0x16bed0ec),
        (
            &[
                80, 234, 133, 125, 30, 113, 146, 165, 188, 109, 7, 244, 126, 41, 130, 212, 221, 14,
                235, 122, 180, 40, 221, 127, 6, 31, 244, 216, 30, 146, 153, 83, 152, 89, 78, 127,
                251, 160, 163, 16, 217, 108, 170, 28, 252, 116, 164, 164, 42, 94, 14, 222, 207,
                220, 41, 40, 144, 214, 190, 196, 165, 219, 45, 67, 229, 96, 215, 62, 218, 155, 164,
                122, 74, 206,
            ][..],
            0x1febbd90,
        ),
    ] {
        d.reset().unwrap();
        let loss = PacketInfo::read(data).unwrap().samples();
        d.lost(loss).unwrap();
        d.send(packet(&stream, data, Some(i64::from(loss))))
            .unwrap();
        let Output::Ready(repaired) = d.receive().unwrap() else {
            panic!()
        };
        assert_eq!(d.final_range(), range);
        assert_eq!(d.last_source(), Some(wmedia_opus::DecodeSource::Fec));
        if loss == 1920 {
            let samples = repaired.channel(0).unwrap();
            assert!(samples[..960].iter().all(|&s| s == 0.));
            assert_eq!(samples[1199] * 32768., 27.);
        }
        assert_eq!(blocks(&mut d).len(), 1);
        d.reset().unwrap();
        assert_eq!(d.last_source(), None);
    }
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
        let data = raw(channels, 20_000 * channels as u32, frame, true, true);
        let packets: Vec<_> = data
            .chunks_exact(frames)
            .map(|parts| {
                let pieces: Vec<_> = parts.iter().map(Vec::as_slice).collect();
                packet(&stream, &OpusPacket::join(&pieces).unwrap(), None)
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
                for channel in 0..b.media().channels.get() {
                    assert!(
                        b.channel(channel as usize)
                            .unwrap()
                            .iter()
                            .all(|v| v.abs() <= 8.)
                    );
                }
            }
        }
    }
    assert!(refused > 100 && accepted > 1000);
}

#[test]
fn losses_drain_in_order_and_end_is_terminal() {
    let stream = described(OpusHead::new(2).unwrap(), samples());
    let mut d = OpusDecoder::new(stream.media).unwrap();
    let silence = |pts| packet(&stream, &[0xfc, 0xff, 0xfe], Some(pts));
    d.send(silence(-960)).unwrap();
    d.lost(480_000).unwrap();
    assert!(matches!(
        d.send(silence(480_000)),
        Err(SubmitError::Full(_))
    ));
    let Output::Ready(first) = d.receive().unwrap() else {
        panic!()
    };
    assert_eq!(first.pts.unwrap().ticks, -960);
    // A bad size table must leave the loss and the preceding clock intact.
    let bad = packet(&stream, &[0xfe, 252], Some(4));
    assert!(
        matches!(d.send(bad), Err(SubmitError::Failed(p, Error::Damaged)) if p.data[..] == [0xfe, 252])
    );
    d.send(silence(480_000)).unwrap();
    d.lost(120).unwrap();
    d.finish().unwrap();
    d.finish().unwrap();
    assert_eq!(d.lost(120), Err(Error::Finished));
    let mut at = 0;
    let mut count = 0;
    while let Output::Ready(block) = d.receive().unwrap() {
        assert!(block.frames() <= 5760);
        assert_eq!(block.pts.unwrap().ticks, at);
        at += block.frames() as i64;
        count += 1;
    }
    assert_eq!((at, count), (481_080, 86));
    assert!(matches!(d.receive(), Ok(Output::End)));
    assert_eq!(d.lost(120), Err(Error::Finished));
    assert!(matches!(d.receive(), Ok(Output::End)));
    d.reset().unwrap();
    // The largest representable loss must take constant space, even with
    // a following packet. Reset before draining the other 24 hours.
    let max = u32::MAX / 120 * 120;
    d.lost(max).unwrap();
    assert_eq!(d.lost(120), Err(Error::Range));
    d.send(silence(i64::from(max))).unwrap();
    assert!(matches!(
        d.receive(),
        Ok(Output::Ready(b)) if b.frames() == 5760 && b.pts.unwrap().ticks == 0
    ));
    d.reset().unwrap();
    assert!(matches!(d.receive(), Ok(Output::NeedInput)));
}

#[test]
fn the_first_timestamp_can_anchor_a_queued_gap() {
    let stream = described(OpusHead::new(1).unwrap(), TimeBase::new(1, 1000).unwrap());
    let mut d = OpusDecoder::new(stream.media).unwrap();
    let (_, copy) = speech_and_copy();
    d.lost(12_000).unwrap();
    d.send(packet(&stream, copy, Some(200))).unwrap();
    let blocks = blocks(&mut d);
    // Two 120 ms PLC blocks, one 10 ms copy, then the 10 ms main frame.
    let offsets: Vec<_> = blocks.iter().map(|b| b.pts.unwrap().ticks).collect();
    assert_eq!(offsets, [-2400, 3360, 9120, 9600]);
    d.lost(480).unwrap();
    // An explicit discontinuity moves the packet itself. It must not
    // retroactively move a gap whose start is already known.
    d.send(packet(&stream, copy, Some(1000))).unwrap();
    for at in [10_080, 48_000] {
        let Output::Ready(block) = d.receive().unwrap() else {
            panic!()
        };
        assert_eq!(block.pts.unwrap().ticks, at);
    }
}

#[test]
fn a_large_block_keeps_backpressure_until_its_last_complete_frame() {
    let format = media(48_000, 2);
    let mut e = OpusEncoder::new(format, 96_000).unwrap();
    let pcm = music(2, FRAME * 101 + 63);
    let block = PcmBlock::from_interleaved(format, &pcm).unwrap();
    e.send(block.clone()).unwrap();
    let mut out = Vec::new();
    while let Output::Ready(p) = e.receive().unwrap() {
        out.push(p);
        if out.len() < 101 {
            assert!(
                matches!(e.send(block.clone()), Err(SubmitError::Full(b)) if b.frames() == block.frames())
            );
        }
    }
    assert_eq!(out.len(), 101);
    e.finish().unwrap();
    let Output::Ready(last) = e.receive().unwrap() else {
        panic!()
    };
    out.push(last);
    assert!(matches!(e.receive(), Ok(Output::End)));
    e.reset().unwrap();
    let chunks = encode(&mut e, &pcm, 431);
    assert!(
        chunks
            .iter()
            .map(|p| &p.data)
            .eq(out.iter().map(|p| &p.data))
    );
}

// Scalar libopus 1.6.1 (no intrinsics), two synthetic pulse packets per
// configuration. VOIP 20k with 20% loss, VOIP 32k full band, low delay 64k.
// Compare every eighth of a frame on both sides, in signed 16-bit units.
#[test]
fn external_packets_are_decoded_in_sequence() {
    let mut d = OpusDecoder::new(media(48_000, 1)).unwrap();
    for (mode, channels, index, fec, range, bytes, checkpoints) in [
        (
            Mode::Silk,
            1,
            0,
            false,
            0x00ac03b2_u32,
            &[
                40, 131, 15, 222, 155, 10, 45, 183, 104, 153, 228, 232, 59, 120, 71, 131, 184, 149,
                248, 20, 54, 36, 11, 135, 209, 17, 116, 124, 151, 45, 54,
            ][..],
            &[46, -205, -2938, 404, 293, 2322, -550, -245][..],
        ),
        (
            Mode::Silk,
            1,
            1,
            true,
            0x0a501344,
            &[
                40, 196, 85, 94, 155, 10, 45, 183, 33, 70, 188, 67, 111, 61, 61, 54, 60, 74, 190,
                47, 141, 170, 61, 27, 228, 31, 67, 45, 221, 114, 79, 158, 87, 123, 163, 148, 89,
                168,
            ][..],
            &[-3300, -113, 742, 1810, 310, 2748, -1363, -330][..],
        ),
        (
            Mode::Hybrid,
            1,
            0,
            false,
            0x11611800,
            &[
                120, 130, 225, 10, 253, 88, 81, 171, 247, 78, 108, 1, 239, 96, 53, 152, 124, 240,
                47, 204, 41, 225, 180, 66, 88, 214, 77, 118, 151, 69, 76, 146, 89, 229, 146, 56,
                167, 147, 224, 229, 17, 77, 80, 21, 81, 103, 62, 156, 23, 187, 208, 68, 255, 185,
                242, 118, 176, 108, 47, 57, 132, 124,
            ][..],
            &[-23, 239, -2908, 518, 320, 2909, 94, -507][..],
        ),
        (
            Mode::Hybrid,
            1,
            1,
            false,
            0x00aa2600,
            &[
                120, 167, 93, 250, 176, 190, 65, 202, 110, 188, 245, 12, 172, 33, 161, 76, 40, 145,
                18, 252, 185, 63, 38, 24, 193, 150, 188, 81, 194, 115, 197, 93, 190, 59, 30, 35,
                91, 100, 59, 28, 240, 98, 255, 9, 98, 35, 156, 175, 150, 49, 253, 253, 157, 38,
                195, 39, 235, 192, 168,
            ][..],
            &[-3304, -398, 860, 1496, 362, 2930, -1150, -207][..],
        ),
        (
            Mode::Celt,
            2,
            0,
            false,
            0x00b12f8a,
            &[
                228, 112, 60, 40, 132, 239, 40, 81, 245, 171, 214, 173, 147, 45, 8, 125, 183, 129,
                236, 57, 122, 167, 131, 240, 238,
            ][..],
            &[
                -33, 19, -48, 96, 241, -298, 421, 81, -396, 551, -738, 266, 733, -582, 776, 270,
            ][..],
        ),
        (
            Mode::Celt,
            2,
            1,
            false,
            0x5cdca740,
            &[
                228, 159, 190, 61, 11, 195, 193, 14, 68, 16, 209, 133, 102, 29, 254, 230, 201, 142,
                192, 137, 29, 176, 118,
            ][..],
            &[
                4835, 3396, -892, -2871, -3638, -1490, 1284, 2104, 1986, 467, -1696, -1453, -881,
                42, 1422, 795,
            ][..],
        ),
    ] {
        let view = wmedia_opus::OpusPacket::parse(bytes).unwrap();
        assert_eq!((view.info().mode, view.has_fec()), (mode, fec));
        let head = OpusHead::new(channels).unwrap();
        if index == 0 {
            d = OpusDecoder::new(head.media()).unwrap();
        }
        d.send(packet(&described(head, samples()), bytes, None))
            .unwrap();
        let Output::Ready(b) = d.receive().unwrap() else {
            panic!()
        };
        assert_eq!(d.final_range(), range);
        assert_eq!(b.frames(), view.info().samples() as usize);
        for (i, &expected) in checkpoints.iter().enumerate() {
            let c = i % channels as usize;
            let at = b.frames() * (i / channels as usize + 1) / 8 - 1;
            let value = b.channel(c).unwrap()[at] * 32768.;
            assert!(
                (value - expected as f32).abs() <= 1.,
                "{mode:?} frame {index}, {at}: {value} vs {expected}"
            );
        }
    }
}
