//! Synthetic Layer III frames with known granule lengths and side information.
use wmedia_audio_file::FileDecoder;
use wmedia_core::{Bytes, Output, TimeBase, Timestamp};
use wmedia_format::demux::{Error, Event, Format, MediaReader, SeekState, Step};

fn frame() -> Vec<u8> {
    let mut b = vec![0; 384];
    b[..4].copy_from_slice(&[0xff, 0xfb, 0x94, 0]); // MPEG-1, no CRC, 128k, 48k stereo
    b
}
fn at(ticks: i64) -> Timestamp {
    Timestamp {
        ticks,
        time_base: TimeBase::new(1, 48000).unwrap(),
    }
}
fn tagged() -> Vec<u8> {
    let mut b = frame();
    b[36..40].copy_from_slice(b"Info");
    b[40..44].copy_from_slice(&3u32.to_be_bytes());
    b[44..48].copy_from_slice(&64u32.to_be_bytes());
    b[48..52].copy_from_slice(&(65 * 384u32).to_be_bytes());
    b[52..56].copy_from_slice(b"LAME");
    b[73..76].copy_from_slice(&[0x24, 0x02, 0x58]); // delay 576, padding 600
    b.extend(frame().repeat(64));
    b
}
#[test]
fn info_delay_tail_and_repeated_seeks() {
    let mut file = b"ID3\x04\0\0\x01\0\0\0".to_vec();
    file.resize(file.len() + (1 << 21), 23);
    file.extend(tagged());
    file.extend(b"TAG");
    file.extend([0; 125]);
    let data = Bytes::from(file);
    let mut reader = MediaReader::new(data.len() as u64);
    let mut offset = 0;
    let mut window = Bytes::new();
    let mut need = 0;
    loop {
        match reader.poll(offset, &window).unwrap() {
            Step::Read(r) => {
                need += r.end - r.start;
                assert!(need <= 131072 + 128);
                offset = r.start;
                window = data.slice(r.start as usize..r.end as usize);
            }
            Step::Event(Event::Info) => break,
            _ => panic!(),
        }
    }
    let info = reader.info().unwrap();
    assert_eq!((info.format, info.seek), (Format::Mp3, SeekState::Ready));
    let end = 64 * 1152 - 71;
    assert_eq!(
        info.tracks[0].track().unwrap().presentation,
        Some(1105..end)
    );
    for q in [1105, 57238, end - 1, end, end + 2000, 0] {
        reader.seek(at(q)).unwrap();
        let Step::Event(Event::Track(t)) = reader.poll(0, &data).unwrap() else {
            panic!()
        };
        let mut d = FileDecoder::new(&t, Some(at(q))).unwrap();
        let mut n = q.max(1105);
        while let Step::Event(Event::Packet(p)) = reader.poll(0, &data).unwrap() {
            d.send(p).unwrap();
            if let Output::Ready(pcm) = d.receive().unwrap() {
                assert_eq!(pcm.pts, Some(at(n)));
                assert!(pcm.channel(1).unwrap().iter().all(|&x| x == 0.));
                n += pcm.frames() as i64;
            }
        }
        assert_eq!(n, q.max(end));
    }
}
#[test]
fn no_tag_no_trim_and_bad_headers() {
    let data = Bytes::from(frame().repeat(3));
    let mut reader = MediaReader::new(data.len() as u64);
    reader.poll(0, &data).unwrap();
    assert_eq!(reader.seek(at(100)), Err(Error::NeedsScan));
    reader.scan().unwrap();
    reader.poll(0, &data).unwrap();
    let info = reader.info().unwrap();
    assert_eq!(info.tracks[0].duration.unwrap().ticks, 3456);
    assert!(info.tracks[0].track().unwrap().presentation.is_none());
    for b in [
        b"ID3\x04\0\0\xff\0\0\0".to_vec(),
        b"ID3\x03\0\0\x7f\x7f\x7f\x7f".to_vec(),
        vec![255, 251, 148, 0],
        vec![255, 251, 252, 0],
    ] {
        let mut reader = MediaReader::new(b.len() as u64);
        assert!(matches!(
            reader.poll(0, &b.into()),
            Err(Error::Truncated | Error::Invalid(_))
        ));
    }
}
#[test]
fn mutated_side_information_cannot_overrun_a_granule() {
    let mut state = 1u32;
    for i in 0..1024 {
        let mut b = frame();
        b[3] = [0, 0x70, 0xc0][i % 3];
        for v in &mut b[6..] {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            *v = (state >> 24) as u8;
        }
        let data = Bytes::from(b);
        let mut reader = MediaReader::new(data.len() as u64);
        reader.poll(0, &data).unwrap();
        let Step::Event(Event::Track(t)) = reader.poll(0, &data).unwrap() else {
            panic!()
        };
        let mut d = FileDecoder::new(&t, None).unwrap();
        let Step::Event(Event::Packet(p)) = reader.poll(0, &data).unwrap() else {
            panic!()
        };
        if d.send(p).is_ok() {
            let Output::Ready(pcm) = d.receive().unwrap() else {
                panic!()
            };
            assert_eq!(pcm.frames(), 1152);
        }
    }
}
