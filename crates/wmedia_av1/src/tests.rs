//! Streams with real headers and made-up tiles.
use crate::{
    Av1, Error, Feature, Frame, Headers, Kind, Sequence, UNITS, Unit,
    decode::{Backend, MOST_FRAMES, Pipeline, Start},
    units,
};
use std::{collections::BTreeSet, sync::Arc, time::Duration};
use wmedia_core::{
    Bytes, Codec as _, CodecParameters, Output, Packet, PacketFlags, PacketTiming, StreamDesc,
    TimeBase, Video,
    decode::{self, Outcome},
};
use wmedia_h264::bits::BitWriter;

const SEQUENCE: u8 = 1;
const HEADER: u8 = 3;
const TILES: u8 = 4;
const FRAME: u8 = 6;

fn unit(kind: u8, layer: Option<u8>, data: &[u8]) -> Vec<u8> {
    let mut all = vec![kind << 3 | 2 | u8::from(layer.is_some()) << 2];
    all.extend(layer.map(|spatial| spatial << 3));
    let size = data.len();
    all.extend([size as u8 | 0x80, (size >> 7) as u8]);
    all.extend(data);
    all
}

/// 352x288 with order hints of 7 bits. `layers` are those of the first
/// operating point.
fn sequence(layers: u32, bit_depth: u8) -> Vec<u8> {
    let mut w = BitWriter::default();
    w.bits(0, 7).unwrap();
    w.bits(0, 5).unwrap();
    w.bits(layers, 12).unwrap();
    w.bits(4, 5).unwrap();
    w.bits(8, 4).unwrap();
    w.bits(8, 4).unwrap();
    w.bits(351, 9).unwrap();
    w.bits(287, 9).unwrap();
    // No frame numbers or tools.
    w.bits(0, 8).unwrap();
    w.flag(true);
    w.bits(0, 2).unwrap();
    // Neither screen content nor whole motion vectors.
    w.bits(0, 2).unwrap();
    w.bits(6, 3).unwrap();
    w.bits(0, 3).unwrap();
    w.flag(bit_depth > 8);
    w.bits(0, 7).unwrap();
    w.finish_rbsp()
}

#[derive(Clone, Copy)]
struct Picture {
    kind: Kind,
    show: bool,
    hint: u32,
    refresh: u32,
    references: [u32; 7],
    /// Only the first and the fourth reference are written.
    short: bool,
    /// Two columns of tiles.
    split: bool,
}

const KEY: Picture = Picture {
    kind: Kind::Key,
    show: true,
    hint: 0,
    refresh: 255,
    references: [0; 7],
    short: false,
    split: false,
};

fn inter(hint: u32, refresh: u32, reference: u32) -> Picture {
    Picture {
        kind: Kind::Inter,
        hint,
        refresh,
        references: [reference; 7],
        ..KEY
    }
}

impl Picture {
    fn header(self) -> Vec<u8> {
        let mut w = BitWriter::default();
        let intra = self.kind != Kind::Inter;
        w.flag(false);
        w.bits(self.kind as u32, 2).unwrap();
        w.flag(self.show);
        if !self.show {
            w.flag(true);
        }
        if !(self.kind == Kind::Key && self.show) {
            w.flag(false);
        }
        // The probabilities stay the same, and the size is the largest.
        w.flag(true);
        w.flag(false);
        w.bits(self.hint, 7).unwrap();
        if !intra {
            w.bits(7, 3).unwrap();
        }
        if !(self.kind == Kind::Key && self.show) {
            w.bits(self.refresh, 8).unwrap();
        }
        if !intra {
            w.flag(self.short);
            if self.short {
                w.bits(self.references[0], 3).unwrap();
                w.bits(self.references[3], 3).unwrap();
            } else {
                for slot in self.references {
                    w.bits(slot, 3).unwrap();
                }
            }
        }
        // No other size for the display.
        w.flag(false);
        if !intra {
            w.bits(0b010, 3).unwrap();
        }
        // Tiles of the same size.
        w.flag(true);
        w.flag(self.split);
        if self.split {
            w.flag(false);
        }
        w.flag(false);
        if self.split {
            // The first context, and sizes with one byte.
            w.bits(0, 3).unwrap();
        }
        w.bits(100, 8).unwrap();
        w.bits(0, 4).unwrap();
        w.bits(0, 2).unwrap();
        // The loop filter is off.
        w.bits(0, 16).unwrap();
        w.flag(true);
        if !intra {
            w.flag(false);
        }
        w.flag(false);
        if !intra {
            w.bits(0, 7).unwrap();
        }
        w.align_zero();
        w.aligned_suffix(0).unwrap().to_vec()
    }

