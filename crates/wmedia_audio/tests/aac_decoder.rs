//! Session contract, hostile input and round trips of the AAC decoder.
use std::sync::Arc;
use wmedia_aac::{Aac, AudioSpecificConfig};
use wmedia_audio::{
    aac::{AacDecoder, AacEncoder, Error, PRIMING},
    downmix_to_stereo,
};
use wmedia_core::{
    Audio, Bytes, Codec, Decoder, Encoder, Output, Packet, PcmBlock, Session, StreamDesc,
    SubmitError, TimeBase, Timestamp,
};

fn media(rate: u32, channels: u32) -> Audio {
    Audio {
        sample_rate: rate.try_into().unwrap(),
        channels: channels.try_into().unwrap(),
    }
}

struct Random(u32);

impl Random {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }
}

fn music(rate: u32, channels: usize, frames: usize) -> Vec<f32> {
    (0..frames * channels)
        .map(|i| {
            let t = (i / channels) as f32 / rate as f32;
            let tone = |f: f32| (t * f * std::f32::consts::TAU).sin();
            0.2 * tone(220. + 60. * (i % channels) as f32) + 0.1 * tone(1320.)
        })
        .collect()
}

fn encode(format: Audio, pcm: &[f32]) -> Vec<Packet<Audio>> {
    let mut encoder = AacEncoder::new(format, 96_000 * format.channels.get()).unwrap();
    let block = PcmBlock::from_interleaved(format, pcm).unwrap();
    encoder.send(block).unwrap();
    encoder.finish().unwrap();
    std::iter::from_fn(|| match encoder.receive().unwrap() {
        Output::Ready(packet) => Some(packet),
        _ => None,
    })
    .collect()
}

fn decode(decoder: &mut AacDecoder, packet: Packet<Audio>) -> Result<PcmBlock, Error> {
    match decoder.send(packet) {
        Ok(()) => {}
        Err(SubmitError::Failed(_, e)) => return Err(e),
        Err(_) => panic!("unexpected refusal"),
    }
    let Output::Ready(block) = decoder.receive()? else {
        panic!("one block for each packet")
    };
    Ok(block)
}

#[test]
fn our_encoder_comes_back_at_the_same_position() {
    for (rate, channels) in [(48_000, 2), (44_100, 1)] {
        let format = media(rate, channels);
        let n = channels as usize;
        let pcm = music(rate, n, 20_000);
        let mut decoder = AacDecoder::new();
        let mut out = vec![Vec::new(); n];
        for (i, packet) in encode(format, &pcm).into_iter().enumerate() {
            let pts = packet.timing.pts;
            let block = decode(&mut decoder, packet).unwrap();
            assert_eq!((block.media(), block.frames()), (format, 1024));
            assert_eq!(block.pts.map(|at| at.ticks), pts);
            assert_eq!(pts, Some((i as i64 - 1) * i64::from(PRIMING)));
            for (c, out) in out.iter_mut().enumerate() {
                out.extend_from_slice(block.channel(c).unwrap());
            }
        }
        for (c, out) in out.iter().enumerate() {
            let (mut noise, mut signal) = (0f64, 0f64);
            for i in 0..20_000 {
                let wanted = f64::from(pcm[i * n + c]);
                noise += (f64::from(out[i + PRIMING as usize]) - wanted).powi(2);
                signal += wanted * wanted;
            }
            let ratio = 10. * (signal / noise).log10();
            assert!(ratio > 15., "{rate} Hz, channel {c}: {ratio:.1} dB");
        }
    }
}

#[test]
fn reset_keeps_no_samples_or_positions_across_streams() {
    let mut decoder = AacDecoder::new();
    for (rate, channels) in [(48_000, 2), (44_100, 1), (48_000, 2)] {
        let packets = encode(media(rate, channels), &music(rate, channels as usize, 6000));
        let mut fresh = AacDecoder::new();
        decoder.reset().unwrap();
        let pending = packets[1].clone();
        for mut packet in packets {
            packet.timing.pts = None;
            let wanted = decode(&mut fresh, packet.clone()).unwrap();
            let actual = decode(&mut decoder, packet).unwrap();
            assert_eq!(actual.media(), wanted.media());
            assert_eq!(actual.pts, wanted.pts);
            for c in 0..channels as usize {
                assert_eq!(actual.channel(c), wanted.channel(c));
            }
        }
        // Leave a queued block and a position for reset to discard.
        decoder.send(pending).unwrap();
        decoder.finish().unwrap();
    }
}

#[test]
fn session_contract() {
    let packets = encode(media(48_000, 2), &music(48_000, 2, 5000));
    let mut decoder = AacDecoder::new();
    assert!(matches!(decoder.receive(), Ok(Output::NeedInput)));
    decoder.send(packets[0].clone()).unwrap();
    let refused = decoder.send(packets[1].clone());
    assert!(matches!(refused, Err(SubmitError::Full(_))));
    assert!(matches!(decoder.receive(), Ok(Output::Ready(_))));
    let mut other = packets[1].clone();
    let stream = Arc::make_mut(&mut other.stream);
    stream.codec.codec = wmedia_core::CodecId("opus");
    assert!(matches!(
        decoder.send(other),
        Err(SubmitError::Unsupported(_))
    ));
    decoder.finish().unwrap();
    assert!(matches!(decoder.receive(), Ok(Output::End)));
    let refused = decoder.send(packets[1].clone());
    assert!(matches!(refused, Err(SubmitError::Finished(_))));
    decoder.reset().unwrap();
    assert!(matches!(decoder.receive(), Ok(Output::NeedInput)));

    // Without a position, a block follows the one before. The time of a
    // damaged packet still passes.
    let mut at = |i: usize, pts: Option<i64>, data: Option<&[u8]>| {
        let mut packet = packets[i].clone();
        packet.timing.pts = pts;
        if let Some(data) = data {
            packet.data = Bytes::copy_from_slice(data);
        }
        decode(&mut decoder, packet).map(|block| block.pts.map(|at| at.ticks))
    };
    assert_eq!(at(0, None, None), Ok(None));
    assert_eq!(at(1, Some(500), None), Ok(Some(500)));
    assert_eq!(at(2, None, None), Ok(Some(1524)));
    assert_eq!(at(3, None, Some(&[0; 3])), Err(Error::Damaged));
    assert_eq!(at(3, None, Some(&[])), Err(Error::Damaged));
    assert_eq!(at(3, None, None), Ok(Some(500 + 4 * 1024)));
    assert_eq!(at(3, Some(i64::MAX), None), Err(Error::Timestamp));
}

