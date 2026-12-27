//! Hand-built native FLAC with and without a sample table.
use wmedia_audio_file::FileDecoder;
use wmedia_core::{Bytes, Output, TimeBase, Timestamp};
use wmedia_format::demux::{Error, Event, Format, MediaReader, Precision, SeekState, Step};

fn crc(b: &[u8], width: u32, poly: u16) -> u16 {
    let mut sum = 0;
    for &v in b {
        sum ^= u16::from(v) << (width - 8);
        for _ in 0..8 {
            sum = (sum << 1)
                ^ if sum & (1 << (width - 1)) != 0 {
                    poly
                } else {
                    0
                };
        }
    }
    sum
}

fn frame(index: u8, count: u8, bits: u8) -> Vec<u8> {
    let mut b = vec![0xff, 0xf8, 0x60, 0x10, index, count - 1];
    b.push(crc(&b, 8, 7) as u8);
    for sign in [1, -1] {
        b.push(2); // verbatim
        for i in 0..count {
            let x = match i {
                0 => -(1i32 << (bits - 1)),
                1 => (1i32 << (bits - 1)) - 1,
                _ => (i32::from(i) + i32::from(index) * 16) * sign,
            };
            b.extend_from_slice(&x.to_be_bytes()[4 - usize::from(bits / 8)..]);
        }
    }
    b.extend(crc(&b, 16, 0x8005).to_be_bytes());
    b
}

fn file(index: bool, bits: u8, known: bool) -> Vec<u8> {
    let mut data = b"fLaC".to_vec();
    data.extend([
        if index { 0 } else { 128 },
        0,
        0,
        34,
        0,
        16,
        0,
        16,
        0,
        0,
        0,
        0,
        0,
        0,
    ]);
    let total = if known { 23 } else { 0 };
    let info = (44100u64 << 44) | (1 << 41) | (u64::from(bits - 1) << 36) | total;
    data.extend(info.to_be_bytes());
    data.extend([0; 16]);
    let first = frame(0, 16, bits);
    if index {
        data.extend([131, 0, 0, 18]);
        data.extend(16u64.to_be_bytes());
        data.extend((first.len() as u64).to_be_bytes());
        data.extend(7u16.to_be_bytes());
    }
    data.extend(first);
    data.extend(frame(1, 7, bits));
    data
}

fn at(ticks: i64) -> Timestamp {
    Timestamp {
        ticks,
        time_base: TimeBase::new(1, 44100).unwrap(),
    }
}

#[test]
fn indexed_and_scanned_seek_into_last_block() {
    for (index, known) in [(true, true), (false, false), (false, true)] {
        for bits in [16, 24] {
            let data = Bytes::from(file(index, bits, known));
            let mut reader = MediaReader::new(data.len() as u64);
            assert!(matches!(
                reader.poll(0, &data),
                Ok(Step::Event(Event::Info))
            ));
            let info = reader.info().unwrap();
            assert_eq!(info.format, Format::Flac);
            assert_eq!(
                info.duration.map(|n| n.precision),
                known.then_some(Precision::Declared)
            );
            if !index {
                assert_eq!(info.seek, SeekState::NeedsScan);
                assert_eq!(reader.seek(at(19)), Err(Error::NeedsScan));
                reader.scan().unwrap();
                assert!(matches!(
                    reader.poll(0, &data),
                    Ok(Step::Event(Event::Info))
                ));
                let d = reader.info().unwrap().tracks[0].duration.unwrap();
                assert_eq!((d.ticks, d.precision), (23, Precision::Exact));
            }
            assert_eq!(reader.info().unwrap().seek, SeekState::Ready);
            for start in [19, 23, 44, 0, 13, 1] {
                reader.seek(at(start)).unwrap();
                let Step::Event(Event::Track(t)) = reader.poll(0, &data).unwrap() else {
                    panic!()
                };
                let mut d = FileDecoder::new(&t, Some(at(start))).unwrap();
                let mut n = start;
                while let Step::Event(Event::Packet(sample)) = reader.poll(0, &data).unwrap() {
                    d.send(sample).unwrap();
                    let Output::Ready(b) = d.receive().unwrap() else {
                        panic!()
                    };
                    assert_eq!(b.pts, Some(at(n)));
                    let bound = (1u32 << (bits - 1)) as f32;
                    for i in 0..b.frames() {
                        for c in 0..2 {
                            let expected = match n % 16 {
                                0 => -1.,
                                1 => (bound - 1.) / bound,
                                _ => n as f32 * (if c == 0 { 1. } else { -1. }) / bound,
                            };
                            assert_eq!(b.channel(c).unwrap()[i], expected);
                        }
                        n += 1;
                    }
                }
                assert_eq!(n, 23.max(start));
            }
        }
    }
}

#[test]
fn bad_index_crc_and_truncated_packet() {
    let good = file(true, 16, true);
    for pos in [46, 55, 67, 78, good.len() - 1, good.len()] {
        let mut bad = good.clone();
        if pos == good.len() {
            bad.pop();
        } else {
            bad[pos] ^= 0x80;
        }
        let data = Bytes::from(bad);
        let mut reader = MediaReader::new(data.len() as u64);
        loop {
            match reader.poll(0, &data) {
                Err(Error::Invalid(_) | Error::Truncated) => break,
                Ok(Step::Event(_)) => {}
                x => panic!("corruption at {pos} was missed: {x:?}"),
            }
        }
    }
}