    fn frame(self, layer: Option<u8>) -> Vec<u8> {
        let mut data = self.header();
        data.extend([1, 2, 3]);
        unit(FRAME, layer, &data)
    }
}

fn existing(slot: u8) -> Vec<u8> {
    unit(HEADER, None, &[0x80 | slot << 4, 0])
}

fn read(headers: &mut Headers, picture: Picture) -> Result<Frame, Error> {
    let sequence = Sequence::read(&sequence(0, 8)).unwrap();
    let data = picture.header();
    let (frame, bytes) = headers.read(&data, &sequence, [0; 2])?;
    assert_eq!(bytes, data.len());
    Ok(frame)
}

fn coded(frame: Result<Frame, Error>) -> crate::Header {
    match frame {
        Ok(Frame::Coded(header)) => *header,
        other => panic!("{other:?}"),
    }
}

#[test]
fn headers_inherit_from_references() {
    let headers = &mut Headers::default();
    assert_eq!(read(headers, inter(1, 1, 0)), Err(Error::MissingReference));
    let key = coded(read(headers, KEY));
    assert_eq!(
        (key.kind, key.size, key.refresh),
        (Kind::Key, [352, 288], 255)
    );
    assert!(key.is_restart() && key.is_intra());
    let next = coded(read(headers, inter(1, 2, 3)));
    assert_eq!(
        (next.references, next.refresh, next.order_hint),
        ([3; 7], 2, 1)
    );
    assert_eq!(
        (next.quantizer.base, next.filter, next.transforms),
        (100, 4, 2)
    );
    let tiles = coded(read(
        headers,
        Picture {
            split: true,
            ..inter(2, 0, 1)
        },
    ))
    .tiles;
    assert_eq!(
        (&tiles.widths[..], &tiles.heights[..]),
        (&[3, 3][..], &[5][..])
    );
}

#[test]
fn near_references_are_found() {
    let headers = &mut Headers::default();
    for picture in [
        Picture { hint: 10, ..KEY },
        inter(20, 1 << 1, 0),
        inter(30, 1 << 2, 0),
        inter(5, 1 << 3, 0),
        inter(40, 1 << 4, 0),
    ] {
        read(headers, picture).unwrap();
    }
    let picture = Picture {
        references: [1, 0, 0, 3, 0, 0, 0],
        short: true,
        ..inter(25, 0, 0)
    };
    let header = coded(read(headers, picture));
    assert_eq!(header.references, [1, 7, 6, 3, 2, 5, 4]);
    // The named ones must be shown earlier.
    let picture = Picture {
        references: [2, 0, 0, 3, 0, 0, 0],
        ..picture
    };
    assert_eq!(read(headers, picture), Err(Error::Range));
}

/// Remembers what it was asked for.
#[derive(Default)]
struct Fake {
    pictures: u32,
    used: Vec<u32>,
    // The decoder of the samples fails for these pictures.
    broken: BTreeSet<u32>,
    tiles: Vec<Vec<Vec<u8>>>,
}

