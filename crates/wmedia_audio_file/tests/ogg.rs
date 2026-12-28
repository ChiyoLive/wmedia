//! Ogg Opus with a continued packet, a long tag and a partial final packet.
use wmedia_audio_file::FileDecoder;
use wmedia_core::{Bytes, Output, Session, TimeBase, Timestamp};
use wmedia_format::demux::{Error, Event, Format, MediaReader, SeekState, Step};

fn page(seq: u32, flags: u8, gp: i64, laces: &[u8], data: &[u8]) -> Vec<u8> {
    assert_eq!(laces.iter().map(|&v| v as usize).sum::<usize>(), data.len());
    let mut b = b"OggS".to_vec();
    b.extend([0, flags]);
    b.extend(gp.to_le_bytes());
    b.extend(471u32.to_le_bytes());
    b.extend(seq.to_le_bytes());
    b.extend([0, 0, 0, 0, laces.len() as u8]);
    b.extend(laces);
    b.extend(data);
    let mut crc = 0u32;
    for &v in &b {
        crc ^= u32::from(v) << 24;
        for _ in 0..8 {
            crc = (crc << 1) ^ if crc >> 31 != 0 { 0x04c11db7 } else { 0 };
        }
    }
    b[22..26].copy_from_slice(&crc.to_le_bytes());
    b
}
fn opus(start: i64) -> Vec<u8> {
    let mut head = b"OpusHead".to_vec();
    head.extend([1, 1]);
    head.extend(312u16.to_le_bytes());
    head.extend(44100u32.to_le_bytes());
    head.extend([0, 0, 0]);
    let mut b = page(0, 2, 0, &[19], &head);
    let mut tags = b"OpusTags".to_vec();
    tags.resize(65025, 0);
    b.extend(page(1, 0, -1, &[255; 255], &tags));
    b.extend(page(2, 1, 0, &[11], &[0; 11]));
    let mut packet = vec![0xfb, 0x41, 252, 0xff, 0xfe];
    packet.resize(257, 0);
    b.extend(page(3, 0, -1, &[255], &packet[..255]));
    b.extend(page(4, 1, start + 960, &[2], &packet[255..]));
    b.extend(page(
        5,
        0,
        start + 40 * 960,
        &[3; 39],
        &[0xf8, 0xff, 0xfe].repeat(39),
    ));
    b.extend(page(
        6,
        4,
        start + 48325,
        &[3; 11],
        &[0xf8, 0xff, 0xfe].repeat(11),
    ));
    b
}
fn at(ticks: i64) -> Timestamp {
    Timestamp {
        ticks,
        time_base: TimeBase::new(1, 48000).unwrap(),
    }
}
struct Host {
    data: Bytes,
    reader: MediaReader,
    offset: u64,
    bytes: Bytes,
}
impl Host {
    fn new(data: Vec<u8>) -> Self {
        let reader = MediaReader::new(data.len() as u64);
        Self {
            data: data.into(),
            reader,
            offset: 0,
            bytes: Bytes::new(),
        }
    }
    fn step(&mut self) -> Result<Step, Error> {
        for _ in 0..16 {
            match self.reader.poll(self.offset, &self.bytes)? {
                Step::Read(range) => {
                    assert!(range.end - range.start <= 65536);
                    self.bytes = self.data.slice(range.start as usize..range.end as usize);
                    self.offset = range.start;
                }
                step => return Ok(step),
            }
        }
        panic!("repeated range request")
    }
    fn play(&mut self, q: i64) -> i64 {
        self.reader.seek(at(q)).unwrap();
        let Step::Event(Event::Track(track)) = self.step().unwrap() else {
            panic!()
        };
        let mut session = FileDecoder::new(&track, Some(at(q))).unwrap();
        let mut n = 0;
        while let Step::Event(Event::Packet(p)) = self.step().unwrap() {
            session.send(p).unwrap();
            if let Output::Ready(b) = session.receive().unwrap() {
                assert_eq!(b.pts, Some(at(q + n)));
                assert_eq!(b.media().sample_rate.get(), 48000);
                assert_eq!(b.media().channels.get(), 1);
                n += b.frames() as i64;
            }
        }
        session.finish().unwrap();
        assert!(matches!(session.receive(), Ok(Output::End)));
        n
    }
}
#[test]
fn pre_skip_is_applied_only_at_the_stream_origin() {
    for start in [0, 96000] {
        let mut h = Host::new(opus(start));
        assert!(matches!(h.step(), Ok(Step::Event(Event::Info))));
        let info = h.reader.info().unwrap();
        assert_eq!(
            (info.format, info.seek),
            (Format::Ogg, SeekState::NeedsScan)
        );
        let t = &info.tracks[0];
        assert_eq!(t.start, Some(at(start + 312)));
        assert_eq!(t.duration.unwrap().ticks, 48013);
        let first = h.play(start + 312);
        assert_eq!(first, 48013);
        assert_eq!(h.reader.seek(at(start + 24319)), Err(Error::NeedsScan));
        h.reader.scan().unwrap();
        assert!(matches!(h.step(), Ok(Step::Event(Event::Info))));
        assert_eq!(h.play(start + 24319), 24006);
        assert_eq!(h.play(start + 48324), 1);
        assert_eq!(h.play(start + 48325), 0);
        assert_eq!(h.play(start + 312) + first, 96026);
    }
}
#[test]
fn corrupt_end_and_multiple_streams_fail_before_playback() {
    let mut file = opus(0);
    let mut truncated = Host::new(file[..file.len() - 1].to_vec());
    assert!(matches!(truncated.step(), Err(Error::Truncated)));
    *file.last_mut().unwrap() ^= 1;
    assert!(matches!(Host::new(file).step(), Err(Error::Invalid(_))));
    let mut chain = Host::new(opus(0).repeat(2));
    loop {
        match chain.step() {
            Ok(Step::Event(_)) => {}
            Err(Error::Unsupported(_)) => break,
            s => panic!("unexpected {s:?}"),
        }
    }
}
