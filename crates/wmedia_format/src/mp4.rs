//! Append-only ISO BMFF. Each sample has its own mdat. Only flat files
//! retain a sample table. Fragment offsets are relative to the current moof.
use crate::MuxError;
use wmedia_core::{Audio, Bytes, StreamDesc, Video};
use wmedia_h264::ColorTags;

const MOVIE_SCALE: u32 = 1_000_000;
const UNIT: [u32; 9] = [65536, 0, 0, 0, 65536, 0, 0, 0, 1 << 30];

pub(crate) struct Sample {
    pub audio: bool,
    pub time: u64,
    pub delay: u32,
    pub duration: u32,
    pub key: bool,
    pub bytes: Bytes,
}
struct Entry {
    offset: u64,
    size: u32,
    time: u64,
    delay: u32,
    duration: u32,
    key: bool,
}

struct Track {
    id: u32,
    scale: u32,
    size: (u16, u16),
    description: Vec<u8>,
    index: Vec<Entry>,
}

pub(crate) struct Movie {
    tracks: Vec<Track>,
    offset: u64,
    sequence: u32,
}

#[derive(Default)]
struct Boxes(Vec<u8>);
impl Boxes {
    fn bytes(&mut self, v: &[u8]) {
        self.0.extend_from_slice(v);
    }
    fn short(&mut self, n: u16) {
        self.bytes(&n.to_be_bytes());
    }
    fn word(&mut self, n: u32) {
        self.bytes(&n.to_be_bytes());
    }
    fn words(&mut self, values: &[u32]) {
        for &n in values {
            self.word(n)
        }
    }
    fn long(&mut self, n: u64) {
        self.bytes(&n.to_be_bytes());
    }
    fn atom(&mut self, name: &[u8; 4], fill: impl FnOnce(&mut Self)) {
        let start = self.0.len();
        self.word(0);
        self.bytes(name);
        fill(self);
        // Payloads are bounded at submission, including the flat index.
        let size = (self.0.len() - start) as u32;
        self.0[start..start + 4].copy_from_slice(&size.to_be_bytes());
    }
    fn full(&mut self, name: &[u8; 4], flags: u32, fill: impl FnOnce(&mut Self)) {
        self.atom(name, |b| {
            b.word(flags);
            fill(b);
        })
    }
}

pub(crate) fn avc_entry(
    size: Video,
    avcc: &[u8],
    color: Option<ColorTags>,
) -> Result<Bytes, MuxError> {
    let width = u16::try_from(size.width.get()).map_err(|_| MuxError::Limit)?;
    let height = u16::try_from(size.height.get()).map_err(|_| MuxError::Limit)?;
    let mut entry = Boxes::default();
    entry.atom(b"avc1", |b| {
        b.words(&[0, 1, 0, 0, 0, 0]);
        b.short(width);
        b.short(height);
        b.words(&[72 << 16, 72 << 16, 0]);
        b.short(1);
        b.bytes(&[0; 32]);
        b.short(24);
        b.short(0xffff);
        b.atom(b"avcC", |b| b.bytes(avcc));
        // Players that skip the SPS still find the colour description here.
        if let Some(c) = color {
            b.atom(b"colr", |b| {
                b.bytes(b"nclx");
                for code in [c.primaries, c.transfer, c.matrix] {
                    b.short(code.into());
                }
                b.bytes(&[u8::from(c.full_range) << 7]);
            });
        }
    });
    Ok(entry.0.into())
}

impl Movie {
    pub fn new(
        video: &StreamDesc<Video>,
        video_entry: &[u8],
        audio: Option<&StreamDesc<Audio>>,
    ) -> Result<Self, MuxError> {
        let width = u16::try_from(video.media.width.get()).map_err(|_| MuxError::Limit)?;
        let height = u16::try_from(video.media.height.get()).map_err(|_| MuxError::Limit)?;
        let mut tracks = vec![Track {
            id: 1,
            scale: video.time_base.ratio().1,
            size: (width, height),
            description: video_entry.to_vec(),
            index: vec![],
        }];
        if let Some(a) = audio {
            let rate = a.media.sample_rate.get();
            let mut entry = Boxes::default();
            entry.atom(b"mp4a", |b| {
                b.words(&[0, 1, 0, 0]);
                b.short(a.media.channels.get() as u16);
                b.short(16);
                b.words(&[0, rate << 16]);
                b.full(b"esds", 0, |b| {
                    // ES 2, MPEG-4 Audio decoder config, two-byte ASC, SL predefined 2.
                    b.bytes(&[3, 25, 0, 2, 0, 4, 17, 0x40, 0x15]);
                    b.bytes(&[0; 11]);
                    b.bytes(&[5, 2]);
                    b.bytes(&a.codec.init_data);
                    b.bytes(&[6, 1, 2]);
                });
            });
            tracks.push(Track {
                id: 2,
                scale: rate,
                size: (0, 0),
                description: entry.0,
                index: vec![],
            });
        }
        Ok(Self {
            tracks,
            offset: 0,
            sequence: 0,
        })
    }