impl decode::Backend for Fake {
    type Picture = (u32, Vec<u32>);
    type Error = Error;
    fn room(&self) -> usize {
        usize::MAX
    }
    fn wait_for_room(&self, _: usize, _: Duration) -> bool {
        true
    }
    fn submit(&mut self) -> Result<Self::Picture, Error> {
        self.pictures += 1;
        Ok((self.pictures - 1, std::mem::take(&mut self.used)))
    }
    fn reset(&mut self) {}
    fn is_complete(&self, _: &Self::Picture) -> bool {
        true
    }
    fn wait(&self, _: &Self::Picture, _: Duration) -> bool {
        true
    }
    fn outcome(&self, picture: &Self::Picture) -> Outcome {
        Outcome {
            lost: self.broken.contains(&picture.0),
            missing: false,
            unknown: false,
            used: picture.1.clone(),
        }
    }
}

impl Backend for Fake {
    fn start(&mut self, start: Start<'_, Self::Picture>) -> Result<(), Error> {
        self.used = start.used;
        let tiles = start.tiles.iter().map(|tile| tile.to_vec());
        self.tiles.push(tiles.collect());
        Ok(())
    }
}

fn pipeline(broken: &[u32]) -> Pipeline<Fake> {
    let fake = Fake {
        broken: broken.iter().copied().collect(),
        ..Fake::default()
    };
    Pipeline::new(fake, 0)
}

/// Decode packets. Returns the number of each shown picture, the time stamp
/// and whether it is damaged.
fn play(decoder: &mut Pipeline<Fake>, packets: &[Vec<u8>]) -> Vec<(u32, i64, bool)> {
    let stream = Arc::new(StreamDesc {
        media: Video::new(352, 288).unwrap(),
        codec: CodecParameters {
            codec: Av1::ID,
            framing: UNITS,
            init_data: Bytes::new(),
        },
        time_base: TimeBase::new(1, 30).unwrap(),
    });
    let mut shown = Vec::new();
    for (pts, data) in (0..).zip(packets) {
        let packet = Packet {
            stream: stream.clone(),
            data: data.clone().into(),
            timing: PacketTiming {
                pts: Some(pts),
                ..PacketTiming::default()
            },
            flags: PacketFlags::default(),
        };
        decoder.send(packet).map_err(|_| "refused").unwrap();
        while let Output::Ready(picture) = decoder.receive().unwrap() {
            let pts = picture.info.pts.unwrap().ticks;
            shown.push((picture.picture.0, pts, picture.damaged));
        }
    }
    shown
}

fn start(layers: u32) -> Vec<u8> {
    [unit(SEQUENCE, None, &sequence(layers, 8)), KEY.frame(None)].concat()
}

#[test]
fn hidden_pictures_are_shown_later() {
    let mut decoder = pipeline(&[]);
    let hidden = Picture {
        show: false,
        ..inter(8, 2, 0)
    };
    let packets = [
        // Nothing can be decoded before the first keyframe.
        inter(1, 0, 0).frame(None),
        start(0),
        [hidden.frame(None), inter(1, 0, 1).frame(None)].concat(),
        existing(1),
        // Two pictures in one packet.
        [existing(1), inter(9, 0, 1).frame(None)].concat(),
    ];
    let shown = play(&mut decoder, &packets);
    let expected = [(0, 1), (2, 2), (1, 3), (1, 4), (3, 4)];
    assert_eq!(shown, expected.map(|(id, pts)| (id, pts, false)));
}

#[test]
fn a_shown_keyframe_replaces_all_references() {
    let mut decoder = pipeline(&[0]);
    let hidden = Picture {
        show: false,
        refresh: 4,
        ..KEY
    };
    let packets = [
        start(0),
        hidden.frame(None),
        inter(1, 0, 0).frame(None),
        existing(2),
        inter(1, 0, 0).frame(None),
    ];
    let shown = play(&mut decoder, &packets);
    assert_eq!(
        shown,
        [(0, 0, true), (2, 2, true), (1, 3, false), (3, 4, false)]
    );
}

