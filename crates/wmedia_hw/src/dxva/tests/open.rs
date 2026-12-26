//! VP9 and AV1 on the local GPUs.
//!
//! There are no encoders for them here. FFmpeg made these tiny streams with
//! libvpx and libaom without loss, from a square that moves by 8 samples. The
//! official streams in the benchmark test everything else.
use super::*;
use wmedia_core::{CodecId, FramingId, PacketFlags, PacketTiming};

const SIZE: [u32; 2] = [160, 128];

const VP9: [&[u8]; 3] = [
    &[
        0x82, 0x49, 0x83, 0x42, 0x00, 0x09, 0xf0, 0x07, 0xf6, 0x00, 0x38, 0x24, 0x1c, 0x18, 0x00,
        0x00, 0x00, 0x90, 0x7d, 0x8e, 0xbd, 0xa3, 0xa0, 0xeb, 0xda, 0x00, 0x00, 0x78, 0xb3, 0x9a,
        0xe9, 0xb1, 0xec, 0x48, 0x62, 0x2e, 0xd0, 0x7f, 0xdd, 0xfe, 0xc1, 0x80, 0x81, 0x31, 0xc7,
        0x96, 0x58, 0x98, 0x21, 0xf0, 0xc3, 0x59, 0x05, 0x80,
    ],
    &[
        0x86, 0x00, 0x40, 0x92, 0x9c, 0x00, 0x40, 0x00, 0x00, 0x02, 0x00, 0x00, 0x60, 0x77, 0x0f,
        0xb0, 0xbf, 0x00,
    ],
    &[
        0x86, 0x00, 0x40, 0x92, 0x9c, 0x00, 0x40, 0x00, 0x00, 0x02, 0x00, 0x00, 0x59, 0xfa, 0x31,
        0x80,
    ],
];

pub(in crate::dxva) const VP9_TEN_BIT: [&[u8]; 3] = [
    &[
        0x92, 0x49, 0x83, 0x42, 0x00, 0x04, 0xf8, 0x03, 0xfb, 0x00, 0x1c, 0x12, 0x0e, 0x0c, 0x00,
        0x00, 0x00, 0x48, 0x7d, 0x8e, 0xbd, 0xa3, 0xa0, 0xeb, 0xda, 0x00, 0x00, 0x79, 0xa8, 0x90,
        0x74, 0x17, 0x6a, 0xcf, 0x3d, 0x80, 0xb5, 0x38, 0x7d, 0x17, 0x15, 0x67, 0x80, 0x01, 0x02,
        0x63, 0x8f, 0x2c, 0xb1, 0x30, 0x43, 0xe1, 0x86, 0xb2, 0x0b, 0x00,
    ],
    &[
        0x96, 0x00, 0x40, 0x92, 0x9c, 0x00, 0x40, 0x00, 0x00, 0x02, 0x00, 0x00, 0x60, 0x77, 0x0f,
        0xb1, 0xc1, 0x00,
    ],
    &[
        0x96, 0x00, 0x40, 0x92, 0x9c, 0x00, 0x40, 0x00, 0x00, 0x02, 0x00, 0x00, 0x59, 0xfb, 0x0d,
        0x00,
    ],
];

const AV1: [&[u8]; 3] = [
    &[
        0x12, 0x00, 0x0a, 0x0a, 0x00, 0x00, 0x00, 0x03, 0xb4, 0xff, 0xf3, 0xeb, 0xe6, 0x01, 0x32,
        0x27, 0x10, 0x00, 0x80, 0x00, 0x00, 0xb4, 0x51, 0xb4, 0xf0, 0x41, 0xac, 0x01, 0x19, 0x01,
        0xe7, 0xa2, 0x74, 0xb4, 0x56, 0x42, 0xf7, 0x4d, 0x8a, 0xad, 0x43, 0xd3, 0x68, 0x3b, 0x45,
        0x3b, 0x21, 0xa3, 0x22, 0x15, 0x58, 0x67, 0x32, 0xe3, 0x80,
    ],
    &[
        0x12, 0x00, 0x32, 0x11, 0x30, 0x03, 0xc0, 0x80, 0x00, 0x00, 0x46, 0x80, 0x00, 0x40, 0x00,
        0x98, 0x70, 0x13, 0xc3, 0xb3, 0xd0,
    ],
    &[
        0x12, 0x00, 0x32, 0x11, 0x30, 0x05, 0xc1, 0x04, 0x00, 0x00, 0x46, 0x80, 0x00, 0x40, 0x00,
        0x98, 0x70, 0x13, 0xc3, 0xb3, 0xd0,
    ],
];

pub(in crate::dxva) const AV1_TEN_BIT: [&[u8]; 3] = [
    &[
        0x12, 0x00, 0x0a, 0x0a, 0x00, 0x00, 0x00, 0x03, 0xb4, 0xff, 0xf3, 0xeb, 0xe7, 0x01, 0x32,
        0x29, 0x10, 0x00, 0x80, 0x00, 0x00, 0xb4, 0x51, 0xb4, 0xef, 0xd8, 0xc0, 0x58, 0x11, 0x90,
        0x1e, 0x2a, 0x33, 0xd8, 0xb4, 0x56, 0x41, 0xc1, 0xd8, 0xf8, 0xaa, 0xd4, 0x3d, 0x36, 0x81,
        0xdf, 0xe1, 0xcb, 0x21, 0xa3, 0x22, 0x15, 0x58, 0x67, 0x32, 0xe3, 0x80,
    ],
    &[
        0x12, 0x00, 0x32, 0x11, 0x30, 0x03, 0xc0, 0x80, 0x00, 0x00, 0x46, 0x80, 0x00, 0x40, 0x00,
        0x98, 0x70, 0x13, 0xc3, 0xb3, 0xd0,
    ],
    &[
        0x12, 0x00, 0x32, 0x11, 0x30, 0x05, 0xc1, 0x04, 0x00, 0x00, 0x46, 0x80, 0x00, 0x40, 0x00,
        0x98, 0x70, 0x13, 0xc3, 0xb3, 0xd0,
    ],
];

