//! H.265 on the local GPUs.
//!
//! There is no H.265 encoder here. A small one writes blocks of raw samples
//! and copies of other pictures, so the right pictures are known exactly. The
//! official streams in the benchmark test everything else.
use super::*;
use wmedia_core::{PacketFlags, PacketTiming};
use wmedia_h264::{
    bits::BitWriter,
    cabac::{LPS, TRANSITION},
    nal::append_annex_b,
};
use wmedia_h265::{ANNEX_B, H265, LENGTH_PREFIXED, nal};

const IDR: u8 = 19;
const TRAILING: u8 = 1;
/// Pictures between two IDR pictures.
const PERIOD: usize = 12;

/// Arithmetic encoder of ITU-T H.265 §9.3.4.
struct Coder {
    bits: BitWriter,
    low: u32,
    range: u32,
    outstanding: u32,
    first: bool,
}

impl Coder {
    fn new(bits: BitWriter) -> Self {
        Self {
            bits,
            low: 0,
            range: 510,
            outstanding: 0,
            first: true,
        }
    }

    fn put(&mut self, bit: bool) {
        if !std::mem::take(&mut self.first) {
            self.bits.flag(bit);
        }
        for _ in 0..std::mem::take(&mut self.outstanding) {
            self.bits.flag(!bit);
        }
    }

    fn renormalize(&mut self) {
        while self.range < 256 {
            if self.low < 256 {
                self.put(false);
            } else if self.low >= 512 {
                self.low -= 512;
                self.put(true);
            } else {
                self.low -= 256;
                self.outstanding += 1;
            }
            self.range *= 2;
            self.low *= 2;
        }
    }

    fn one(&mut self, model: &mut u8) {
        let part = LPS[usize::from(*model >> 1)][(self.range >> 6 & 3) as usize];
        self.range -= u32::from(part);
        if *model & 1 == 0 {
            self.low += self.range;
            self.range = part.into();
        }
        *model = TRANSITION[usize::from(*model)][1];
        self.renormalize();
    }

    /// A bin that ends the arithmetic code if it is set.
    fn end(&mut self, end: bool) {
        self.range -= 2;
        if end {
            self.low += self.range;
            self.range = 2;
        }
        self.renormalize();
        if end {
            self.put(self.low >> 9 & 1 == 1);
            self.bits.bits(self.low >> 7 & 3 | 1, 2).unwrap();
        }
    }
}

/// Context model from its initialization value.
fn model(value: i32, qp: i32) -> u8 {
    let slope = (value >> 4) * 5 - 45;
    let offset = ((value & 15) << 3) - 16;
    let p = (((slope * qp) >> 4) + offset).clamp(1, 126) as u8;
    if p <= 63 {
        (63 - p) * 2
    } else {
        (p - 64) * 2 + 1
    }
}

#[derive(Clone, Copy)]
pub(in crate::dxva) struct Shape {
    size: [u32; 2],
    bit_depth: u8,
}

impl Shape {
    fn blocks(self) -> [usize; 2] {
        self.size.map(|side| side.div_ceil(16) as usize)
    }

    fn unit(self, kind: u8, bits: Vec<u8>) -> Vec<u8> {
        let mut data = Vec::new();
        append_annex_b(&mut data, kind << 1, &[&[1], &bits[..]].concat()).unwrap();
        data
    }

