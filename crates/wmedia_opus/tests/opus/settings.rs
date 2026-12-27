//! Check the packet, clock, reset and error contracts at the session boundary.
use super::*;
use wmedia_opus::{Application, BitrateMode, Signal};

const DURATIONS: [FrameDuration; 9] = [
    FrameDuration::Ms2_5,
    FrameDuration::Ms5,
    FrameDuration::Ms10,
    FrameDuration::Ms20,
    FrameDuration::Ms40,
    FrameDuration::Ms60,
    FrameDuration::Ms80,
    FrameDuration::Ms100,
    FrameDuration::Ms120,
];

fn next(e: &mut OpusEncoder, input: &[f32]) -> Packet<Audio> {
    e.send(PcmBlock::from_interleaved(e.stream().media, input).unwrap())
        .unwrap();
    let Output::Ready(packet) = e.receive().unwrap() else {
        panic!("a whole input packet was supplied");
    };
    packet
}

fn check(d: &mut OpusDecoder, packet: Packet<Audio>, range: u32) -> PcmBlock {
    let duration = packet.timing.duration.unwrap();
    let pts = packet.timing.pts;
    d.send(packet).unwrap();
    let Output::Ready(block) = d.receive().unwrap() else {
        panic!("missing output");
    };
    assert_eq!(d.final_range(), range);
    assert_eq!(block.frames() as u64, duration);
    assert_eq!(block.pts.map(|t| t.ticks), pts);
    assert!(matches!(d.receive(), Ok(Output::NeedInput)));
    block
}

#[test]
fn each_application_keeps_its_delay_at_every_duration() {
    for channels in [1, 2] {
        let format = media(48_000, channels as u32);
        for mut config in [
            OpusEncoderConfig::voice(24_000),
            OpusEncoderConfig::audio(48_000),
            OpusEncoderConfig::low_delay(96_000),
        ] {
            for duration in DURATIONS {
                config.frame_duration = duration;
                let mut e = OpusEncoder::with_config(format, config).unwrap();
                let mut d = OpusDecoder::new(format).unwrap();
                let delay = if config.application == Application::LowDelay {
                    120
                } else {
                    312
                };
                assert_eq!(e.lookahead(), delay);
                let head = OpusHead::read(&e.stream().codec.init_data).unwrap();
                assert_eq!(u32::from(head.pre_skip), delay);
                let n = duration.samples() as usize;
                let frames = 2 * n + 17;
                let pcm = speech(channels, frames);
                let packets = encode(&mut e, &pcm, 73);
                assert_eq!(packets.len(), (frames + delay as usize).div_ceil(n));
                e.reset().unwrap();
                assert_eq!(e.config(), config);
                assert_eq!(e.final_range(), 0);
                e.send(PcmBlock::from_interleaved(format, &pcm).unwrap())
                    .unwrap();
                e.finish().unwrap();
                for (index, expected) in packets.iter().enumerate() {
                    let Output::Ready(packet) = e.receive().unwrap() else {
                        panic!()
                    };
                    assert_eq!(packet.data, expected.data, "{config:?}");
                    let parsed = OpusPacket::parse(&packet.data).unwrap();
                    assert_eq!(parsed.info().samples(), duration.samples());
                    assert_eq!(packet.timing.duration, Some(n as u64));
                    assert_eq!(
                        packet.timing.pts,
                        Some((index * n) as i64 - i64::from(delay))
                    );
                    if n < 480 || config.application == Application::LowDelay {
                        assert_eq!(parsed.info().mode, Mode::Celt);
                    }
                    check(&mut d, packet, e.final_range());
                }
                assert!(matches!(e.receive(), Ok(Output::End)));
                d.reset().unwrap();
                assert_eq!(d.final_range(), 0);
            }
        }
    }
}

