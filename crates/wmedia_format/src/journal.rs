//! What a flat MP4 needs besides its media to be finished after a crash.
//!
//! The file starts with a header: magic, version, session and a checksum of
//! these. One block for each checkpoint follows: sequence, length of the
//! media, checksum of the media since the block before, length of the events,
//! the events and a checksum. That covers the block and, through its start
//! value, the header, so blocks of another journal do not fit. All fixed
//! numbers are little-endian. Events use LEB128, signed ones in zigzag order.
use wmedia_core::Bytes;

const MAGIC: &[u8; 8] = b"wmjournl";
const VERSION: u32 = 1;
pub(crate) const HEADER: usize = 32;
/// Fields of a block before and after its events.
const BLOCK: usize = 24;
const CHECK: usize = 4;

/// How a recording keeps its journal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Journal {
    /// Random number of this recording. The media file and the journal both
    /// carry it, so files of different recordings are not mixed up.
    pub session: [u8; 16],
    /// Also keep the index in memory for [Recording::finish]. Otherwise
    /// memory does not grow with the recording, and it ends like a recovery:
    /// store a last checkpoint, drop the recording and use [Recovery].
    ///
    /// [Recording::finish]: crate::Recording::finish
    /// [Recovery]: crate::Recovery
    pub keep_index: bool,
}

/// What to store so that everything until now can be recovered.
#[derive(Clone, Debug, PartialEq, Eq)]
#[must_use]
pub struct Checkpoint {
    /// Bytes of the media file until now. First make them durable.
    pub media: u64,
    /// Then append this to the journal and make it durable too. Empty if
    /// nothing happened since the last checkpoint.
    pub journal: Bytes,
}

const TABLES: [[u32; 256]; 8] = {
    let mut t = [[0; 256]; 8];
    let mut i = 0;
    while i < 256 {
        let mut v = i as u32;
        let mut bit = 0;
        while bit < 8 {
            v = v >> 1 ^ (0xedb8_8320 * (v & 1));
            bit += 1;
        }
        t[0][i] = v;
        i += 1;
    }
    let mut i = 256;
    while i < 256 * 8 {
        let v = t[i / 256 - 1][i % 256];
        t[i / 256][i % 256] = v >> 8 ^ t[0][v as usize & 255];
        i += 1;
    }
    t
};

/// The CRC-32 of Ethernet and gzip. Pass the result to go on.
pub(crate) fn crc32(before: u32, data: &[u8]) -> u32 {
    let mut v = !before;
    let (words, rest) = data.as_chunks::<8>();
    for w in words {
        let x = u64::from_le_bytes(*w) ^ u64::from(v);
        v = 0;
        for (i, table) in TABLES.iter().rev().enumerate() {
            v ^= table[(x >> (8 * i)) as usize & 255];
        }
    }
    for &b in rest {
        v = v >> 8 ^ TABLES[0][(v as u8 ^ b) as usize];
    }
    !v
}

/// One step of a recording. Sizes suffice, because all media is appended in
/// this order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Event<'a> {
    Track {
        rate: u32,
        channels: u32,
        default: bool,
        first_valid: Option<i64>,
        name: &'a str,
    },
    /// The first picture follows.
    Start {
        time_base: (u32, u32),
        size: (u32, u32),
        origin: i64,
        shown: i64,
        entry: &'a [u8],
    },
    Picture {
        key: bool,
        size: u32,
        /// Decode time since the picture before.
        step: u64,
        delay: u32,
        duration: u32,
    },
    /// The first unit of a track follows.
    Sound {
        id: u32,
        anchor: i64,
        start: i64,
    },
    Unit {
        id: u32,
        size: u16,
    },
    /// The first time that a packet of this track was dropped.
    Trimmed {
        id: u32,
    },
    End {
        id: u32,
        end: Option<i64>,
    },
}

// The first number of an event. Higher ones are units of the track with this
// number, whose first is 2.
const OTHER: u64 = 0;
const PICTURE: u64 = 1;
// The number after OTHER.
const TRACK: u64 = 0;
const START: u64 = 1;
const SOUND: u64 = 2;
const TRIMMED: u64 = 3;
const END: u64 = 4;

fn number(out: &mut Vec<u8>, mut n: u64) {
    while n > 127 {
        out.push(n as u8 | 128);
        n >>= 7;
    }
    out.push(n as u8);
}

fn signed(out: &mut Vec<u8>, n: i64) {
    number(out, (n << 1 ^ n >> 63) as u64);
}

fn optional(out: &mut Vec<u8>, n: Option<i64>) {
    number(out, n.is_some().into());
    if let Some(n) = n {
        signed(out, n);
    }
}