    pub(in crate::dxva) fn parameter_sets(self) -> Vec<u8> {
        let depth = u32::from(self.bit_depth);
        let mut w = BitWriter::default();
        let values = |w: &mut BitWriter, all: &[u32]| all.iter().for_each(|&n| w.ue(n));
        w.bits(0, 7).unwrap();
        w.flag(true);
        // Main or Main 10, progressive, level 4.1.
        let profile = if depth > 8 { 2 } else { 1 };
        w.bits(profile, 8).unwrap();
        w.bits(1 << (31 - profile), 32).unwrap();
        w.bits(0b1001, 4).unwrap();
        w.bits(0, 32).unwrap();
        w.bits(0, 12).unwrap();
        w.bits(123, 8).unwrap();
        let coded = self.blocks().map(|n| 16 * n as u32);
        values(&mut w, &[0, 1, coded[0], coded[1]]);
        w.flag(true);
        let [right, bottom] = [0, 1].map(|i| (coded[i] - self.size[i]) / 2);
        values(&mut w, &[0, right, 0, bottom, depth - 8, depth - 8, 4]);
        // Four pictures, one of which may wait for another.
        w.flag(true);
        values(&mut w, &[3, 1, 0]);
        // Coding blocks of 16 samples, transform blocks of 4 to 16.
        values(&mut w, &[1, 0, 0, 2, 0, 0]);
        // No scaling lists, asymmetric partitions or adaptive offset.
        w.bits(0, 3).unwrap();
        // Raw blocks of 16 samples without filters.
        w.flag(true);
        w.bits(depth - 1, 4).unwrap();
        w.bits(depth - 1, 4).unwrap();
        values(&mut w, &[1, 0]);
        w.flag(true);
        // No sets of references, long-term ones, or tools.
        w.ue(0);
        w.bits(0, 5).unwrap();
        let mut data = self.unit(33, w.finish_rbsp());
        let mut w = BitWriter::default();
        values(&mut w, &[0, 0]);
        w.bits(0, 7).unwrap();
        values(&mut w, &[0, 0]);
        w.se(0);
        w.bits(0, 3).unwrap();
        w.se(0);
        w.se(0);
        w.bits(0, 7).unwrap();
        // Deblocking is off.
        w.bits(0b101, 3).unwrap();
        w.bits(0, 2).unwrap();
        w.ue(0);
        w.bits(0, 2).unwrap();
        data.extend(self.unit(34, w.finish_rbsp()));
        data
    }

    fn sample(self, n: usize, plane: usize, x: usize, y: usize) -> u32 {
        let value = (x + 3 * n) / 5 * 37 + (y + n) / 3 * 11 + plane * 90 + x * y % 7;
        value as u32 % (1 << self.bit_depth)
    }

    /// Visible samples as little-endian words of the least size.
    fn pixels(self, n: usize) -> Vec<u8> {
        let mut all = Vec::new();
        for plane in 0..3 {
            let [w, h] = self.size.map(|v| v.div_ceil(1 + u32::from(plane > 0)));
            for y in 0..h as usize {
                for x in 0..w as usize {
                    let bytes = self.sample(n, plane, x, y).to_le_bytes();
                    all.extend(&bytes[..usize::from(self.bit_depth).div_ceil(8)]);
                }
            }
        }
        all
    }

    /// A picture with new samples, or a copy of the one before. `earlier` and
    /// `later` are the distances to pictures that stay in memory.
    fn picture(self, n: usize, new: bool, earlier: Option<u32>, later: Option<u32>) -> Vec<u8> {
        let place = n % PERIOD;
        let kind = if place == 0 { IDR } else { TRAILING };
        let mut w = BitWriter::default();
        w.flag(true);
        if kind == IDR {
            w.flag(false);
        }
        w.ue(0);
        w.ue(if new { 2 } else { 1 });
        if kind != IDR {
            w.bits(place as u32, 8).unwrap();
            w.flag(false);
            w.ue(earlier.iter().len() as u32);
            w.ue(later.iter().len() as u32);
            if let Some(distance) = earlier {
                w.ue(distance - 1);
                w.flag(!new);
            }
            if let Some(distance) = later {
                w.ue(distance - 1);
                w.flag(false);
            }
        }
        if !new {
            // One reference, one candidate to merge with.
            w.flag(false);
            w.ue(4);
        }
        w.se(0);
        w.flag(true);
        w.align_zero();
        let [columns, rows] = self.blocks();
        let mut coder = Coder::new(w);
        let mut whole = model(184, 26);
        let mut skip = [197, 185, 201].map(|value| model(value, 26));
        for at in 0..columns * rows {
            let (left, top) = (at % columns, at / columns);
            if new {
                coder.one(&mut whole);
                coder.end(true);
                let mut w = coder.bits;
                w.align_zero();
                for plane in 0..3 {
                    let side = if plane == 0 { 16 } else { 8 };
                    for i in 0..side * side {
                        let (x, y) = (side * left + i % side, side * top + i / side);
                        w.bits(self.sample(n, plane, x, y), self.bit_depth).unwrap();
                    }
                }
                coder = Coder::new(w);
            } else {
                let neighbors = usize::from(left > 0) + usize::from(top > 0);
                coder.one(&mut skip[neighbors]);
            }
            coder.end(at + 1 == columns * rows);
        }
        // The last bit of the arithmetic code ends the slice.
        let mut bits = coder.bits;
        bits.align_zero();
        self.unit(kind, bits.aligned_suffix(0).unwrap().to_vec())
    }