    pub fn scale(&self, audio: bool) -> u32 {
        self.tracks[usize::from(audio)].scale
    }

    pub fn header(&self, fragmented: bool) -> Vec<u8> {
        let mut out = Boxes::default();
        out.atom(b"ftyp", |b| {
            b.bytes(b"iso6");
            b.word(1);
            b.bytes(b"iso6isommp41");
        });
        if fragmented {
            self.moov(&mut out, true);
        }
        out.0
    }

    pub fn push(
        &mut self,
        s: &Sample,
        fragmented: bool,
        out: &mut Vec<u8>,
    ) -> Result<(), MuxError> {
        let track = &mut self.tracks[usize::from(s.audio)];
        let len = u32::try_from(s.bytes.len()).map_err(|_| MuxError::Limit)?;
        let mdat = len.checked_add(8).ok_or(MuxError::Limit)?;
        let sequence = self.sequence.checked_add(1).ok_or(MuxError::Limit)?;
        if fragmented {
            let mut frag = Boxes::default();
            let mut patch = 0;
            frag.atom(b"moof", |b| {
                b.full(b"mfhd", 0, |b| b.word(sequence));
                b.atom(b"traf", |b| {
                    b.full(b"tfhd", 0x020000, |b| b.word(track.id));
                    b.full(b"tfdt", 1 << 24, |b| b.long(s.time));
                    b.full(b"trun", if s.delay == 0 { 0x701 } else { 0xf01 }, |b| {
                        b.word(1);
                        patch = b.0.len();
                        b.words(&[
                            0,
                            s.duration,
                            len,
                            if s.key { 0x02000000 } else { 0x01010000 },
                        ]);
                        if s.delay != 0 {
                            b.word(s.delay);
                        }
                    });
                });
            });
            let offset = frag.0.len() as u32 + 8;
            frag.0[patch..patch + 4].copy_from_slice(&offset.to_be_bytes());
            out.extend_from_slice(&frag.0);
        } else {
            // At most 32 bytes of table data per sample plus fixed headers.
            if sequence > 100_000_000 {
                return Err(MuxError::Limit);
            }
            let end = s.time + u64::from(s.duration) + u64::from(s.delay);
            if u128::from(end) * u128::from(MOVIE_SCALE)
                > u128::from(u64::MAX) * u128::from(track.scale)
            {
                return Err(MuxError::Timestamp);
            }
            let offset = self
                .offset
                .checked_add(out.len() as u64 + 8)
                .ok_or(MuxError::Limit)?;
            let next = offset.checked_add(u64::from(len)).ok_or(MuxError::Limit)?;
            if let Some(prev) = track.index.last_mut() {
                let delta = u32::try_from(s.time - prev.time).map_err(|_| MuxError::Timestamp)?;
                let prev_end = s
                    .time
                    .checked_add(u64::from(prev.delay))
                    .ok_or(MuxError::Timestamp)?;
                if u128::from(prev_end) * u128::from(MOVIE_SCALE)
                    > u128::from(u64::MAX) * u128::from(track.scale)
                {
                    return Err(MuxError::Timestamp);
                }
                prev.duration = delta;
            }
            track.index.push(Entry {
                offset,
                size: len,
                time: s.time,
                delay: s.delay,
                duration: s.duration,
                key: s.key,
            });
            self.offset = next;
        }
        out.extend_from_slice(&mdat.to_be_bytes());
        out.extend_from_slice(b"mdat");
        out.extend_from_slice(&s.bytes);
        self.sequence = sequence;
        Ok(())
    }

    pub fn finish(self) -> Vec<u8> {
        let mut out = Boxes::default();
        self.moov(&mut out, false);
        out.0
    }