fn text(out: &mut Vec<u8>, bytes: &[u8]) {
    number(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

impl Event<'_> {
    fn write(&self, out: &mut Vec<u8>) {
        let mut numbers = |all: &[u64]| all.iter().for_each(|&n| number(out, n));
        match *self {
            Self::Track {
                rate,
                channels,
                default,
                first_valid,
                name,
            } => {
                numbers(&[OTHER, TRACK, rate.into(), channels.into(), default.into()]);
                optional(out, first_valid);
                text(out, name.as_bytes());
            }
            Self::Start {
                time_base: (n, d),
                size: (width, height),
                origin,
                shown,
                entry,
            } => {
                numbers(&[OTHER, START]);
                numbers(&[n, d, width, height].map(u64::from));
                signed(out, origin);
                signed(out, shown);
                text(out, entry);
            }
            Self::Picture {
                key,
                size,
                step,
                delay,
                duration,
            } => {
                let size = u64::from(size) << 1 | u64::from(key);
                numbers(&[PICTURE, size, step, delay.into(), duration.into()]);
            }
            Self::Sound { id, anchor, start } => {
                numbers(&[OTHER, SOUND, id.into()]);
                signed(out, anchor);
                signed(out, start);
            }
            Self::Unit { id, size } => numbers(&[id.into(), size.into()]),
            Self::Trimmed { id } => numbers(&[OTHER, TRIMMED, id.into()]),
            Self::End { id, end } => {
                numbers(&[OTHER, END, id.into()]);
                optional(out, end);
            }
        }
    }
}

/// Events of a block. None as an item stands for one that makes no sense.
pub(crate) struct Events<'a>(pub &'a [u8]);

impl<'a> Events<'a> {
    fn number(&mut self) -> Option<u64> {
        let mut n = 0;
        for shift in (0..64).step_by(7) {
            let (&b, rest) = self.0.split_first()?;
            self.0 = rest;
            let part = u64::from(b & 127);
            if part << shift >> shift != part {
                return None;
            }
            n |= part << shift;
            if b < 128 {
                return Some(n);
            }
        }
        None
    }
    fn int<T: TryFrom<u64>>(&mut self) -> Option<T> {
        self.number()?.try_into().ok()
    }
    fn flag(&mut self) -> Option<bool> {
        Some(self.int::<u8>().filter(|&n| n < 2)? == 1)
    }
    fn signed(&mut self) -> Option<i64> {
        let n = self.number()?;
        Some((n >> 1) as i64 ^ -((n & 1) as i64))
    }
    fn optional(&mut self) -> Option<Option<i64>> {
        Some(if self.flag()? {
            Some(self.signed()?)
        } else {
            None
        })
    }
    fn text(&mut self) -> Option<&'a [u8]> {
        let len = self.int()?;
        let (text, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(text)
    }

    fn event(&mut self) -> Option<Event<'a>> {
        Some(match self.number()? {
            OTHER => match self.number()? {
                TRACK => Event::Track {
                    rate: self.int()?,
                    channels: self.int()?,
                    default: self.flag()?,
                    first_valid: self.optional()?,
                    name: str::from_utf8(self.text()?).ok()?,
                },
                START => Event::Start {
                    time_base: (self.int()?, self.int()?),
                    size: (self.int()?, self.int()?),
                    origin: self.signed()?,
                    shown: self.signed()?,
                    entry: self.text()?,
                },
                SOUND => Event::Sound {
                    id: self.int()?,
                    anchor: self.signed()?,
                    start: self.signed()?,
                },
                TRIMMED => Event::Trimmed { id: self.int()? },
                END => Event::End {
                    id: self.int()?,
                    end: self.optional()?,
                },
                _ => return None,
            },
            PICTURE => {
                let size = self.number()?;
                Event::Picture {
                    key: size & 1 == 1,
                    size: (size >> 1).try_into().ok()?,
                    step: self.number()?,
                    delay: self.int()?,
                    duration: self.int()?,
                }
            }
            id => Event::Unit {
                id: id.try_into().ok()?,
                size: self.int()?,
            },
        })
    }
}

impl<'a> Iterator for Events<'a> {
    type Item = Option<Event<'a>>;
    fn next(&mut self) -> Option<Self::Item> {
        (!self.0.is_empty()).then(|| self.event())
    }
}

/// The writing side.
pub(crate) struct Log {
    pub keep_index: bool,
    header: [u8; HEADER],
    events: Vec<u8>,
    /// Checksum of the media since the last checkpoint.
    media: u32,
    sequence: u64,
}

impl Log {
    pub fn new(journal: Journal) -> Self {
        let mut header = [0; HEADER];
        header[..8].copy_from_slice(MAGIC);
        header[8..12].copy_from_slice(&VERSION.to_le_bytes());
        header[12..28].copy_from_slice(&journal.session);
        let sum = crc32(0, &header[..28]);
        header[28..].copy_from_slice(&sum.to_le_bytes());
        Self {
            keep_index: journal.keep_index,
            header,
            events: Vec::new(),
            media: 0,
            sequence: 0,
        }
    }

    pub fn event(&mut self, event: Event) {
        event.write(&mut self.events);
    }

    /// These bytes go to the media file.
    pub fn media(&mut self, bytes: &[u8]) {
        self.media = crc32(self.media, bytes);
    }