    /// Every second picture is a copy, and most of these follow a picture
    /// that is shown later. `start` is the first time stamp.
    fn clip(self, frames: usize, start: i64) -> (Vec<Packet<Video>>, Vec<Vec<u8>>) {
        assert!(frames.is_multiple_of(2));
        let time_base = TimeBase::new(1, 30).unwrap();
        let stream = Arc::new(StreamDesc {
            media: Video::new(self.size[0], self.size[1]).unwrap(),
            codec: CodecParameters {
                codec: H265::ID,
                framing: ANNEX_B,
                init_data: self.parameter_sets().into(),
            },
            time_base,
        });
        let mut packets = Vec::new();
        let mut push = |n: usize, data: Vec<u8>| {
            packets.push(Packet {
                stream: stream.clone(),
                data: data.into(),
                timing: PacketTiming {
                    pts: Some(start + n as i64),
                    ..PacketTiming::default()
                },
                flags: PacketFlags::default(),
            });
        };
        for n in (0..frames).step_by(PERIOD) {
            push(n, self.picture(n, true, None, None));
            // 0 2 1, 4 3, ...
            let last = PERIOD.min(frames - n) - 1;
            for i in (2..=last).step_by(2) {
                push(n + i, self.picture(n + i, true, Some(2), None));
                push(n + i - 1, self.picture(n + i - 1, false, Some(1), Some(1)));
            }
            push(n + last, self.picture(n + last, false, Some(1), None));
        }
        let pictures = (0..frames).map(|n| self.pixels(n - n % 2)).collect();
        (packets, pictures)
    }
}

pub(in crate::dxva) const SHAPES: [Shape; 3] = [
    Shape {
        size: [174, 146],
        bit_depth: 8,
    },
    Shape {
        size: [174, 146],
        bit_depth: 10,
    },
    Shape {
        size: [320, 240],
        bit_depth: 8,
    },
];

fn decoder(device: &Device) -> H265Decoder {
    H265Decoder::new(device.clone(), DecoderConfig::default()).unwrap()
}

/// Samples of 10 bits are at the upper end of 16.
pub(super) fn visible(frame: &AnyFrame) -> Vec<u8> {
    let wide = frame.format() == PixelFormat::P010;
    let bytes = if wide { 2 } else { 1 };
    let mut all = Vec::new();
    let [w, h] = [frame.size().width, frame.size().height].map(|v| v.get() as usize);
    for (plane, first, step) in [(0, 0, 1), (1, 0, 2), (1, 1, 2)] {
        let [w, h] = [w, h].map(|side| side.div_ceil(step));
        let plane = frame.plane(plane).unwrap();
        for row in plane.data.chunks(plane.stride).take(h) {
            for sample in row.chunks(bytes).skip(first).step_by(step).take(w) {
                if let [low, high] = *sample {
                    let value = u16::from_le_bytes([low, high]);
                    assert_eq!(value & 63, 0);
                    all.extend((value >> 6).to_le_bytes());
                } else {
                    all.extend(sample);
                }
            }
        }
    }
    all
}

#[test]
#[ignore = "requires a GPU that decodes H.265"]
fn h265_frames_are_exact() {
    // Size and bit depth change inside of the stream.
    let mut packets = Vec::new();
    let mut expected = Vec::new();
    for shape in SHAPES {
        let (more, pictures) = shape.clip(30, expected.len() as i64);
        packets.extend(more);
        let format = if shape.bit_depth > 8 {
            PixelFormat::P010
        } else {
            PixelFormat::Nv12
        };
        expected.extend(pictures.into_iter().map(|p| (format, shape.size, p)));
    }
    for interface in [Interface::D3d12, Interface::D3d11] {
        let device = device(interface);
        assert_eq!(check(&device, &packets[0].stream), Ok(()));
        let mut download = Download::new(&device).unwrap();
        let mut decoder = decoder(&device);
        for _ in 0..2 {
            let mut count = 0;
            play(&mut decoder, &packets, |frame| {
                let frame = download.frame(&frame).unwrap();
                let (format, size, pixels) = &expected[count];
                assert_eq!(frame.pts.unwrap().ticks, count as i64);
                assert_eq!(frame.format(), *format);
                assert_eq!(frame.size(), Video::new(size[0], size[1]).unwrap());
                assert!(!frame.damaged);
                assert!(visible(&frame) == *pixels, "{interface:?} {count} differs");
                count += 1;
            });
            assert_eq!(count, expected.len());
            decoder.reset().unwrap();
        }
        assert!(!device.lost());
    }
}