#[test]
fn network_changes_apply_to_the_next_packet_without_moving_the_clock() {
    let format = media(48_000, 2);
    let mut config = OpusEncoderConfig::voice(32_000);
    config.fec = Fec::VoiceOnly;
    let mut e = OpusEncoder::with_config(format, config).unwrap();
    let mut d = OpusDecoder::new(format).unwrap();
    let pcm = speech(2, FRAME);
    e.send(PcmBlock::from_interleaved(format, &pcm[..232]).unwrap())
        .unwrap();
    let mut other = config;
    other.frame_duration = FrameDuration::Ms10;
    assert!(e.reconfigure(other).is_err());
    assert_eq!(e.config(), config);
    e.set_bitrate(48_000).unwrap();
    e.set_packet_loss_percent(15).unwrap();
    config.bitrate = 48_000;
    config.packet_loss_percent = 15;
    assert_eq!(e.config(), config);
    let first = next(&mut e, &pcm[232..]);
    assert_eq!(first.timing.pts, Some(-312));
    check(&mut d, first, e.final_range());
    let mut pts = -312 + FRAME as i64;
    for (i, duration) in DURATIONS.into_iter().cycle().take(36).enumerate() {
        config.frame_duration = duration;
        config.fec = if duration.samples() < 480 {
            Fec::Off
        } else {
            Fec::On
        };
        config.bitrate = [24_000, 128_000, 16_000, 48_000][i % 4];
        config.complexity = (i % 11) as u8;
        config.signal = [Signal::Voice, Signal::Music, Signal::Auto][i % 3];
        config.channels = [ChannelMode::Mono, ChannelMode::Stereo, ChannelMode::Auto][i % 3];
        config.prediction = i % 2 != 0;
        config.phase_inversion = i % 4 != 0;
        config.lsb_depth = 8 + (i % 17) as u8;
        config.max_packet_bytes = Some(100);
        e.reconfigure(config).unwrap();
        let n = duration.samples();
        let packet = next(&mut e, &speech(2, n as usize));
        assert!(packet.data.len() <= 100);
        assert_eq!(packet.timing.pts, Some(pts));
        assert_eq!(packet.timing.duration, Some(u64::from(n)));
        check(&mut d, packet, e.final_range());
        pts += i64::from(n);
    }
    e.finish().unwrap();
    assert_eq!(e.set_bitrate(32_000), Err(Error::Finished));
    assert_eq!(e.set_packet_loss_percent(0), Err(Error::Finished));
    e.reset().unwrap();
    assert_eq!(e.config(), config);
    let input = speech(2, config.frame_duration.samples() as usize);
    let mut fresh = OpusEncoder::with_config(format, config).unwrap();
    assert_eq!(next(&mut e, &input).data, next(&mut fresh, &input).data);
}

#[test]
fn invalid_updates_are_atomic() {
    let format = media(48_000, 1);
    let original = OpusEncoderConfig::voice(24_000);
    let mut e = OpusEncoder::with_config(format, original).unwrap();
    let bad: &[fn(&mut OpusEncoderConfig)] = &[
        |c| c.bitrate = 5_999,
        |c| c.bitrate = 510_001,
        |c| c.complexity = 11,
        |c| c.lsb_depth = 7,
        |c| c.lsb_depth = 25,
        |c| c.packet_loss_percent = 101,
        |c| c.channels = ChannelMode::Stereo,
        |c| c.max_packet_bytes = Some(3),
        |c| {
            c.frame_duration = FrameDuration::Ms120;
            c.max_packet_bytes = Some(23);
        },
        |c| {
            c.bandwidth = Some(Bandwidth::Full);
            c.max_bandwidth = Bandwidth::Wide;
        },
        |c| {
            c.frame_duration = FrameDuration::Ms5;
            c.fec = Fec::On;
        },
        |c| {
            c.frame_duration = FrameDuration::Ms2_5;
            c.bitrate = 6_000;
        },
    ];
    for edit in bad {
        let mut config = original;
        edit(&mut config);
        assert!(matches!(
            OpusEncoder::with_config(format, config),
            Err(Error::Invalid { .. })
        ));
        assert!(matches!(e.reconfigure(config), Err(Error::Invalid { .. })));
        assert_eq!(e.config(), original);
    }
    let mut low = OpusEncoderConfig::low_delay(64_000);
    assert!(e.reconfigure(low).is_err());
    assert_eq!(e.config(), original);
    low.fec = Fec::On;
    assert!(OpusEncoder::with_config(format, low).is_err());
}

