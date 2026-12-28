//! Generated RIFF cases with exact PCM and range access.
use wmedia_audio_file::{Error as DecodeError, FileDecoder};
use wmedia_core::{Bytes, Output, Session, Speaker, SubmitError, TimeBase, Timestamp};
use wmedia_format::demux::{
    CodecTag, Description, Error, Event, Format, MediaReader, Precision, SeekState, Step,
};

fn add(bytes: &mut Vec<u8>, tag: &[u8; 4], body: &[u8]) {
    bytes.extend(tag);
    bytes.extend((body.len() as u32).to_le_bytes());
    bytes.extend(body);
    if body.len() % 2 == 1 {
        bytes.push(71);
    }
}

fn wave(tag: u16, bits: u16, channels: u16, samples: &[u8], junk: usize) -> Vec<u8> {
    let mut data = b"RIFF....WAVE".to_vec();
    let mut fmt = Vec::new();
    let rate = 44100u32;
    let align = bits / 8 * channels;
    for n in [tag, channels] {
        fmt.extend(n.to_le_bytes());
    }
    fmt.extend(rate.to_le_bytes());
    fmt.extend((rate * u32::from(align)).to_le_bytes());
    for n in [align, bits] {
        fmt.extend(n.to_le_bytes());
    }
    if tag == 65534 {
        fmt.extend(22u16.to_le_bytes());
        fmt.extend(bits.to_le_bytes());
        fmt.extend(3u32.to_le_bytes());
        fmt.extend([1, 0, 0, 0, 0, 0, 16, 0, 128, 0, 0, 170, 0, 56, 155, 113]);
    }
    add(&mut data, b"JUNK", &vec![88; junk]);
    add(&mut data, b"fmt ", &fmt);
    add(&mut data, b"LIST", &[71; 7]);
    add(&mut data, b"data", samples);
    let len = (data.len() - 8) as u32;
    data[4..8].copy_from_slice(&len.to_le_bytes());
    data
}

struct Host {
    data: Bytes,
    reader: MediaReader,
    offset: u64,
    window: Bytes,
    requested: usize,
}

impl Host {
    fn new(data: Vec<u8>) -> Self {
        let reader = MediaReader::new(data.len() as u64);
        Self {
            reader,
            data: data.into(),
            window: Bytes::new(),
            offset: 0,
            requested: 0,
        }
    }

    fn next(&mut self) -> Result<Option<Event>, Error> {
        for _ in 0..128 {
            match self.reader.poll(self.offset, &self.window)? {
                Step::Read(r) => {
                    assert!(
                        r.start < r.end
                            && r.end <= self.data.len() as u64
                            && r.end - r.start <= 65536
                    );
                    self.offset = r.start;
                    self.window = self.data.slice(r.start as usize..r.end as usize);
                    self.requested += self.window.len();
                }
                Step::Event(e) => return Ok(Some(e)),
                Step::End => return Ok(None),
            }
        }
        panic!("repeated window requests");
    }

    fn open(&mut self) {
        assert!(matches!(self.next(), Ok(Some(Event::Info))));
        let info = self.reader.info().unwrap();
        assert_eq!(info.format, Format::Wave);
        assert_eq!(info.seek, SeekState::Ready);
        assert_eq!(info.duration.unwrap().precision, Precision::Exact);
        assert_eq!(info.tracks[0].id, 1);
    }

    fn track(&mut self) -> FileDecoder {
        let Some(Event::Track(t)) = self.next().unwrap() else {
            panic!()
        };
        FileDecoder::new(&t, None).unwrap()
    }

    fn rest(&mut self, start: i64) -> Vec<f32> {
        let mut d = self.track();
        let mut pcm = Vec::new();
        while let Some(Event::Packet(sample)) = self.next().unwrap() {
            d.send(sample).unwrap();
            let Output::Ready(block) = d.receive().unwrap() else {
                panic!()
            };
            assert_eq!(block.pts, Some(at(start + pcm.len() as i64)));
            pcm.extend_from_slice(block.channel(0).unwrap());
        }
        d.finish().unwrap();
        assert!(matches!(d.receive(), Ok(Output::End)));
        pcm
    }
}

fn at(ticks: i64) -> Timestamp {
    Timestamp {
        ticks,
        time_base: TimeBase::new(1, 44100).unwrap(),
    }
}

