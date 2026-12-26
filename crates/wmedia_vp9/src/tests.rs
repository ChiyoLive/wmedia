//! Streams with real headers and made-up samples.
use crate::{
    Error, FRAMES, Feature, Frame, Headers, Vp9,
    decode::{Backend, Pipeline, Start},
};
use std::{collections::BTreeSet, sync::Arc, time::Duration};
use wmedia_core::{
    Bytes, Codec as _, CodecParameters, Output, Packet, PacketFlags, PacketTiming, StreamDesc,
    TimeBase, Video,
    decode::{self, Outcome},
};
use wmedia_h264::bits::BitWriter;

#[derive(Clone, Copy)]
struct Picture {
    profile: u32,
    key: bool,
    show: bool,
    error_resilient: bool,
    // For a picture that is not a keyframe.
    intra_only: bool,
    refresh: u32,
    reference: u32,
    // The size of the reference if there is none.
    size: Option<[u32; 2]>,
    /// The stored probabilities that the picture uses and replaces.
    context: u32,
    tiles: bool,
    /// Which stored probabilities the picture resets.
    reset: u32,
}

const SIZE: [u32; 2] = [640, 360];

const KEY: Picture = Picture {
    profile: 0,
    key: true,
    show: true,
    error_resilient: false,
    intra_only: false,
    refresh: 255,
    reference: 0,
    size: Some(SIZE),
    context: 0,
    tiles: false,
    reset: 0,
};

fn inter(refresh: u32, reference: u32) -> Picture {
    Picture {
        key: false,
        refresh,
        reference,
        size: None,
        ..KEY
    }
}

impl Picture {
    fn size(self, w: &mut BitWriter) {
        for side in self.size.unwrap() {
            w.bits(side - 1, 16).unwrap();
        }
    }

    fn data(self) -> Vec<u8> {
        const SYNC: u32 = 0x49_83_42;
        let mut w = BitWriter::default();
        w.bits(2, 2).unwrap();
        w.flag(self.profile & 1 != 0);
        w.flag(self.profile & 2 != 0);
        w.flag(false);
        w.flag(!self.key);
        w.flag(self.show);
        w.flag(self.error_resilient);
        if self.key {
            w.bits(SYNC, 24).unwrap();
            if self.profile >= 2 {
                w.flag(false);
            }
            // BT.709 with the limited range.
            w.bits(2, 3).unwrap();
            w.flag(false);
            if self.profile & 1 != 0 {
                // 4:4:4.
                w.bits(0, 3).unwrap();
            }
            self.size(&mut w);
        } else {
            if !self.show {
                w.flag(self.intra_only);
            }
            if !self.error_resilient {
                w.bits(self.reset, 2).unwrap();
            }
            if self.intra_only {
                w.bits(SYNC, 24).unwrap();
            }
            w.bits(self.refresh, 8).unwrap();
            if self.intra_only {
                self.size(&mut w);
            } else {
                for _ in 0..3 {
                    w.bits(self.reference, 3).unwrap();
                    w.flag(false);
                }
                match self.size {
                    None => w.flag(true),
                    Some(_) => {
                        w.bits(0, 3).unwrap();
                        self.size(&mut w);
                    }
                }
            }
        }
        // No other size for the display.
        w.flag(false);
        if !self.key && !self.intra_only {
            // Whole or half samples, and a filter for each block.
            w.bits(0b01, 2).unwrap();
        }
        if !self.error_resilient {
            w.bits(0b10, 2).unwrap();
        }
        w.bits(self.context, 2).unwrap();
        w.bits(0, 10).unwrap();
        w.bits(60, 8).unwrap();
        w.bits(0, 4).unwrap();
        // Narrow pictures have a single column of tiles.
        if self.size.is_none_or(|[width, _]| width >= 512) {
            w.flag(self.tiles);
        }
        w.flag(false);
        // The compressed header has one byte.
        w.bits(1, 16).unwrap();
        w.align_zero();
        let mut data = w.aligned_suffix(0).unwrap().to_vec();
        data.push(0);
        if self.tiles {
            data.extend([0, 0, 0, 2, 5, 6]);
        }
        data.extend([7, 8, 9]);
        data
    }
}

fn existing(slot: u8) -> Vec<u8> {
    vec![0x88 | slot]
}

/// Several pictures in one packet.
fn superframe(pictures: &[Picture]) -> Vec<u8> {
    let marker = 0xc0 | (pictures.len() - 1) as u8;
    let pictures: Vec<_> = pictures.iter().map(|p| p.data()).collect();
    let mut packet = pictures.concat();
    packet.push(marker);
    packet.extend(pictures.iter().map(|p| p.len() as u8));
    packet.push(marker);
    packet
}

fn coded(frame: Result<Frame, Error>) -> crate::Header {
    match frame {
        Ok(Frame::Coded(header)) => *header,
        other => panic!("{other:?}"),
    }
}

#[test]
fn headers_inherit_from_earlier_ones() {
    let headers = &mut Headers::default();
    let mut read = |picture: Picture| headers.read(&picture.data());
    assert_eq!(read(inter(1, 0)), Err(Error::MissingReference));
    let key = coded(read(KEY));
    assert!(key.is_intra() && key.resets_state());
    assert_eq!((key.shape.size, key.color.matrix), (SIZE, 1));
    assert_eq!(key.quantizer.base, 60);
    let smaller = Picture {
        size: Some([320, 180]),
        ..inter(1 << 2, 0)
    };
    let next = coded(read(smaller));
    assert_eq!((next.shape.size, next.refresh), ([320, 180], 4));
    assert_eq!(next.references, [0; 3]);
    // Motion vectors come from a shown picture of the same size.
    assert!(!next.previous_motion);
    let next = coded(read(inter(0, 0)));
    assert_eq!((next.shape.size, next.previous_motion), (SIZE, false));
    assert!(coded(read(inter(0, 0))).previous_motion);
    assert_eq!(next.color, key.color);
    // More than twice as small as the reference.
    let tiny = Picture {
        size: Some([318, 180]),
        ..inter(0, 0)
    };
    assert_eq!(read(tiny), Err(Error::Range));
    let mut data = KEY.data();
    data.truncate(data.len() - 3);
    assert_eq!(Headers::default().read(&data), Err(Error::Truncated));
}