#[test]
fn constant_rate_and_payload_caps_include_all_framing() {
    let format = media(48_000, 2);
    for duration in DURATIONS {
        let n = duration.samples();
        let pcm = speech(2, n as usize);
        for (br, cap) in [
            (64_000, None),
            (510_000, Some(255)),
            (510_000, Some(1_200)),
            (96_000, Some(4 * n.div_ceil(960) as u16)),
        ] {
            let mut config = OpusEncoderConfig::audio(br);
            config.frame_duration = duration;
            config.bitrate_mode = BitrateMode::Constant;
            config.max_packet_bytes = cap;
            let mut e = OpusEncoder::with_config(format, config).unwrap();
            let mut d = OpusDecoder::new(format).unwrap();
            let target = ((br * n + 192_000) / 384_000).min(u32::from(cap.unwrap_or(u16::MAX)));
            for _ in 0..3 {
                let packet = next(&mut e, &pcm);
                assert_eq!(packet.data.len(), target as usize, "{config:?}");
                assert_eq!(OpusPacket::parse(&packet.data).unwrap().info().samples(), n);
                check(&mut d, packet, e.final_range());
            }
        }
    }
}

#[test]
fn bandwidth_ceiling_applies_to_celt_and_silk() {
    let format = media(48_000, 1);
    let pcm = speech(1, FRAME);
    for mut config in [
        OpusEncoderConfig::voice(24_000),
        OpusEncoderConfig::low_delay(96_000),
    ] {
        for limit in [
            Bandwidth::Narrow,
            Bandwidth::Medium,
            Bandwidth::Wide,
            Bandwidth::SuperWide,
            Bandwidth::Full,
        ] {
            config.max_bandwidth = limit;
            let mut e = OpusEncoder::with_config(format, config).unwrap();
            for _ in 0..5 {
                let packet = next(&mut e, &pcm);
                let parsed = OpusPacket::parse(&packet.data).unwrap();
                assert!(
                    parsed.bandwidth() <= limit,
                    "{config:?} {:?}",
                    parsed.bandwidth()
                );
            }
        }
    }
}

#[test]
fn silence_sends_refreshes_and_speech_resumes() {
    let format = media(48_000, 1);
    let mut config = OpusEncoderConfig::voice(24_000);
    config.dtx = true;
    let mut e = OpusEncoder::with_config(format, config).unwrap();
    let mut d = OpusDecoder::new(format).unwrap();
    let silence = [0.; FRAME];
    let mut short = 0;
    let mut refresh = 0;
    for i in 0..80 {
        let packet = next(&mut e, &silence);
        assert_eq!(packet.timing.pts, Some(i * 960 - 312));
        if packet.data.len() == 1 {
            assert!(e.in_dtx());
            assert_eq!(e.final_range(), 0);
            short += 1;
        } else if short != 0 {
            refresh += 1;
        }
        check(&mut d, packet, e.final_range());
    }
    assert!(short >= 50 && refresh >= 2);
    let mut active = 0;
    for input in speech(1, 10 * FRAME).as_chunks::<FRAME>().0 {
        let packet = next(&mut e, input);
        active += usize::from(packet.data.len() > 1);
        check(&mut d, packet, e.final_range());
    }
    assert!(active >= 8 && !e.in_dtx());
    e.reset().unwrap();
    assert!(!e.in_dtx());
}

#[test]
fn a_tight_byte_budget_does_not_keep_a_previous_dtx_status() {
    let format = media(48_000, 1);
    // Digital silence uses the Opus detector. A quiet nonzero input at low
    // complexity uses the detector in SILK instead.
    for level in [0., 1e-5] {
        let mut config = OpusEncoderConfig::voice(24_000);
        config.dtx = true;
        config.complexity = 5;
        config.fec = Fec::On;
        config.packet_loss_percent = 15;
        config.bitrate_mode = BitrateMode::Constant;
        let mut e = OpusEncoder::with_config(format, config).unwrap();
        for _ in 0..30 {
            next(&mut e, &[level; FRAME]);
        }
        assert!(e.in_dtx());

        config.dtx = false;
        config.frame_duration = FrameDuration::Ms40;
        config.max_packet_bytes = Some(8);
        e.reconfigure(config).unwrap();
        assert!(!e.in_dtx());
        let active = speech(1, 2 * FRAME);
        for enabled in [false, true] {
            config.dtx = enabled;
            e.reconfigure(config).unwrap();
            let p = next(&mut e, &active);
            assert_eq!(p.data.len(), 8);
            assert!(!e.in_dtx());
        }
        config.max_packet_bytes = None;
        e.reconfigure(config).unwrap();
        let p = next(&mut e, &active);
        assert_eq!(p.data.len(), 120);
        assert!(!e.in_dtx());
    }
}