#[test]
fn all_widths_stereo_peaks_and_channel_order() {
    for (tag, bits) in [(1, 8), (1, 16), (1, 24), (1, 32), (3, 32), (65534, 24)] {
        let mut data = Vec::new();
        let mut channels = [vec![], vec![]];
        for (idx, value) in [i32::MIN, i32::MAX, -1, 0, 17, -19392745, 0x41000000, -272]
            .into_iter()
            .enumerate()
        {
            let mut bytes = value.to_le_bytes();
            let sample = if tag == 3 {
                let x = value as f32 / 1073741824.;
                bytes = x.to_le_bytes();
                x
            } else {
                if bits == 8 {
                    bytes[3] ^= 128;
                }
                ((value >> (32 - bits)) as f64 / (1u64 << (bits - 1)) as f64) as f32
            };
            data.extend_from_slice(&bytes[4 - bits as usize / 8..]);
            channels[idx % 2].push(sample);
        }
        let mut h = Host::new(wave(tag, bits, 2, &data, 5));
        h.open();
        let mut d = h.track();
        let Some(Event::Packet(sample)) = h.next().unwrap() else {
            panic!()
        };
        d.send(sample.clone()).unwrap();
        let Err(SubmitError::Full(retry)) = d.send(sample) else {
            panic!()
        };
        d.finish().unwrap();
        let Output::Ready(block) = d.receive().unwrap() else {
            panic!()
        };
        assert_eq!(block.frames(), 4);
        assert_eq!(block.pts, Some(at(0)));
        assert_eq!(
            d.speakers(block.media()),
            Some(&[Speaker::FrontLeft, Speaker::FrontRight][..])
        );
        for (i, expected) in channels.iter().enumerate() {
            assert_eq!(block.channel(i).unwrap(), expected);
        }
        assert!(matches!(d.receive(), Ok(Output::End)));
        assert!(matches!(
            d.send(retry.clone()),
            Err(SubmitError::Finished(_))
        ));
        d.restart(Some(at(3))).unwrap();
        d.send(retry).unwrap();
        let Output::Ready(block) = d.receive().unwrap() else {
            panic!()
        };
        assert_eq!((block.frames(), block.pts), (1, Some(at(3))));
        assert_eq!(block.channel(0).unwrap()[0], channels[0][3]);
    }
}

#[test]
fn exact_loop_shorter_than_one_block() {
    let mut h = Host::new(wave(1, 8, 1, &vec![193; 1003], 1));
    h.open();
    let mut total = 0;
    for _ in 0..40 {
        h.reader.seek(at(0)).unwrap();
        let samples = h.rest(0);
        assert_eq!(samples, vec![65. / 128.; 1003]);
        total += samples.len();
    }
    assert_eq!(total, 40120);
    assert_eq!(
        at(total as i64)
            .rescale(
                TimeBase::new(1, 48000).unwrap(),
                wmedia_core::Rounding::Nearest
            )
            .unwrap()
            .ticks,
        43668
    );
}

#[test]
fn exact_seek_and_bounded_probe_past_metadata() {
    let signal: Vec<_> = (0..120013u32)
        .flat_map(|n| (n.wrapping_mul(0x871229bf)).to_le_bytes())
        .collect();
    let mut h = Host::new(wave(1, 32, 1, &signal, (2 << 20) + 1));
    h.open();
    assert!(h.requested <= 2 * 65536);
    let all = h.rest(0);
    for target in [70051, 120012, 120013, 121000, 0, -1] {
        h.reader.seek(at(target)).unwrap();
        let start = target.clamp(0, 120013);
        assert_eq!(h.rest(start), all[start as usize..]);
    }
}

#[test]
fn malformed_sizes_disabled_codecs_and_non_finite_samples() {
    let data = wave(1, 16, 1, &[0, 0], 3);
    for cut in [4, 7, 12, 29, data.len() - 1] {
        assert_eq!(
            Host::new(data[..cut].to_vec()).next().unwrap_err(),
            Error::Truncated
        );
    }
    let mut forged = data;
    forged[16..20].fill(255);
    assert!(matches!(Host::new(forged).next(), Err(Error::Invalid(_))));
    let mut h = Host::new(wave(1, 24, 2, &[0; 5], 0));
    assert!(matches!(h.next(), Err(Error::Invalid(_))));
    let mut h = Host::new(wave(7, 8, 1, &[0], 0));
    assert!(matches!(h.next(), Ok(Some(Event::Info))));
    let t = &h.reader.info().unwrap().tracks[0];
    assert_eq!(t.codec_tag, Some(CodecTag::Wave(7)));
    assert!(matches!(
        t.description,
        Description::Unsupported("WAVE mu-law")
    ));
    assert!(matches!(
        h.next(),
        Ok(Some(Event::Unsupported { track: 1, .. }))
    ));
    let mut h = Host::new(wave(3, 32, 1, &f32::NAN.to_le_bytes(), 0));
    h.open();
    let mut d = h.track();
    let Some(Event::Packet(packet)) = h.next().unwrap() else {
        panic!()
    };
    assert!(matches!(
        d.send(packet),
        Err(SubmitError::Failed(_, DecodeError::Damaged(_)))
    ));
}
