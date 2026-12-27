// Adapted from mpeg2 0.1.0, src/ts/demux/psi/tests.rs (MIT). See LICENSE-mpeg2.
use super::*;

// Extracted from the locally generated MPEG-2 video/TS reference clip
// (GStreamer 1.28.2, mpegtsmux). Includes pointer_field and the original CRC.
const PAT: &[u8] = &[
    0, 0, 0xb0, 13, 0, 1, 0xc1, 0, 0, 0, 1, 0xe0, 32, 0xa2, 0xc3, 0x29, 0x41,
];
const PMT: &[u8] = &[
    0, 2, 0xb0, 18, 0, 1, 0xc1, 0, 0, 0xe0, 65, 0xf0, 0, 2, 0xe0, 65, 0xf0, 0, 0x22, 0x54, 0xe6,
    0xcf,
];

fn section(tag: u8, id: u16, version: u8, number: u8, last: u8, body: &[u8]) -> Vec<u8> {
    let len = (9 + body.len()) as u16;
    let [a, b] = id.to_be_bytes();
    let mut out = vec![
        0,
        tag,
        0xb0 | ((len >> 8) as u8),
        len as u8,
        a,
        b,
        0xc1 | (version << 1),
        number,
        last,
    ];
    out.extend(body);
    out.extend(crc(&out[1..]).to_be_bytes());
    out
}

fn read(psi: &mut Psi, payload: &[u8]) -> Vec<Result<Table, PsiError>> {
    let mut got = Vec::new();
    psi.push(true, payload, |event| got.push(event));
    got
}

#[test]
fn reference_tables_at_every_split() {
    assert_eq!(crc(b"123456789"), 0x0376e6e7);
    for input in [PAT, PMT] {
        assert_eq!(crc(&input[1..]), 0);
        for i in 2..input.len() {
            let mut parser = if input == PAT {
                Psi::pat()
            } else {
                Psi::pmt(1, 32)
            };
            assert!(read(&mut parser, &input[..i]).is_empty());
            let mut updates = Vec::new();
            parser.push(false, &input[i..], |r| updates.push(r));
            assert_eq!(updates.len(), 1);
            match updates.pop().unwrap().unwrap() {
                Table::Pat { programs, .. } => {
                    assert_eq!(
                        programs,
                        [Program {
                            number: 1,
                            pmt_pid: 32
                        }]
                    );
                }
                Table::Pmt {
                    pcr_pid, streams, ..
                } => {
                    assert_eq!(pcr_pid, Some(65));
                    assert_eq!(
                        streams,
                        [Stream {
                            pid: 65,
                            stream_type: 2,
                            descriptors: vec![]
                        }]
                    );
                }
            }
            assert!(read(&mut parser, input).is_empty());
            assert_eq!(parser.finish(), Ok(()));
        }
    }
}

#[test]
fn pointer_completes_previous_section_and_allows_several_more() {
    let mut psi = Psi::pat();
    let s0 = section(0, 1, 31, 0, 1, &[0, 0, 0xe0, 16, 0, 1, 0xe0, 32]);
    let s1 = section(0, 1, 31, 1, 1, &[0, 2, 0xe0, 33]);
    assert!(read(&mut psi, &s1[..5]).is_empty());
    let mut data = vec![(s1.len() - 5 + 2) as u8];
    data.extend(&s1[5..]);
    data.extend([0xff, 0xff]);
    data.extend(&s0[1..]);
    data.extend(&PAT[1..]);
    data.extend([0xff; 13]);
    let updates = read(&mut psi, &data);
    assert_eq!(updates.len(), 2);
    assert_eq!(
        updates[0],
        Ok(Table::Pat {
            transport_stream_id: 1,
            version: 31,
            programs: vec![
                Program {
                    number: 1,
                    pmt_pid: 32
                },
                Program {
                    number: 2,
                    pmt_pid: 33
                }
            ]
        })
    );
    assert!(matches!(updates[1], Ok(Table::Pat { version: 0, .. })));
}

#[test]
fn invalid_pointer_loss_and_eof_never_splice_unrelated_sections() {
    for invalid in [&[][..], &[0], &[1, 0], &[255, 1, 2]] {
        let mut psi = Psi::pat();
        assert!(read(&mut psi, &PAT[..6]).is_empty());
        assert_eq!(read(&mut psi, invalid), [Err(PsiError::InvalidPointer)]);
        psi.push(false, &PAT[6..], |_| panic!("orphan continuation"));
        assert_eq!(read(&mut psi, PAT).len(), 1);
        psi.reset();
        assert!(read(&mut psi, &PAT[..6]).is_empty());
        let update = read(&mut psi, PAT);
        assert_eq!(update[0], Err(PsiError::Incomplete));
        assert!(matches!(update[1], Ok(Table::Pat { .. })));
        assert!(read(&mut psi, &PAT[..2]).is_empty());
        assert_eq!(psi.finish(), Err(PsiError::Incomplete));
        assert_eq!(psi.finish(), Ok(()));
    }
}