#[test]
fn a_damaged_payload_cannot_drive_unbounded_pcm_into_the_mixer() {
    let stream = described(OpusHead::new(1).unwrap(), samples());
    let mut d = OpusDecoder::new(stream.media).unwrap();
    // A valid 2.5 ms TOC with invalid band energies, repeated. Unbounded
    // floating point decode exceeds 170 times full scale on packet two.
    let damaged = packet(&stream, &[0x80, 1, 1, 1, 1], None);
    let mut peak = 0.0f32;
    for _ in 0..4 {
        let output = decode(&mut d, std::slice::from_ref(&damaged));
        for sample in channel(&output, 0) {
            assert!(sample.abs() <= 8.);
            peak = peak.max(sample.abs());
        }
    }
    assert_eq!(peak, 8.);
    d.reset().unwrap();
    let mut e = OpusEncoder::with_config(stream.media, OpusEncoderConfig::voice(24_000)).unwrap();
    let packet = next(&mut e, &speech(1, FRAME));
    let b = check(&mut d, packet, e.final_range());
    assert!(b.channel(0).unwrap().iter().all(|v| v.abs() < 1.));
}

#[test]
fn silent_tails_save_bits_for_attacks_without_gating_quiet_audio() {
    let format = media(48_000, 2);
    let silence = [0.; 2 * FRAME];
    let mut click = silence;
    click[11] = 0.6;
    click[54] = -0.2;
    let mut quiet = silence;
    quiet[121] = 0.00001;
    for cap in [None, Some(310)] {
        let mut config = OpusEncoderConfig::low_delay(96_000);
        config.max_packet_bytes = cap;
        let mut e = OpusEncoder::with_config(format, config).unwrap();
        let mut d = OpusDecoder::new(format).unwrap();
        let mut sizes = Vec::new();
        for input in [&click, &silence, &silence, &silence, &click, &quiet] {
            // Repeating the same feedback should leave saved bits intact.
            e.set_bitrate(config.bitrate).unwrap();
            let packet = next(&mut e, input);
            sizes.push(packet.data.len());
            check(&mut d, packet, e.final_range());
        }
        assert_eq!(&sizes[1..4], &[3, 3, 3]);
        assert!(sizes[4] > 240 && sizes[5] > 3, "{sizes:?}");
        assert!(sizes.iter().all(|&n| n <= usize::from(cap.unwrap_or(481))));
        assert!(sizes.iter().sum::<usize>() <= 241 * sizes.len());
    }
}

#[test]
fn reducing_the_maximum_bandwidth_takes_effect_on_the_next_packet() {
    let format = media(48_000, 1);
    let mut c = OpusEncoderConfig::voice(32_000);
    let mut e = OpusEncoder::with_config(format, c).unwrap();
    let mut d = OpusDecoder::new(format).unwrap();
    let pcm = speech(1, FRAME);
    for ceiling in [
        Bandwidth::Full,
        Bandwidth::Wide,
        Bandwidth::Medium,
        Bandwidth::Narrow,
        Bandwidth::Full,
    ] {
        c.max_bandwidth = ceiling;
        e.reconfigure(c).unwrap();
        for _ in 0..6 {
            let packet = next(&mut e, &pcm);
            let actual = OpusPacket::parse(&packet.data).unwrap().bandwidth();
            assert!(actual <= ceiling, "{actual:?} > {ceiling:?}");
            check(&mut d, packet, e.final_range());
        }
    }
}

