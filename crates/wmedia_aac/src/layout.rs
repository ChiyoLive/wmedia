//! Speakers of the elements in an access unit.
use crate::{Error, Reader, Writer};
use wmedia_core::Speaker::{self, *};

/// Channels of one element.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Channels {
    /// Single channel element.
    Single(Speaker),
    /// Channel pair element.
    Pair(Speaker, Speaker),
    /// Low frequency element.
    Low,
}

impl Channels {
    /// Speakers in the order of the element.
    pub fn speakers(self) -> impl Iterator<Item = Speaker> {
        let (first, second) = match self {
            Self::Single(s) => (s, None),
            Self::Pair(l, r) => (l, Some(r)),
            Self::Low => (LowFrequency, None),
        };
        std::iter::once(first).chain(second)
    }
}

/// Element of an access unit that carries sound.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Element {
    /// Instance tag, if the stream description assigns one. Otherwise the
    /// elements are known by their order.
    pub tag: Option<u8>,
    /// Kind and speakers.
    pub channels: Channels,
}

// More elements than this need more than eight channels or repeat a speaker.
const MAX_ELEMENTS: usize = 8;

/// Where the channels are.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Layout {
    /// Channel configuration of the standard.
    Standard(u8),
    /// Listed in a program config element.
    Program {
        elements: [Option<Element>; MAX_ELEMENTS],
    },
}

const FRONT: Channels = Channels::Pair(FrontLeft, FrontRight);
const INNER: Channels = Channels::Pair(FrontLeftOfCenter, FrontRightOfCenter);
const SIDE: Channels = Channels::Pair(SideLeft, SideRight);
const BACK: Channels = Channels::Pair(BackLeft, BackRight);
const CENTER: Channels = Channels::Single(FrontCenter);
const REAR: Channels = Channels::Single(BackCenter);

impl Layout {
    pub fn elements(&self) -> Vec<Element> {
        let list: &[Channels] = match self {
            Self::Program { elements } => return elements.iter().flatten().copied().collect(),
            Self::Standard(1) => &[CENTER],
            Self::Standard(2) => &[FRONT],
            Self::Standard(3) => &[CENTER, FRONT],
            Self::Standard(4) => &[CENTER, FRONT, REAR],
            Self::Standard(5) => &[CENTER, FRONT, BACK],
            Self::Standard(6) => &[CENTER, FRONT, BACK, Channels::Low],
            Self::Standard(7) => &[CENTER, INNER, FRONT, BACK, Channels::Low],
            Self::Standard(11) => &[CENTER, FRONT, SIDE, REAR, Channels::Low],
            Self::Standard(_) => &[CENTER, FRONT, SIDE, BACK, Channels::Low],
        };
        let element = |&channels| Element {
            tag: None,
            channels,
        };
        list.iter().map(element).collect()
    }