    /// `media` is the length of the media file.
    pub fn checkpoint(&mut self, media: u64) -> Bytes {
        let mut out = Vec::new();
        if self.sequence == 0 {
            out.extend_from_slice(&self.header);
        } else if self.events.is_empty() {
            return Bytes::new();
        }
        self.sequence += 1;
        let start = out.len();
        out.reserve_exact(BLOCK + self.events.len() + CHECK);
        out.extend_from_slice(&self.sequence.to_le_bytes());
        out.extend_from_slice(&media.to_le_bytes());
        out.extend_from_slice(&self.media.to_le_bytes());
        // An event is shorter than its part of the MP4 index, which has a
        // 32-bit size.
        out.extend_from_slice(&(self.events.len() as u32).to_le_bytes());
        out.extend_from_slice(&self.events);
        let sum = crc32(seed(&self.header), &out[start..]);
        out.extend_from_slice(&sum.to_le_bytes());
        self.events.clear();
        self.media = 0;
        out.into()
    }
}

/// Start value for the checksums of blocks. A checksum over data and its own
/// checksum is the same for all data, so this leaves that out.
fn seed(header: &[u8]) -> u32 {
    crc32(0, &header[..28])
}

/// An intact block.
pub(crate) struct Block<'a> {
    /// Length of the media file.
    pub media: u64,
    /// Checksum of the media since the block before.
    pub sum: u32,
    pub events: &'a [u8],
}

pub(crate) enum HeaderError {
    Damaged,
    Version(u32),
}

/// The session of a journal and its intact blocks. The first one that is not
/// hides all others.
pub(crate) fn read(
    journal: &[u8],
) -> Result<([u8; 16], impl Iterator<Item = Block<'_>>), HeaderError> {
    let word = |b: &[u8], at: usize| Some(u32::from_le_bytes(*b.get(at..)?.first_chunk()?));
    let long = |b: &[u8], at: usize| Some(u64::from_le_bytes(*b.get(at..)?.first_chunk()?));
    if !journal.starts_with(MAGIC) {
        return Err(HeaderError::Damaged);
    }
    match word(journal, 8) {
        Some(VERSION) => {}
        Some(other) => return Err(HeaderError::Version(other)),
        None => return Err(HeaderError::Damaged),
    }
    let (header, mut rest) = (journal.split_at_checked(HEADER)).ok_or(HeaderError::Damaged)?;
    if word(header, 28) != Some(crc32(0, &header[..28])) {
        return Err(HeaderError::Damaged);
    }
    let seed = seed(header);
    let (mut sequence, mut before) = (0, 0);
    let blocks = std::iter::from_fn(move || {
        let events = word(rest, 20)? as usize;
        let (block, after) = rest.split_at_checked(events.checked_add(BLOCK)?)?;
        let media = long(block, 8)?;
        if word(after, 0)? != crc32(seed, block)
            || long(block, 0)? != sequence + 1
            || media < before
        {
            return None;
        }
        sequence += 1;
        before = media;
        rest = &after[CHECK..];
        Some(Block {
            media,
            sum: word(block, 16)?,
            events: &block[BLOCK..],
        })
    });
    let session = header[12..28].try_into().expect("16 bytes");
    Ok((session, blocks))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_is_the_common_one() {
        assert_eq!(crc32(0, b"123456789"), 0xcbf4_3926);
        let data: Vec<u8> = (0..100).map(|i| i ^ 0x5a).collect();
        for at in 0..100 {
            let parts = crc32(crc32(0, &data[..at]), &data[at..]);
            assert_eq!(parts, crc32(0, &data));
        }
    }

    #[test]
    fn events_come_back() {
        let extremes = [0, 1, -1, i64::MAX, i64::MIN];
        let mut events = vec![
            Event::Track {
                rate: 48_000,
                channels: 2,
                default: true,
                first_valid: None,
                name: "主播",
            },
            Event::Start {
                time_base: (1, u32::MAX),
                size: (1920, 1080),
                origin: -2,
                shown: 0,
                entry: &[0, 255, 128],
            },
            Event::Picture {
                key: true,
                size: u32::MAX,
                step: u64::MAX,
                delay: u32::MAX,
                duration: 1,
            },
            Event::Unit { id: 2, size: 300 },
            Event::Unit {
                id: u32::MAX,
                size: u16::MAX,
            },
            Event::Trimmed { id: 3 },
            Event::End { id: 3, end: None },
        ];
        for n in extremes {
            events.extend([
                Event::Sound {
                    id: 2,
                    anchor: n,
                    start: n,
                },
                Event::End {
                    id: 2,
                    end: Some(n),
                },
            ]);
        }
        let mut bytes = Vec::new();
        events.iter().for_each(|e| e.write(&mut bytes));
        let back: Option<Vec<_>> = Events(&bytes).collect();
        assert_eq!(back, Some(events));

        // Unknown, too large and cut.
        for bad in [
            &[0, 9][..],
            &[2, 128, 128, 4],
            &[1; 4],
            &[2],
            &[2, 255, 255, 255, 255, 255, 255, 255, 255, 255, 2],
        ] {
            assert_eq!(Events(bad).next(), Some(None), "{bad:?}");
        }
        // A packet of sound takes three bytes.
        let mut unit = Vec::new();
        Event::Unit { id: 34, size: 340 }.write(&mut unit);
        assert_eq!(unit.len(), 3);
    }
}