#[test]
fn damage_follows_the_references() {
    let mut decoder = pipeline(&[1]);
    let packets = [
        start(0),
        inter(1, 2, 0).frame(None),
        inter(2, 4, 0).frame(None),
        inter(3, 8, 1).frame(None),
        inter(4, 0, 3).frame(None),
        inter(5, 0, 2).frame(None),
    ];
    let damaged = |shown: Vec<(u32, i64, bool)>| -> Vec<bool> {
        shown.into_iter().map(|(_, _, damaged)| damaged).collect()
    };
    let shown = damaged(play(&mut decoder, &packets));
    assert_eq!(shown, [false, true, false, true, true, false]);
    // Nobody knows what a broken picture has replaced.
    for broken in [
        &unit(FRAME, None, &[0x30])[..],
        &[0x92, 0],
        &unit(HEADER, None, &inter(1, 0, 0).header()),
        &packets[1][..packets[1].len() - 1],
    ] {
        let mut decoder = pipeline(&[]);
        let packets = [
            start(0),
            broken.to_vec(),
            inter(2, 0, 0).frame(None),
            start(0),
            inter(1, 0, 0).frame(None),
        ];
        let shown = damaged(play(&mut decoder, &packets));
        assert_eq!(shown, [false, true, false, false], "{broken:?}");
    }
}

#[test]
fn tiles_come_in_groups() {
    let mut decoder = pipeline(&[]);
    let header = Picture { split: true, ..KEY }.header();
    // The number of the first and the last tile, each with one bit.
    let groups = [
        unit(TILES, None, &[0b1000_0000, 7, 8]),
        unit(TILES, None, &[0b1110_0000, 9]),
    ];
    let header = unit(HEADER, None, &header);
    let sequence = unit(SEQUENCE, None, &sequence(0, 8));
    let complete = [&sequence[..], &header, &groups[0], &header, &groups[1]].concat();
    let missing = [&header[..], &groups[1]].concat();
    let shown = play(&mut decoder, &[complete, missing]);
    assert_eq!(shown, [(0, 0, false)]);
    assert_eq!(decoder.backend().tiles, [[vec![7, 8], vec![9]]]);
}

#[test]
fn only_the_largest_layer_is_shown() {
    // Two spatial layers in the first operating point, and three in packets.
    let mut decoder = pipeline(&[]);
    let packet = [
        unit(SEQUENCE, None, &sequence(0x301, 8)),
        KEY.frame(Some(0)),
        inter(0, 0, 0).frame(Some(1)),
        inter(0, 0, 0).frame(Some(2)),
    ];
    let shown = play(&mut decoder, &[packet.concat()]);
    assert_eq!(shown, [(1, 0, false)]);
    assert_eq!(decoder.backend().pictures, 2);
}

#[test]
fn packets_have_a_limit() {
    let mut decoder = pipeline(&[]);
    let many = vec![inter(1, 0, 0).frame(None); MOST_FRAMES + 1].concat();
    let shown = play(&mut decoder, &[start(0), many, inter(1, 0, 0).frame(None)]);
    assert_eq!(shown.len(), 1 + MOST_FRAMES + 1);
    assert!(shown.last().unwrap().2);
}

#[test]
fn records_have_a_sequence_header() {
    let mut data = vec![0x81, 0, 0, 0];
    assert_eq!(
        crate::Av1Record::read(data.clone().into()),
        Err(Error::MissingSequence)
    );
    data.extend(unit(SEQUENCE, None, &sequence(0, 10)));
    let record = crate::Av1Record::read(data.into()).unwrap();
    assert_eq!(record.size, Video::new(352, 288).unwrap());
    assert_eq!(record.sequence.shape.bit_depth, 10);
    assert_eq!(record.sequence.require_basic(), Ok(()));
    let mut sequence = record.sequence;
    sequence.shape.bit_depth = 12;
    let error = Error::Unsupported(Feature::BitDepth);
    assert_eq!(sequence.require_basic(), Err(error));
    assert_eq!(units(&[]).collect::<Vec<Result<Unit<'_>, _>>>(), []);
}