    /// Read a program config element. The front counts from the center
    /// outwards and the back towards the center. Two single channels can
    /// stand for a pair.
    pub fn read(r: &mut Reader) -> Result<Self, Error> {
        r.bits(4 + 2 + 4)?; // tag, object type, sample rate
        let counts = [r.bits(4)?, r.bits(4)?, r.bits(4)?];
        let (low, data, coupling) = (r.bits(2)?, r.bits(3)?, r.bits(4)?);
        for size in [4, 4, 3] {
            // Advice for a mixdown.
            if r.bits(1)? != 0 {
                r.bits(size)?;
            }
        }
        let mut places = [const { Vec::new() }; 3];
        for (place, count) in places.iter_mut().zip(counts) {
            for _ in 0..count {
                place.push((r.bits(1)? != 0, r.bits(4)? as u8));
            }
        }
        let mut low_tags = Vec::new();
        for _ in 0..low {
            low_tags.push(r.bits(4)? as u8);
        }
        for _ in 0..data {
            r.bits(4)?;
        }
        for _ in 0..coupling {
            r.bits(5)?;
        }
        r.align();
        let mut comment = Vec::new();
        for _ in 0..r.bits(8)? {
            comment.push(r.bits(8)? as u8);
        }
        // The comment can say with two bits for each element that speakers
        // are higher or lower than the others. A mark comes before the bits
        // and a checksum after them.
        const HEIGHTS: u8 = 0xac;
        let size = places.iter().map(Vec::len).sum::<usize>().div_ceil(4);
        if let [HEIGHTS, heights @ .., _checksum] = &comment[..]
            && heights.len() == size
            && heights.iter().any(|&b| b != 0)
        {
            return Err(Error::Unsupported);
        }
        let [front, side, back] = &places;
        let channels = |place: &[(bool, u8)]| -> usize {
            place.iter().map(|&(pair, _)| 1 + usize::from(pair)).sum()
        };
        let mut elements = Vec::new();
        let mut assign = |place: &[(bool, u8)], speakers: &[Speaker]| {
            let mut speakers = speakers.iter().copied();
            for &(pair, tag) in place {
                let first = speakers.next().ok_or(Error::Unsupported)?;
                let channels = if pair {
                    Channels::Pair(first, speakers.next().ok_or(Error::Unsupported)?)
                } else {
                    Channels::Single(first)
                };
                if matches!(channels, Channels::Pair(FrontCenter | BackCenter, _))
                    || matches!(channels, Channels::Pair(_, BackCenter))
                {
                    return Err(Error::Unsupported);
                }
                elements.push(Element {
                    tag: Some(tag),
                    channels,
                });
            }
            Ok(())
        };
        const FRONT: [Speaker; 5] = [
            FrontCenter,
            FrontLeftOfCenter,
            FrontRightOfCenter,
            FrontLeft,
            FrontRight,
        ];
        match channels(front) {
            3 => assign(front, &[FrontCenter, FrontLeft, FrontRight])?,
            2 => assign(front, &FRONT[3..])?,
            4 => assign(front, &FRONT[1..])?,
            _ => assign(front, &FRONT)?,
        }
        assign(side, &[SideLeft, SideRight])?;
        const BACK: [Speaker; 5] = [SideLeft, SideRight, BackLeft, BackRight, BackCenter];
        match (channels(back), side.is_empty()) {
            (1, _) => assign(back, &BACK[4..])?,
            (4 | 5, true) => assign(back, &BACK)?,
            _ => assign(back, &BACK[2..])?,
        }
        for &tag in &low_tags {
            elements.push(Element {
                tag: Some(tag),
                channels: Channels::Low,
            });
        }
        if elements.is_empty() {
            return Err(Error::Range);
        }
        if elements.len() > MAX_ELEMENTS || low > 1 {
            return Err(Error::Unsupported);
        }
        let mut list = [None; MAX_ELEMENTS];
        for (to, from) in list.iter_mut().zip(elements) {
            *to = Some(from);
        }
        Ok(Self::Program { elements: list })
    }

    /// Write a program config element.
    pub fn write(&self, w: &mut Writer, object: u32, rate: u32) {
        let elements = self.elements();
        let place = |e: &Element| match e.channels {
            Channels::Low => 3,
            Channels::Single(s) | Channels::Pair(s, _) => match s {
                BackLeft | BackRight | BackCenter => 2,
                SideLeft | SideRight => 1,
                _ => 0,
            },
        };
        let count = |n| elements.iter().filter(|e| place(e) == n).count() as u32;
        w.bits(0, 4);
        w.bits(object - 1, 2);
        w.bits(rate, 4);
        for n in 0..3 {
            w.bits(count(n), 4);
        }
        w.bits(count(3), 2);
        // No data, no coupling channels and no mixdown.
        w.bits(0, 3 + 4 + 3);
        for n in 0..4 {
            for e in elements.iter().filter(|e| place(e) == n) {
                if n < 3 {
                    w.bits(matches!(e.channels, Channels::Pair(..)).into(), 1);
                }
                w.bits(e.tag.unwrap_or(0).into(), 4);
            }
        }
        w.align();
        w.bits(0, 8);
    }
}