#[test]
fn publishes_only_complete_current_versions() {
    let mut psi = Psi::pat();
    let mut future = section(0, 1, 1, 0, 0, &[]);
    future[6] &= !1;
    let check = crc(&future[1..9]);
    future[9..].copy_from_slice(&check.to_be_bytes());
    assert!(read(&mut psi, &future).is_empty());
    let mut corrupt = PAT.to_vec();
    corrupt[10] ^= 1;
    assert_eq!(read(&mut psi, &corrupt), [Err(PsiError::InvalidCrc)]);
    assert_eq!(read(&mut psi, PAT).len(), 1);
    let v1 = section(0, 1, 1, 0, 1, &[0, 1, 0xe0, 33]);
    let v2 = section(0, 1, 2, 1, 1, &[0, 2, 0xe0, 34]);
    for part in [&v1, &v1, &v2] {
        assert!(read(&mut psi, part).is_empty());
    }
    assert!(read(&mut psi, PAT).is_empty());
    assert_eq!(psi.finish(), Err(PsiError::Incomplete));
    assert!(read(&mut psi, &v2).is_empty());
    psi.reset();
    assert!(read(&mut psi, &section(0, 1, 2, 0, 1, &[])).is_empty());
    assert_eq!(read(&mut psi, &v2).len(), 1);
}

#[test]
fn rejects_bad_syntax_lengths_and_conflicting_programs() {
    let mut psi = Psi::pat();
    for input in [
        &[0, 0, 0xb0, 8][..],
        &[0, 0, 0xb3, 0xfe],
        &[0, 0, 0xbf, 0xff],
    ] {
        assert_eq!(read(&mut psi, input), [Err(PsiError::InvalidLength)]);
    }
    for body in [&[0, 1, 0xe0, 0][..], &[0, 1, 0x00, 33], &[0, 1, 0xff, 0xff]] {
        assert_eq!(
            read(&mut psi, &section(0, 1, 0, 0, 0, body)),
            [Err(PsiError::InvalidSyntax)]
        );
    }
    let first = section(0, 1, 0, 0, 1, &[0, 1, 0xe0, 32]);
    assert!(read(&mut psi, &first).is_empty());
    for (n, last) in [(0, 1), (1, 2), (1, 1)] {
        assert_eq!(
            read(&mut psi, &section(0, 1, 0, n, last, &[0, 1, 0xe0, 33])),
            [Err(PsiError::Conflict)]
        );
    }
    assert_eq!(read(&mut psi, PAT).len(), 1);
}

#[test]
fn validates_each_descriptor_loop_and_filters_shared_pmt_pids() {
    let mut psi = Psi::pmt(2, 32);
    assert!(read(&mut psi, PMT).is_empty());
    let update = |body: &[u8]| section(2, 2, 3, 0, 0, body);
    for b in [
        &[0xff, 0xff, 0xf0, 2, 0x05, 1][..],
        &[0xff, 0xff, 0xf0, 0, 0x06, 0xe0, 42, 0xf0, 3, 0x05, 3, 1],
        &[0xff, 0xff, 0xf0, 0, 0x06, 0xe0, 42, 0xf0, 1],
        &[0xff, 0xff, 0xf0, 1, 1],
    ] {
        assert_eq!(
            read(&mut psi, &update(b)),
            [Err(PsiError::InvalidDescriptor)]
        );
    }
    let bad_pid = update(&[0xe0, 32, 0xf0, 0, 2, 0xe0, 32, 0xf0, 0]);
    assert_eq!(read(&mut psi, &bad_pid), [Err(PsiError::Conflict)]);
    let good = update(&[0xe0, 32, 0xf0, 2, 5, 0, 6, 0xe0, 42, 0xf0, 3, 0x52, 1, 0x44]);
    assert_eq!(
        read(&mut psi, &good),
        [Ok(Table::Pmt {
            program: 2,
            version: 3,
            pcr_pid: Some(32),
            streams: vec![Stream {
                pid: 42,
                stream_type: 6,
                descriptors: vec![0x52, 1, 0x44]
            }]
        })]
    );
}

#[test]
fn enforces_limits_even_across_sections() {
    let mut psi = Psi::pat();
    let programs: Vec<u8> = (1..=253u8).flat_map(|i| [0, i, 0xe0, 32]).collect();
    let largest = section(0, 1, 0, 0, 1, &programs);
    assert_eq!(largest.len(), 1025);
    assert!(read(&mut psi, &largest[..2]).is_empty());
    for bytes in largest[2..].chunks(184) {
        psi.push(false, bytes, |_| panic!("incomplete table"));
    }
    let more = section(
        0,
        1,
        0,
        1,
        1,
        &[
            1, 0, 0xe0, 32, 1, 1, 0xe0, 32, 1, 2, 0xe0, 32, 1, 3, 0xe0, 32,
        ],
    );
    assert_eq!(read(&mut psi, &more), [Err(PsiError::TooManyPrograms)]);
    let mut streams = vec![0xff, 0xff, 0xf0, 0];
    for pid in 65..130 {
        streams.extend([2, 0xe0, pid, 0xf0, 0]);
    }
    let pmt = section(2, 1, 0, 0, 0, &streams);
    assert_eq!(
        read(&mut Psi::pmt(1, 32), &pmt),
        [Err(PsiError::TooManyStreams)]
    );
}

#[test]
fn single_bit_corruption_never_replaces_the_table() {
    for section in [PAT, PMT] {
        for bit in 0..section.len() * 8 {
            let mut damaged = section.to_vec();
            damaged[bit / 8] ^= 1 << (bit % 8);
            let mut psi = if section == PAT {
                Psi::pat()
            } else {
                Psi::pmt(1, 32)
            };
            for i in [2, section.len() / 2] {
                psi.push(true, &damaged[..i], |event| assert!(event.is_err()));
                psi.push(false, &damaged[i..], |event| assert!(event.is_err()));
                let updates = read(&mut psi, section);
                assert_eq!(updates.iter().filter(|event| event.is_ok()).count(), 1);
                psi.reset();
            }
        }
    }
}