#[test]
fn concealment_packets_obey_the_current_transport_limits() {
    let format = media(48_000, 2);
    for mut config in [
        OpusEncoderConfig::voice(24_000),
        OpusEncoderConfig::low_delay(64_000),
    ] {
        let mut e = OpusEncoder::with_config(format, config).unwrap();
        let mut d = OpusDecoder::new(format).unwrap();
        for (duration, cap, bandwidth, channels) in [
            (FrameDuration::Ms40, 8, Bandwidth::Narrow, ChannelMode::Mono),
            (
                FrameDuration::Ms100,
                23,
                Bandwidth::Medium,
                ChannelMode::Mono,
            ),
            (
                FrameDuration::Ms120,
                24,
                Bandwidth::Wide,
                ChannelMode::Stereo,
            ),
        ] {
            config.frame_duration = duration;
            config.max_packet_bytes = Some(cap);
            config.max_bandwidth = bandwidth;
            config.channels = channels;
            config.bitrate_mode = BitrateMode::Constant;
            e.reconfigure(config).unwrap();
            let p = next(&mut e, &vec![0.; 2 * duration.samples() as usize]);
            assert_eq!(p.data.len(), usize::from(cap));
            let view = OpusPacket::parse(&p.data).unwrap();
            assert_eq!(view.info().samples(), duration.samples());
            assert_eq!(view.info().stereo, channels == ChannelMode::Stereo);
            assert!(view.bandwidth() <= bandwidth);
            if config.application == Application::LowDelay {
                assert_eq!(view.info().mode, Mode::Celt);
            }
            assert!(view.frames().all(|f| f.is_empty()));
            check(&mut d, p, 0);
        }
    }
}

#[test]
fn explicit_channel_changes_apply_to_the_next_speech_packet() {
    let format = media(48_000, 2);
    let mut config = OpusEncoderConfig::voice(24_000);
    config.max_bandwidth = Bandwidth::Wide;
    let mut e = OpusEncoder::with_config(format, config).unwrap();
    let mut d = OpusDecoder::new(format).unwrap();
    let pcm = speech(2, FRAME);
    for mode in [
        ChannelMode::Stereo,
        ChannelMode::Mono,
        ChannelMode::Stereo,
        ChannelMode::Mono,
    ] {
        config.channels = mode;
        e.reconfigure(config).unwrap();
        let packet = next(&mut e, &pcm);
        let info = OpusPacket::parse(&packet.data).unwrap().info();
        assert_eq!(info.mode, Mode::Silk);
        assert_eq!(info.stereo, mode == ChannelMode::Stereo);
        check(&mut d, packet, e.final_range());
    }
}

#[test]
fn disabling_phase_inversion_survives_a_reset() {
    // Opposite-polarity noise, 2.5 ms stereo at 64 kbit/s. Scalar libopus
    // 1.6.1 decoded the right side with and without phase inversion.
    let packet_data = [
        228, 116, 46, 234, 107, 58, 218, 93, 120, 95, 83, 235, 63, 233, 2, 49, 182, 220, 85, 106,
    ];
    let stream = described(OpusHead::new(2).unwrap(), samples());
    let mut d = OpusDecoder::new(stream.media).unwrap();
    let normal = [761, -4917, -1183, -14181];
    let mixed = [-698, -4040, -1866, -14242];
    for (setting, expected) in [
        (None, normal),
        (Some(false), mixed),
        (None, mixed),
        (Some(true), normal),
    ] {
        d.reset().unwrap();
        if let Some(enabled) = setting {
            d.set_phase_inversion(enabled).unwrap();
        }
        let mut p = packet(&stream, &packet_data, Some(0));
        p.timing.duration = Some(120);
        let b = check(&mut d, p, 0x03230c58);
        for (i, target) in expected.into_iter().enumerate() {
            let actual = b.channel(1).unwrap()[60 + i * 15] * 32768.;
            assert!((actual - target as f32).abs() < 1.);
        }
    }
    d.finish().unwrap();
    assert_eq!(d.set_phase_inversion(false), Err(Error::Finished));
    let mut mono = OpusDecoder::new(media(48_000, 1)).unwrap();
    assert!(mono.set_phase_inversion(true).is_err());
    mono.set_phase_inversion(false).unwrap();
}