/// The packets as they are in MP4 and Matroska.
fn in_container(packets: &[Packet<Video>]) -> Vec<Packet<Video>> {
    const START_CODE: usize = 4;
    let old = &packets[0].stream;
    let mut record = vec![0; 21];
    record[0] = 1;
    // Four bytes per length, then one array for each parameter set.
    record.extend([3, 2]);
    for unit in nal::annex_b_units(&old.codec.init_data) {
        record.extend([unit[0] >> 1, 0, 1]);
        record.extend((unit.len() as u16).to_be_bytes());
        record.extend(unit);
    }
    let stream = Arc::new(StreamDesc {
        codec: CodecParameters {
            framing: LENGTH_PREFIXED,
            init_data: record.into(),
            ..old.codec.clone()
        },
        ..StreamDesc::clone(old)
    });
    let convert = |packet: &Packet<Video>| {
        // Each has a single slice.
        let unit = &packet.data[START_CODE..];
        let length = (unit.len() as u32).to_be_bytes();
        Packet {
            stream: stream.clone(),
            data: [&length[..], unit].concat().into(),
            timing: packet.timing,
            flags: packet.flags,
        }
    };
    packets.iter().map(convert).collect()
}

#[test]
#[ignore = "requires a GPU that decodes H.265"]
fn h265_samples_of_a_container_are_decoded() {
    let (packets, expected) = SHAPES[1].clip(20, 0);
    let packets = in_container(&packets);
    let device = device(Interface::D3d12);
    assert_eq!(check(&device, &packets[0].stream), Ok(()));
    let mut download = Download::new(&device).unwrap();
    let mut expected = expected.iter();
    play(&mut decoder(&device), &packets, |frame| {
        let frame = download.frame(&frame).unwrap();
        assert!(visible(&frame) == *expected.next().unwrap());
    });
    assert_eq!(expected.len(), 0);
}

#[test]
#[ignore = "requires a GPU that decodes H.265"]
fn lost_h265_pictures_are_reported() {
    let (packets, _) = SHAPES[0].clip(36, 0);
    for interface in [Interface::D3d12, Interface::D3d11] {
        let device = device(interface);
        // Picture 14, which only picture 15 refers to.
        let mut rest = packets.clone();
        let at = rest.iter().position(|p| p.timing.pts == Some(14)).unwrap();
        rest.remove(at);
        let mut damaged = Vec::new();
        play(&mut decoder(&device), &rest, |frame| {
            damaged.extend(frame.pts.filter(|_| frame.damaged).map(|pts| pts.ticks));
        });
        assert_eq!(damaged, [15]);
    }
}

#[test]
#[ignore = "requires a GPU that decodes H.265"]
fn errors_inside_of_h265_slices_are_found_on_request() {
    let (mut packets, _) = SHAPES[2].clip(36, 0);
    // The headers of picture 14 stay intact.
    let at = packets.iter().position(|p| p.timing.pts == Some(14));
    let packet = &mut packets[at.unwrap()];
    let mut data = packet.data.to_vec();
    data.truncate(2000);
    packet.data = data.into();
    for interface in [Interface::D3d12, Interface::D3d11] {
        let device = device(interface);
        let config = DecoderConfig {
            detect_errors: true,
            ..Default::default()
        };
        let detecting = H265Decoder::new(device.clone(), config);
        if interface == Interface::D3d11 {
            assert_eq!(detecting.err(), Some(Error::NoErrorReports));
            continue;
        }
        let mut damaged = Vec::new();
        play(&mut detecting.unwrap(), &packets, |frame| {
            damaged.extend(frame.pts.filter(|_| frame.damaged).map(|pts| pts.ticks));
        });
        assert_eq!(damaged, [14, 15]);
        assert!(!device.lost());
    }
}

/// NVIDIA's driver claims this size and then loses the device.
#[test]
#[ignore = "requires a GPU that decodes H.265"]
fn refused_h265_streams_leave_the_device_alive() {
    let small = Shape {
        size: [128, 240],
        bit_depth: 8,
    };
    let (packets, _) = small.clip(2, 0);
    for interface in [Interface::D3d12, Interface::D3d11] {
        let device = device(interface);
        assert_eq!(check(&device, &packets[0].stream), Err(Error::NoDecoder));
        let result = decoder(&device).send(packets[0].clone());
        assert!(matches!(
            result,
            Err(SubmitError::Failed(_, Error::NoDecoder))
        ));
        assert!(!device.lost());
    }
}