    fn moov(&self, out: &mut Boxes, fragmented: bool) {
        let duration = self
            .tracks
            .iter()
            .map(|t| t.movie_time(t.end()))
            .max()
            .unwrap_or(0);
        out.atom(b"moov", |b| {
            b.full(b"mvhd", 1 << 24, |b| {
                b.words(&[0, 0, 0, 0, MOVIE_SCALE]);
                b.long(duration);
                b.words(&[65536, 0x01000000, 0, 0]);
                b.words(&UNIT);
                b.words(&[0; 6]);
                b.word(3);
            });
            for t in &self.tracks {
                t.write(b);
            }
            if fragmented {
                b.atom(b"mvex", |b| {
                    for t in &self.tracks {
                        b.full(b"trex", 0, |b| b.words(&[t.id, 1, 0, 0, 0]));
                    }
                });
            }
        });
    }
}

impl Track {
    fn end(&self) -> u64 {
        self.index
            .iter()
            .map(|e| e.time + u64::from(e.duration) + u64::from(e.delay))
            .max()
            .unwrap_or(0)
    }
    fn movie_time(&self, t: u64) -> u64 {
        ((u128::from(t) * u128::from(MOVIE_SCALE) + u128::from(self.scale) / 2)
            / u128::from(self.scale)) as u64
    }
    fn write(&self, b: &mut Boxes) {
        let audio = self.id == 2;
        let start = self.index.first().map_or(0, |e| e.time);
        let duration = self.movie_time(self.end());
        b.atom(b"trak", |b| {
            b.full(b"tkhd", 0x01000007, |b| {
                b.words(&[0, 0, 0, 0, self.id, 0]);
                b.long(duration);
                b.words(&[0, 0, 0, if audio { 0x01000000 } else { 0 }]);
                b.words(&UNIT);
                b.words(&[u32::from(self.size.0) << 16, u32::from(self.size.1) << 16]);
            });
            if start != 0 {
                b.atom(b"edts", |b| {
                    b.full(b"elst", 1 << 24, |b| {
                        let delay = self.movie_time(start);
                        b.word(2);
                        b.long(delay);
                        b.long(u64::MAX);
                        b.word(65536);
                        b.long(duration - delay);
                        b.long(0);
                        b.word(65536);
                    })
                });
            }
            b.atom(b"mdia", |b| {
                b.full(b"mdhd", 1 << 24, |b| {
                    b.words(&[0, 0, 0, 0, self.scale]);
                    b.long(self.end() - start);
                    b.word(0x55c40000);
                });
                b.full(b"hdlr", 0, |b| {
                    b.word(0);
                    b.bytes(if audio { b"soun" } else { b"vide" });
                    b.bytes(&[0; 13]);
                });
                b.atom(b"minf", |b| {
                    if audio {
                        b.full(b"smhd", 0, |b| b.word(0));
                    } else {
                        b.full(b"vmhd", 1, |b| b.long(0));
                    }
                    b.atom(b"dinf", |b| {
                        b.full(b"dref", 0, |b| {
                            b.word(1);
                            b.full(b"url ", 1, |_| {});
                        })
                    });
                    self.tables(b);
                });
            });
        });
    }

    fn tables(&self, b: &mut Boxes) {
        let n = self.index.len() as u32;
        b.atom(b"stbl", |b| {
            b.full(b"stsd", 0, |b| {
                b.word(1);
                b.bytes(&self.description);
            });
            b.full(b"stts", 0, |b| {
                b.word(n);
                for e in &self.index {
                    b.words(&[1, e.duration]);
                }
            });
            if self.index.iter().any(|e| e.delay != 0) {
                b.full(b"ctts", 0, |b| {
                    b.word(n);
                    for e in &self.index {
                        b.words(&[1, e.delay]);
                    }
                });
            }
            if self.id == 1 && n > 0 {
                b.full(b"stss", 0, |b| {
                    b.word(self.index.iter().filter(|e| e.key).count() as u32);
                    for (i, e) in self.index.iter().enumerate() {
                        if e.key {
                            b.word(i as u32 + 1);
                        }
                    }
                });
            }
            b.full(b"stsc", 0, |b| {
                if n > 0 {
                    b.words(&[1, 1, 1, 1]);
                } else {
                    b.word(0);
                }
            });
            b.full(b"stsz", 0, |b| {
                b.words(&[0, n]);
                for e in &self.index {
                    b.word(e.size);
                }
            });
            b.full(b"co64", 0, |b| {
                b.word(n);
                for e in &self.index {
                    b.long(e.offset);
                }
            });
        });
    }
}