#[test]
fn other_formats_are_refused_by_name() {
    for (profile, feature) in [(0, None), (1, Some(Feature::Chroma)), (2, None)] {
        let picture = Picture { profile, ..KEY };
        let header = coded(Headers::default().read(&picture.data()));
        let expected = feature.map_or(Ok(()), |f| Err(Error::Unsupported(f)));
        assert_eq!(header.require_basic(), expected);
        assert_eq!(header.shape.bit_depth, if profile > 1 { 10 } else { 8 });
    }
}

#[test]
fn incomplete_tiles_are_noticed() {
    let picture = Picture { tiles: true, ..KEY };
    let data = picture.data();
    let header = coded(Headers::default().read(&data));
    assert_eq!(header.tiles, [1, 0]);
    assert!(header.has_all_tiles(&data));
    assert!(!header.has_all_tiles(&data[..data.len() - 3]));
    assert!(!header.has_all_tiles(&data[..data.len() - 4]));
}

/// Remembers what it was asked for.
#[derive(Default)]
struct Fake {
    pictures: u32,
    used: Vec<u32>,
    // The decoder of the samples fails for these pictures.
    broken: BTreeSet<u32>,
}

impl decode::Backend for Fake {
    type Picture = (u32, Vec<u32>);
    type Error = Error;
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
            used: picture.1.clone(),
            ..Outcome::default()
        }
    }
}

impl Backend for Fake {
    fn start(&mut self, start: Start<'_, Self::Picture>) -> Result<(), Error> {
        self.used = start.used;
        Ok(())
    }
}

/// Decode packets, of which these pictures fail. Returns the number of each
/// shown picture, the time stamp and whether it is damaged.
fn play(broken: &[u32], packets: &[Vec<u8>]) -> Vec<(u32, i64, bool)> {
    let fake = Fake {
        broken: broken.iter().copied().collect(),
        ..Fake::default()
    };
    let mut decoder = Pipeline::new(fake, 0);
    let stream = Arc::new(StreamDesc {
        media: Video::new(SIZE[0], SIZE[1]).unwrap(),
        codec: CodecParameters {
            codec: Vp9::ID,
            framing: FRAMES,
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

fn damaged(broken: &[u32], packets: &[Vec<u8>]) -> Vec<bool> {
    let shown = play(broken, packets).into_iter();
    shown.map(|(_, _, damaged)| damaged).collect()
}

#[test]
fn hidden_pictures_are_shown_later() {
    let hidden = Picture {
        show: false,
        ..inter(2, 0)
    };
    let packets = [
        // Nothing can be decoded before the first keyframe.
        inter(0, 0).data(),
        KEY.data(),
        superframe(&[hidden, inter(0, 1)]),
        existing(1),
        // Of two layers, the last one is shown.
        superframe(&[inter(0, 0), inter(0, 1)]),
    ];
    let expected = [(0, 1), (2, 2), (1, 3), (4, 4)];
    assert_eq!(
        play(&[], &packets),
        expected.map(|(id, pts)| (id, pts, false))
    );
}

#[test]
fn damage_lasts_until_the_state_is_reset() {
    let other = Picture {
        context: 1,
        ..inter(0, 0)
    };
    let robust = Picture {
        error_resilient: true,
        ..inter(0, 0)
    };
    // The probabilities of picture 1 are wrong, and picture 3 uses them.
    let packets = [
        KEY.data(),
        inter(2, 0).data(),
        inter(0, 1).data(),
        inter(0, 0).data(),
        robust.data(),
        inter(0, 0).data(),
        inter(0, 1).data(),
        KEY.data(),
        inter(0, 1).data(),
    ];
    assert_eq!(
        damaged(&[1], &packets),
        [false, true, true, true, false, false, true, false, false]
    );
    // Other probabilities, and no motion vectors from the last picture.
    let smaller = Picture {
        size: Some([600, 360]),
        ..other
    };
    let packets = [KEY.data(), inter(2, 0).data(), smaller.data()];
    assert_eq!(damaged(&[1], &packets), [false, true, false]);
}

#[test]
fn broken_packets_damage_what_follows() {
    let packets = |broken: Vec<u8>| {
        [
            KEY.data(),
            broken,
            inter(0, 0).data(),
            KEY.data(),
            inter(0, 0).data(),
        ]
    };
    for broken in [vec![0x40, 1, 2], vec![0x82, 0x49], vec![1, 0xc0, 2, 0xc0]] {
        let shown = damaged(&[], &packets(broken.clone()));
        assert_eq!(shown, [false, true, false, false], "{broken:?}");
    }
}

#[test]
fn intra_only_pictures_start_with_unknown_state() {
    let start = Picture {
        intra_only: true,
        show: false,
        size: Some(SIZE),
        ..inter(1, 0)
    };
    let next = inter(0, 0).data();
    let packets = [start.data(), existing(0), next.clone()];
    assert_eq!(damaged(&[], &packets), [true, true]);
    // All probabilities begin with their defaults.
    let start = Picture { reset: 3, ..start };
    let packets = [start.data(), existing(0), next];
    assert_eq!(damaged(&[], &packets), [false, false]);
}