/// The visible samples of a picture, as little-endian words of the least size.
fn pixels(n: usize, bit_depth: u8) -> Vec<u8> {
    let scale = 1 << (bit_depth - 8);
    let mut all = Vec::new();
    let mut push = |value: u16| {
        all.extend(&(value * scale).to_le_bytes()[..usize::from(bit_depth).div_ceil(8)]);
    };
    for y in 0..128 {
        for x in 0..160 {
            let inside = (16 + 8 * n..48 + 8 * n).contains(&x) && (32..64).contains(&y);
            push(if inside { 200 } else { 60 });
        }
    }
    for value in [90, 150] {
        (0..80 * 64).for_each(|_| push(value));
    }
    all
}

/// The three pictures many times, because drivers can keep something of each
/// picture until they have no more room.
fn clip(codec: CodecParameters, pictures: [&[u8]; 3]) -> Vec<Packet<Video>> {
    let stream = Arc::new(StreamDesc {
        media: Video::new(SIZE[0], SIZE[1]).unwrap(),
        codec,
        time_base: TimeBase::new(1, 30).unwrap(),
    });
    let packet = |n: usize| Packet {
        stream: stream.clone(),
        data: Bytes::copy_from_slice(pictures[n % 3]),
        timing: PacketTiming {
            pts: Some(n as i64),
            ..PacketTiming::default()
        },
        flags: PacketFlags::default(),
    };
    (0..60).map(packet).collect()
}

fn parameters(codec: CodecId, framing: FramingId, init_data: &[u8]) -> CodecParameters {
    CodecParameters {
        codec,
        framing,
        init_data: Bytes::copy_from_slice(init_data),
    }
}

fn vp9() -> CodecParameters {
    parameters(Vp9::ID, wmedia_vp9::FRAMES, &[])
}

/// With a record as in MP4, if there is a packet with a sequence header.
fn av1(packet: Option<&[u8]>) -> CodecParameters {
    let record = packet.map(|packet| [&[0x81, 0, 0, 0], packet].concat());
    parameters(Av1::ID, wmedia_av1::UNITS, &record.unwrap_or_default())
}

fn exact<D>(decoder: &mut D, download: &mut Download, clips: &[(Vec<Packet<Video>>, u8)])
where
    D: Decoder<Media = Video, Frame = Frame> + Session<Error: fmt::Debug>,
{
    // The bit depth changes inside of the stream.
    for (packets, bit_depth) in clips {
        let expected = [0, 1, 2].map(|n| pixels(n, *bit_depth));
        let mut count = 0;
        play(decoder, packets, |frame| {
            let frame = download.frame(&frame).unwrap();
            assert_eq!(frame.pts.unwrap().ticks, count as i64);
            assert_eq!(frame.size(), Video::new(SIZE[0], SIZE[1]).unwrap());
            assert!(!frame.damaged);
            assert!(
                h265::visible(&frame) == expected[count % 3],
                "{count} differs"
            );
            count += 1;
        });
        assert_eq!(count, packets.len());
        decoder.reset().unwrap();
    }
}

/// Intact pictures must not be marked with it either.
fn config(interface: Interface) -> DecoderConfig {
    DecoderConfig {
        detect_errors: interface == Interface::D3d12,
        ..Default::default()
    }
}

#[test]
#[ignore = "requires a GPU that decodes VP9"]
fn vp9_frames_are_exact() {
    let clips = [(clip(vp9(), VP9), 8), (clip(vp9(), VP9_TEN_BIT), 10)];
    for interface in [Interface::D3d12, Interface::D3d11] {
        let device = device(interface);
        let mut download = Download::new(&device).unwrap();
        let mut decoder = Vp9Decoder::new(device.clone(), config(interface)).unwrap();
        exact(&mut decoder, &mut download, &clips);
        // The size and the format are only known from the first picture.
        let known = check(&device, &clips[0].0[0].stream);
        assert_eq!(known, Err(Error::MissingParameterSet));
        assert!(!device.lost());
    }
}

#[test]
#[ignore = "requires a GPU that decodes AV1"]
fn av1_frames_are_exact() {
    let clips = [
        (clip(av1(Some(AV1[0])), AV1), 8),
        (clip(av1(None), AV1_TEN_BIT), 10),
    ];
    for interface in [Interface::D3d12, Interface::D3d11] {
        let device = device(interface);
        let mut download = Download::new(&device).unwrap();
        let mut decoder = Av1Decoder::new(device.clone(), config(interface)).unwrap();
        exact(&mut decoder, &mut download, &clips);
        assert_eq!(check(&device, &clips[0].0[0].stream), Ok(()));
        let unknown = check(&device, &clips[1].0[0].stream);
        assert_eq!(unknown, Err(Error::MissingParameterSet));
        assert!(!device.lost());
    }
}