fn stream(init_data: &[u8]) -> Arc<StreamDesc<Audio>> {
    let config = AudioSpecificConfig::read(init_data).unwrap();
    let mut stream = StreamDesc::for_codec::<Aac>(
        &config,
        TimeBase::from_sample_rate(config.media().sample_rate),
    );
    Arc::make_mut(&mut stream).codec.init_data = Bytes::copy_from_slice(init_data);
    stream
}

#[test]
fn other_kinds_of_aac_are_refused() {
    // Main profile, AAC-LC with 960 samples, and a rate that the core does
    // not have.
    for data in [&[0x09, 0x90][..], &[0x11, 0x94]] {
        let Ok(config) = AudioSpecificConfig::read(data) else {
            continue;
        };
        let packet = Packet {
            stream: StreamDesc::for_codec::<Aac>(&config, TimeBase::new(1, 48_000).unwrap()),
            data: Bytes::copy_from_slice(&[0; 8]),
            timing: Default::default(),
            flags: Default::default(),
        };
        let error = decode(&mut AacDecoder::new(), packet).unwrap_err();
        assert!(matches!(error, Error::Unsupported { .. }), "{error}");
    }
}

#[test]
fn he_aac_descriptions_require_the_feature() {
    // Sync extension, hierarchical SBR, and hierarchical parametric stereo.
    for init in [
        &[0x13, 0x10, 0x56, 0xe5, 0x98][..],
        &[0x2b, 0x11, 0x88, 0],
        &[0xeb, 0x09, 0x88, 0],
    ] {
        let packet = Packet {
            stream: stream(init),
            data: Bytes::new(),
            timing: Default::default(),
            flags: Default::default(),
        };
        let error = decode(&mut AacDecoder::new(), packet).unwrap_err();
        #[cfg(not(feature = "he_aac_dec"))]
        assert!(matches!(error, Error::Unsupported { .. }), "{error}");
        #[cfg(feature = "he_aac_dec")]
        assert_eq!(error, Error::Damaged); // The description was accepted.
    }
}

#[test]
fn damaged_data_never_panics_and_stays_finite() {
    let mut random = Random(0x2545_f491);
    let packets = encode(media(48_000, 2), &music(48_000, 2, 60_000));
    // LC mono, stereo, 5.1 and 7.1, HE-AAC, and HE-AAC v2.
    let streams = [
        &[0x11, 0x88][..],
        &[0x11, 0x90],
        &[0x11, 0xb0],
        &[0x11, 0xb8],
        #[cfg(feature = "he_aac_dec")]
        &[0x13, 0x10, 0x56, 0xe5, 0x98],
        #[cfg(feature = "he_aac_dec")]
        &[0xeb, 0x09, 0x88, 0x00],
    ]
    .map(stream);
    let mut valid = 0;
    for stream in &streams {
        let mut decoder = AacDecoder::new();
        for i in 0..4000 {
            let mut data = packets[i % packets.len()].data.to_vec();
            match i % 4 {
                // Single bits, a missing end, and nothing but noise.
                0 => {
                    for _ in 0..1 + random.next() % 4 {
                        let at = random.next() as usize % data.len();
                        data[at] ^= 1 << (random.next() % 8);
                    }
                }
                1 => data.truncate(random.next() as usize % data.len()),
                2 => data.fill_with(|| random.next() as u8),
                _ => {}
            }
            let packet = Packet {
                stream: stream.clone(),
                data: data.into(),
                timing: Default::default(),
                flags: Default::default(),
            };
            match decode(&mut decoder, packet) {
                Ok(block) => {
                    valid += 1;
                    for c in 0..block.media().channels.get() as usize {
                        let samples = block.channel(c).unwrap();
                        assert!(samples.iter().all(|v| v.is_finite()), "packet {i}");
                    }
                }
                Err(e) => assert_eq!(e, Error::Damaged),
            }
        }
    }
    assert!(valid > 2000, "{valid}");
}

#[test]
fn surround_mixes_to_stereo() {
    let config = AudioSpecificConfig::read(&[0x11, 0xb0]).unwrap();
    let block = PcmBlock::from_interleaved(config.media(), &[0.1; 6 * 4]).unwrap();
    let mut block = block;
    block.pts = Some(Timestamp {
        ticks: 5,
        time_base: TimeBase::new(1, 1000).unwrap(),
    });
    let mixed = downmix_to_stereo(&block, &config.speakers()).unwrap();
    assert_eq!((mixed.media().channels.get(), mixed.pts), (2, block.pts));
    let wanted = 0.1 * (1. + std::f32::consts::SQRT_2);
    assert!((mixed.channel(1).unwrap()[3] - wanted).abs() < 1e-6);
    assert_eq!(Aac::ID, wmedia_core::CodecId("aac"));
}
