//! A decoder from the application has to give the same sound as our own.
use std::{collections::VecDeque, f32::consts::TAU, ops::Range, time::Duration};
use wmedia_audio::aac::{AacDecoder, AacEncoder, Error as AacError};
use wmedia_audio_file::{Error, FileDecoder};
use wmedia_core::{
    Audio, Bytes, Decoder, Encoder, Output, Packet, PcmBlock, Rounding, Session, SubmitError,
    TimeBase, Timestamp,
};
use wmedia_format::demux::{Description, Event, MediaReader, Sample, Step, Track};

/// Returns each block two packets later and never at once.
#[derive(Default)]
struct Late {
    inner: AacDecoder,
    blocks: VecDeque<PcmBlock>,
    asked: bool,
    finished: bool,
}

impl Session for Late {
    type Error = AacError;

    fn finish(&mut self) -> Result<(), AacError> {
        self.finished = true;
        self.inner.finish()
    }

    fn reset(&mut self) -> Result<(), AacError> {
        self.blocks.clear();
        self.finished = false;
        self.inner.reset()
    }

    fn wait(&self, _: Duration) -> bool {
        true
    }
}

impl Decoder for Late {
    type Media = Audio;
    type Frame = PcmBlock;

    fn send(&mut self, packet: Packet<Audio>) -> Result<(), SubmitError<Packet<Audio>, AacError>> {
        if self.blocks.len() > 2 {
            return Err(SubmitError::Full(packet));
        }
        self.inner.send(packet)?;
        if let Ok(Output::Ready(block)) = self.inner.receive() {
            self.blocks.push_back(block);
        }
        Ok(())
    }

    fn receive(&mut self) -> Result<Output<PcmBlock>, AacError> {
        if self.blocks.len() <= 2 && !self.finished {
            return Ok(Output::NeedInput);
        }
        self.asked = !self.asked;
        if self.asked {
            return Ok(Output::Pending);
        }
        Ok(match self.blocks.pop_front() {
            Some(block) => Output::Ready(block),
            None => Output::End,
        })
    }
}

/// An FLV file with a tone in AAC-LC units and the given description.
fn file(rate: u32, channels: u32, config: &[u8]) -> (Track, Vec<Sample>) {
    let media = Audio {
        sample_rate: rate.try_into().unwrap(),
        channels: channels.try_into().unwrap(),
    };
    let tone = |i: u32| 0.4 * (TAU * ((i / channels) as f32 * 440. / rate as f32).fract()).sin();
    let pcm: Vec<_> = (0..channels * 20 * 1024).map(tone).collect();
    let mut encoder = AacEncoder::new(media, 48_000 * channels).unwrap();
    let mut block = PcmBlock::from_interleaved(media, &pcm).unwrap();
    block.pts = Some(Timestamp {
        ticks: 0,
        time_base: TimeBase::from_sample_rate(media.sample_rate),
    });
    encoder.send(block).unwrap();
    encoder.finish().unwrap();
    let packets = std::iter::from_fn(|| match encoder.receive().unwrap() {
        Output::Ready(packet) => Some(packet.data.to_vec()),
        _ => None,
    });
    wrap(rate, config, packets)
}

fn wrap(rate: u32, config: &[u8], units: impl Iterator<Item = Vec<u8>>) -> (Track, Vec<Sample>) {
    let mut out = b"FLV\x01\x04\0\0\0\x09\0\0\0\0".to_vec();
    let mut tag = |ms: f64, kind: u8, body: &[u8]| {
        let [_, a, b, c] = (body.len() as u32 + 2).to_be_bytes();
        let [high, d, e, f] = (ms.round() as u32).to_be_bytes();
        out.extend([8, a, b, c, d, e, f, high, 0, 0, 0, 0xaf, kind]);
        out.extend(body);
        out.extend((body.len() as u32 + 13).to_be_bytes());
    };
    tag(0., 0, config);
    for (n, unit) in units.enumerate() {
        tag(n as f64 * 1_024_000. / f64::from(rate), 1, &unit);
    }
    let data = Bytes::from(out);
    let mut reader = MediaReader::new(data.len() as u64);
    let mut samples = Vec::new();
    let mut track = None;
    loop {
        match reader.poll(0, &data).unwrap() {
            Step::Event(Event::Packet(sample)) => samples.push(sample),
            Step::Event(Event::Track(new)) => track = Some(new),
            Step::Event(_) => {}
            Step::End => break,
            Step::Read(range) => panic!("{range:?}"),
        }
    }
    let info = reader.info().unwrap();
    assert!(matches!(info.tracks[0].description, Description::Known(_)));
    (track.unwrap(), samples)
}

type Sound = (Vec<Range<i64>>, TimeBase, Vec<f32>);

fn play(decoder: &mut FileDecoder, samples: &[Sample]) -> Sound {
    let mut ranges: Vec<Range<i64>> = Vec::new();
    let (mut clock, mut pcm) = (TimeBase::new(1, 1).unwrap(), Vec::new());
    let mut drain = |decoder: &mut FileDecoder| {
        loop {
            match decoder.receive().unwrap() {
                Output::Ready(block) => {
                    let Timestamp { ticks, time_base } = block.pts.unwrap();
                    let end = ticks + block.frames() as i64;
                    match ranges.last_mut() {
                        Some(last) if last.end == ticks => last.end = end,
                        _ => ranges.push(ticks..end),
                    }
                    clock = time_base;
                    let media = block.media();
                    let speakers = decoder.speakers(media).unwrap().len();
                    assert_eq!(speakers, media.channels.get() as usize);
                    for c in 0..speakers {
                        pcm.extend(block.channel(c).unwrap());
                    }
                }
                Output::Pending => assert!(decoder.wait(Duration::ZERO)),
                Output::NeedInput | Output::End => return,
            }
        }
    };
    for sample in samples {
        decoder.send(sample.clone()).unwrap();
        drain(decoder);
    }
    decoder.finish().unwrap();
    drain(decoder);
    assert!(matches!(
        decoder.send(samples[0].clone()),
        Err(SubmitError::Finished(_))
    ));
    (ranges, clock, pcm)
}

fn compare(track: &Track, samples: &[Sample], rate: u32) {
    let mut ours = FileDecoder::new(track, None).unwrap();
    let mut late = FileDecoder::with_decoder(track, None, Late::default()).unwrap();
    for at in [None, Some(0), Some(5_000), Some(9_216), Some(1 << 30)] {
        let target = at.map(|ticks| Timestamp {
            ticks,
            time_base: TimeBase::new(1, rate).unwrap(),
        });
        ours.restart(target).unwrap();
        late.restart(target).unwrap();
        let (a, b) = (play(&mut ours, samples), play(&mut late, samples));
        assert_eq!((&a.0, a.1), (&b.0, b.1), "{at:?}");
        assert_eq!(a.0.is_empty(), at == Some(1 << 30));
        // Our own end does not include the last overlap.
        let (a, b) = (&a.2, &b.2);
        let same = a.len().saturating_sub(2 * 2 * 962);
        assert_eq!(a.len(), b.len());
        assert!(a[..same] == b[..same]);
        assert!(a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.2));
    }
}

#[test]
fn a_late_decoder_gives_the_same_sound() {
    for (rate, channels, config) in [
        (48_000, 2, &[0x11, 0x90][..]),
        (44_100, 1, &[0x12, 0x08]),
        // HE-AAC with twice the rate, whose filters add a delay.
        #[cfg(feature = "he_aac_dec")]
        (48_000, 2, &[0x29, 0x90, 0x08, 0x00]),
        #[cfg(feature = "he_aac_dec")]
        (48_000, 1, &[0x29, 0x88, 0x08, 0x00]),
    ] {
        let (mut track, samples) = file(rate, channels, config);
        compare(&track, &samples, rate);
        // An edit that removes the priming and a part of the end.
        let wmedia_core::AnyStream::Audio(stream) = &track.stream else {
            panic!()
        };
        let ticks = |samples| {
            let clock = TimeBase::new(1, rate).unwrap();
            let ticks = clock.rescale(samples, stream.time_base, Rounding::Nearest);
            ticks.unwrap()
        };
        track.presentation = Some(ticks(1_024)..ticks(18_000));
        compare(&track, &samples, rate);
    }
}

#[test]
fn a_failure_keeps_its_reason() {
    let (track, mut samples) = file(48_000, 2, &[0x11, 0x90]);
    let mut decoder = FileDecoder::with_decoder(&track, None, Late::default()).unwrap();
    let wmedia_core::AnyPacket::Audio(packet) = &mut samples[3].packet else {
        panic!()
    };
    packet.data = Bytes::from_static(&[0xff; 9]);
    for (n, sample) in samples.iter().take(4).enumerate() {
        match decoder.send(sample.clone()) {
            Ok(()) => assert!(n < 3),
            Err(SubmitError::Failed(_, error)) => {
                assert_eq!((n, error), (3, Error::Decoder));
            }
            Err(error) => panic!("{error:?}"),
        }
        while !matches!(decoder.receive(), Ok(Output::NeedInput)) {}
    }
    let error = decoder.decoder_error().unwrap();
    assert!(error.downcast_ref::<AacError>().is_some());
    decoder.reset().unwrap();
    assert!(decoder.decoder_error().is_none());
}

#[cfg(all(windows, target_pointer_width = "64"))]
#[test]
#[ignore = "needs the codecs of Windows"]
fn windows_gives_the_same_sound() {
    use wmedia_hw::mf;
    let mut codecs = mf::probe().unwrap().into_iter();
    let codec = codecs.find(|c| c.kind == mf::CodecKind::AacDecoder);
    let codec = codec.expect("Windows has no AAC decoder");
    for (rate, channels, config) in [(48_000, 2, &[0x11, 0x90][..]), (44_100, 1, &[0x12, 0x08])] {
        let (track, samples) = file(rate, channels, config);
        let mut ours = FileDecoder::new(&track, None).unwrap();
        let decoder = mf::AacDecoder::new(&codec).unwrap();
        let mut theirs = FileDecoder::with_decoder(&track, None, decoder).unwrap();
        for at in [None, Some(5_000), Some(9_216)] {
            let target = at.map(|ticks| Timestamp {
                ticks,
                time_base: TimeBase::new(1, rate).unwrap(),
            });
            ours.restart(target).unwrap();
            theirs.restart(target).unwrap();
            let (a, b) = (play(&mut ours, &samples), play(&mut theirs, &samples));
            assert_eq!((&a.0, a.1), (&b.0, b.1), "{at:?}");
            assert_eq!(a.2.len(), b.2.len());
            assert!(a.2.iter().zip(&b.2).all(|(a, b)| (a - b).abs() < 1e-3));
        }
    }
}
