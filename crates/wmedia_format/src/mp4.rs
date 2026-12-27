//! Append-only ISO BMFF. Each sample has its own mdat. Flat files retain a
//! sample table and fragmented ones an entry for about each second. Fragment
//! offsets are relative to the current moof.
use crate::{MuxError, Patch};
use wmedia_core::{Audio, Bytes, ColorTags, StreamDesc, Video};

pub(crate) const MOVIE_SCALE: u32 = 1_000_000;
const UNIT: [u32; 9] = [65536, 0, 0, 0, 65536, 0, 0, 0, 1 << 30];

/// Samples in one AAC-LC access unit.
pub(crate) const UNIT_SAMPLES: u32 = 1024;
/// Bytes in the final index for each picture at most: size, offset, keyframe
/// number and a run each for duration and composition delay.
pub(crate) const PICTURE_INDEX: u64 = 32;
/// The same for each unit of sound: size and offset.
pub(crate) const SOUND_INDEX: u64 = 12;
/// Bytes in the index of a fragmented file for each place to seek to.
const SEEK_ENTRY: u64 = 19;
/// Fixed boxes of a track, or of the movie, take less.
const HEADERS: u64 = 1024;
/// Type of the box with the session of a recording that has a journal.
const SESSION: [u8; 16] = [
    0x6b, 0x1f, 0x9e, 0x52, 0x0d, 0x3a, 0x4c, 0x87, 0x9b, 0x64, 0xe1, 0x35, 0x7a, 0xc8, 0x20, 0xdf,
];

pub(crate) struct Sample<'a> {
    pub time: u64,
    pub delay: u32,
    pub duration: u32,
    pub key: bool,
    pub bytes: &'a [u8],
}

/// Grows without moving what is there. A vector that doubles needs three
/// times the memory for a moment and copies hours of index at once.
struct Table<T>(Vec<Vec<T>>);

impl<T> Default for Table<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T> Table<T> {
    const PART: usize = 4096;

    fn push(&mut self, value: T) {
        match self.0.last_mut() {
            Some(part) if part.len() < Self::PART => part.push(value),
            _ => {
                let mut part = Vec::with_capacity(Self::PART);
                part.push(value);
                self.0.push(part);
            }
        }
    }

    fn iter(&self) -> impl Iterator<Item = &T> + Clone {
        self.0.iter().flatten()
    }

    fn last_mut(&mut self) -> Option<&mut T> {
        self.0.last_mut()?.last_mut()
    }

    fn len(&self) -> usize {
        self.0
            .last()
            .map_or(0, |last| (self.0.len() - 1) * Self::PART + last.len())
    }
}

pub(crate) struct Picture {
    pub offset: u64,
    pub size: u32,
    pub delay: u32,
    pub duration: u32,
    pub key: bool,
}

enum Samples {
    Video {
        table: Table<Picture>,
        /// Decode time and composition delay of the last picture.
        last: (u64, u32),
    },
    /// All units have the same duration. The upper 48 bits are the offset in
    /// the file and the lower 16 the size.
    Audio(Table<u64>),
}

pub(crate) struct Track {
    id: u32,
    scale: u32,
    size: (u16, u16),
    description: Vec<u8>,
    name: String,
    samples: Samples,
    seek: Seek,
}

/// What a fragmented file says about a track at its end.
#[derive(Default)]
struct Seek {
    /// Presentation time and place of the fragment.
    table: Table<(u64, u64)>,
    end: u64,
}

/// Where valid sound lies in a track of a flat file.
pub(crate) struct Edit {
    /// Start in the movie, in its clock.
    pub delay: u64,
    /// Samples in the first units that are only there for the decoder.
    pub skip: u64,
    /// Valid samples.
    pub length: u64,
}

/// One track of the index.
pub(crate) struct Entry<'a> {
    pub track: &'a mut Track,
    pub enabled: bool,
    /// Players choose one track of the same nonzero group.
    pub group: u16,
    pub edit: Option<Edit>,
}

/// Position in the output and what the fields of the file still allow. A
/// copy that is dropped undoes a rejected write.
#[derive(Clone, Copy)]
pub(crate) struct Writer {
    /// Bytes of the file so far.
    pub offset: u64,
    pub session: Option<[u8; 16]>,
    /// Place of the box that [Patch] replaces.
    pub reserved: u64,
    index: u64,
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

impl Writer {
    /// A file with a session says so in a box after its type.
    pub fn new(session: Option<[u8; 16]>) -> Self {
        Self {
            offset: 0,
            session,
            reserved: 0,
            index: HEADERS,
            sequence: 0,
        }
    }

    /// Set aside space in the final index, which has 32-bit box sizes.
    pub fn reserve(&mut self, bytes: u64) -> Option<()> {
        self.index = self.index.checked_add(bytes)?;
        (self.index <= u64::from(u32::MAX)).then_some(())
    }

    pub fn reserve_track(&mut self, track: &Track) -> Option<()> {
        self.reserve(HEADERS + track.description.len() as u64 + 2 * track.name.len() as u64)
    }

    pub fn header(&mut self, fragmented: Option<&mut [Entry]>) -> Vec<u8> {
        let mut out = Boxes::default();
        out.atom(b"ftyp", |b| {
            b.bytes(b"iso6");
            b.word(1);
            b.bytes(b"iso6isommp41");
        });
        if let Some(session) = self.session {
            out.atom(b"uuid", |b| {
                b.bytes(&SESSION);
                b.bytes(&session);
            });
        }
        if let Some(tracks) = fragmented {
            moov(&mut out, tracks, Some(&mut self.reserved));
        } else {
            self.reserved = out.0.len() as u64;
            out.atom(b"free", |b| b.long(0));
        }
        self.offset += out.0.len() as u64;
        out.0
    }

    /// The offset of a sample that comes next.
    pub fn place(&mut self, len: u32) -> Option<u64> {
        let offset = self.offset.checked_add(8)?;
        self.offset = self.offset.checked_add(len.checked_add(8)?.into())?;
        Some(offset)
    }

    /// Append a sample and return its offset in the file.
    pub fn sample(&mut self, bytes: &[u8], out: &mut Vec<u8>) -> Option<u64> {
        let len = u32::try_from(bytes.len()).ok()?;
        let offset = self.place(len)?;
        out.extend_from_slice(&(len + 8).to_be_bytes());
        out.extend_from_slice(b"mdat");
        out.extend_from_slice(bytes);
        Some(offset)
    }

    /// Changes the track only if it succeeds.
    pub fn fragment(&mut self, track: &mut Track, s: &Sample, out: &mut Vec<u8>) -> Option<()> {
        let start = self.offset;
        let len = u32::try_from(s.bytes.len()).ok()?;
        self.sequence = self.sequence.checked_add(1)?;
        let mut frag = Boxes::default();
        let mut patch = 0;
        frag.atom(b"moof", |b| {
            b.full(b"mfhd", 0, |b| b.word(self.sequence));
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
        self.offset = self.offset.checked_add(frag.0.len() as u64)?;
        self.sample(s.bytes, out)?;
        let time = s.time.saturating_add(s.delay.into());
        let seek = &mut track.seek;
        seek.end = seek.end.max(time.saturating_add(s.duration.into()));
        // Each unit of sound is a place to start. One for each second will do.
        let wanted = match (&track.samples, seek.table.last_mut()) {
            (Samples::Audio(_), Some((last, _))) => time - *last >= track.scale.into(),
            _ => s.key,
        };
        // After its limit the file goes on without further entries.
        let mut writer = *self;
        if wanted && writer.reserve(SEEK_ENTRY).is_some() {
            *self = writer;
            seek.table.push((time, start));
        }
        Some(())
    }

    /// The index of a fragmented file, and its duration.
    pub fn seek_index(self, tracks: &[&Track]) -> (Vec<u8>, Option<Patch>) {
        let mut out = Boxes::default();
        out.atom(b"mfra", |b| {
            for t in tracks.iter().filter(|t| t.seek.table.len() > 0) {
                b.full(b"tfra", 1 << 24, |b| {
                    b.words(&[t.id, 0, t.seek.table.len() as u32]);
                    for &(time, place) in t.seek.table.iter() {
                        b.long(time);
                        b.long(place);
                        // The only sample of the fragment.
                        b.bytes(&[1; 3]);
                    }
                });
            }
            // Its own size is 16 bytes.
            let size = b.0.len() as u32 + 16;
            b.full(b"mfro", 0, |b| b.word(size));
        });
        let end = |t: &&Track| movie_time(t.seek.end, t.scale);
        let duration: Option<Vec<u64>> = tracks.iter().map(end).collect();
        let patch = duration.and_then(|ends| ends.into_iter().max()).map(|end| {
            let mut data = Boxes::default();
            data.full(b"mehd", 1 << 24, |b| b.long(end));
            Patch {
                offset: self.reserved,
                data: data.0.into(),
            }
        });
        (out.0, patch)
    }

    /// One box around all samples of a flat file.
    pub fn patch(&self) -> Patch {
        let mut data = Boxes::default();
        data.word(1);
        data.bytes(b"mdat");
        data.long(self.offset - self.reserved);
        Patch {
            offset: self.reserved,
            data: data.0.into(),
        }
    }

    /// The final index. Frees the table of each track as soon as it is
    /// written, so both exist in full for one track only.
    ///
    /// Also returns the duration of the movie.
    pub fn finish(self, tracks: &mut [Entry]) -> (Vec<u8>, u64) {
        // Never moves, and untouched pages take no memory.
        let mut out = Boxes(Vec::with_capacity(self.index as usize));
        let duration = moov(&mut out, tracks, None);
        (out.0, duration)
    }
}

/// The index. For a fragmented file it has a place for the duration.
fn moov(out: &mut Boxes, tracks: &mut [Entry], fragmented: Option<&mut u64>) -> u64 {
    let duration = tracks.iter().map(Entry::end).max().unwrap_or(0);
    let next = tracks.iter().map(|t| t.track.id).max().unwrap_or(0) + 1;
    out.atom(b"moov", |b| {
        b.full(b"mvhd", 1 << 24, |b| {
            b.words(&[0, 0, 0, 0, MOVIE_SCALE]);
            b.long(duration);
            b.words(&[65536, 0x01000000, 0, 0]);
            b.words(&UNIT);
            b.words(&[0; 6]);
            b.word(next);
        });
        for t in &mut *tracks {
            t.write(b);
            if fragmented.is_none() {
                t.track.samples = Samples::Audio(Table::default());
            }
        }
        if let Some(reserved) = fragmented {
            b.atom(b"mvex", |b| {
                *reserved = b.0.len() as u64;
                b.atom(b"free", |b| b.bytes(&[0; 12]));
                for t in tracks {
                    b.full(b"trex", 0, |b| b.words(&[t.track.id, 1, 0, 0, 0]));
                }
            });
        }
    });
    duration
}

/// Pack the place of a sound unit, up to 256 TiB into the file.
pub(crate) fn unit(offset: u64, size: usize) -> Option<u64> {
    let size = u16::try_from(size).ok()?;
    (offset < 1 << 48).then_some(offset << 16 | u64::from(size))
}

/// Offset and size of a sound unit from [unit].
pub(crate) fn place_of(unit: u64) -> (u64, u32) {
    (unit >> 16, unit as u32 & 0xffff)
}

impl Track {
    pub fn video(id: u32, size: Video, scale: u32, entry: &[u8]) -> Result<Self, MuxError> {
        let width = u16::try_from(size.width.get()).map_err(|_| MuxError::Limit)?;
        let height = u16::try_from(size.height.get()).map_err(|_| MuxError::Limit)?;
        Ok(Self {
            id,
            scale,
            size: (width, height),
            description: entry.to_vec(),
            name: String::new(),
            samples: Samples::Video {
                table: Table::default(),
                last: (0, 0),
            },
            seek: Seek::default(),
        })
    }

    /// The stream must be AAC-LC that the recording has checked.
    pub fn audio(id: u32, a: &StreamDesc<Audio>, name: String) -> Self {
        let rate = a.media.sample_rate.get();
        let mut entry = Boxes::default();
        entry.atom(b"mp4a", |b| {
            b.words(&[0, 1, 0, 0]);
            b.short(a.media.channels.get() as u16);
            b.short(16);
            b.words(&[0, rate << 16]);
            b.full(b"esds", 0, |b| {
                // ES, MPEG-4 Audio decoder config, two-byte ASC, SL predefined 2.
                b.bytes(&[3, 25]);
                b.short(id as u16);
                b.bytes(&[0, 4, 17, 0x40, 0x15]);
                b.bytes(&[0; 11]);
                b.bytes(&[5, 2]);
                b.bytes(&a.codec.init_data);
                b.bytes(&[6, 1, 2]);
            });
        });
        Self {
            id,
            scale: rate,
            size: (0, 0),
            description: entry.0,
            name,
            samples: Samples::Audio(Table::default()),
            seek: Seek::default(),
        }
    }

    pub fn scale(&self) -> u32 {
        self.scale
    }

    pub fn description(&self) -> &[u8] {
        &self.description
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Index a picture. It decides the duration of the one before. Without
    /// `keep` this only checks its times. Nothing changes on failure.
    pub fn push_picture(&mut self, time: u64, p: Picture, keep: bool) -> Result<(), MuxError> {
        let Samples::Video { table, last } = &mut self.samples else {
            unreachable!("a sound track has no pictures")
        };
        let gap = u32::try_from(time - last.0).map_err(|_| MuxError::Timestamp)?;
        // The latest end that this picture gives itself and the one before.
        let after = (u64::from(p.duration) + u64::from(p.delay)).max(last.1.into());
        (time.checked_add(after))
            .and_then(|end| movie_time(end, self.scale))
            .ok_or(MuxError::Timestamp)?;
        *last = (time, p.delay);
        if keep {
            if let Some(before) = table.last_mut() {
                before.duration = gap;
            }
            table.push(p);
        }
        Ok(())
    }

    /// Index a unit from [unit].
    pub fn push_unit(&mut self, unit: u64) {
        let Samples::Audio(table) = &mut self.samples else {
            unreachable!("a video track has no sound")
        };
        table.push(unit);
    }
}

fn movie_time(t: u64, scale: u32) -> Option<u64> {
    let scale = u128::from(scale);
    u64::try_from((u128::from(t) * u128::from(MOVIE_SCALE) + scale / 2) / scale).ok()
}

impl Entry<'_> {
    /// Duration of the samples in the clock of the track.
    fn media(&self) -> u64 {
        match (&self.edit, &self.track.samples) {
            (Some(e), _) => e.skip + e.length,
            (None, Samples::Audio(table)) => table.len() as u64 * u64::from(UNIT_SAMPLES),
            (None, Samples::Video { table, .. }) => {
                let (mut time, mut end) = (0, 0);
                for p in table.iter() {
                    time += u64::from(p.duration);
                    end = end.max(time + u64::from(p.delay));
                }
                end
            }
        }
    }

    fn movie(&self, t: u64) -> u64 {
        // Checked for each sample when it came.
        movie_time(t, self.track.scale).unwrap_or(u64::MAX)
    }

    /// End in the movie.
    fn end(&self) -> u64 {
        match &self.edit {
            Some(e) => e.delay.saturating_add(self.movie(e.length)),
            None => self.movie(self.media()),
        }
    }

    fn write(&self, b: &mut Boxes) {
        let track = &*self.track;
        let audio = matches!(track.samples, Samples::Audio(_));
        let media = self.media();
        let end = self.end();
        b.atom(b"trak", |b| {
            // In the movie and its preview. Players start with the enabled ones.
            let flags = if self.enabled { 7 } else { 6 };
            b.full(b"tkhd", 1 << 24 | flags, |b| {
                b.words(&[0, 0, 0, 0, track.id, 0]);
                b.long(end);
                b.words(&[0, 0]);
                b.short(0);
                b.short(self.group);
                b.word(if audio { 0x01000000 } else { 0 });
                b.words(&UNIT);
                b.words(&[u32::from(track.size.0) << 16, u32::from(track.size.1) << 16]);
            });
            if let Some(e) = &self.edit
                && (e.delay != 0 || e.skip != 0 || !media.is_multiple_of(UNIT_SAMPLES.into()))
            {
                b.atom(b"edts", |b| {
                    b.full(b"elst", 1 << 24, |b| {
                        b.word(1 + u32::from(e.delay != 0));
                        if e.delay != 0 {
                            b.long(e.delay);
                            b.long(u64::MAX);
                            b.word(65536);
                        }
                        b.long(end - e.delay);
                        b.long(e.skip);
                        b.word(65536);
                    })
                });
            }
            b.atom(b"mdia", |b| {
                b.full(b"mdhd", 1 << 24, |b| {
                    b.words(&[0, 0, 0, 0, track.scale]);
                    b.long(media);
                    b.word(0x55c40000);
                });
                b.full(b"hdlr", 0, |b| {
                    b.word(0);
                    b.bytes(if audio { b"soun" } else { b"vide" });
                    b.words(&[0; 3]);
                    b.bytes(track.name.as_bytes());
                    b.bytes(&[0]);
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
                    b.atom(b"stbl", |b| {
                        b.full(b"stsd", 0, |b| {
                            b.word(1);
                            b.bytes(&track.description);
                        });
                        match &track.samples {
                            Samples::Video { table, .. } => pictures(b, table),
                            Samples::Audio(table) => units(b, table, media),
                        }
                    });
                });
            });
            // The handler name is for FFmpeg and most editors, this one for
            // QuickTime.
            if !track.name.is_empty() {
                b.atom(b"udta", |b| {
                    b.atom(b"name", |b| b.bytes(track.name.as_bytes()));
                });
            }
        });
    }
}

fn pictures(b: &mut Boxes, table: &Table<Picture>) {
    let n = table.len() as u32;
    b.full(b"stts", 0, |b| {
        b.word(n);
        for p in table.iter() {
            b.words(&[1, p.duration]);
        }
    });
    if table.iter().any(|p| p.delay != 0) {
        b.full(b"ctts", 0, |b| {
            b.word(n);
            for p in table.iter() {
                b.words(&[1, p.delay]);
            }
        });
    }
    if n > 0 {
        b.full(b"stss", 0, |b| {
            b.word(table.iter().filter(|p| p.key).count() as u32);
            for (i, p) in table.iter().enumerate() {
                if p.key {
                    b.word(i as u32 + 1);
                }
            }
        });
    }
    places(b, n, table.iter().map(|p| (p.offset, p.size)));
}

/// `media` ends the last unit. Units after it stay in the file unused.
fn units(b: &mut Boxes, table: &Table<u64>, media: u64) {
    let n = media.div_ceil(UNIT_SAMPLES.into()) as u32;
    let tail = (media % u64::from(UNIT_SAMPLES)) as u32;
    b.full(b"stts", 0, |b| {
        let full = n - u32::from(tail != 0);
        b.word(u32::from(full != 0) + u32::from(tail != 0));
        for run in [[full, UNIT_SAMPLES], [1, tail]] {
            if run[0] != 0 && run[1] != 0 {
                b.words(&run);
            }
        }
    });
    let units = table.iter().take(n as usize);
    places(b, n, units.map(|&u| place_of(u)));
}

/// Every sample is a chunk of its own.
fn places(b: &mut Boxes, n: u32, samples: impl Iterator<Item = (u64, u32)> + Clone) {
    b.full(b"stsc", 0, |b| {
        if n > 0 {
            b.words(&[1, 1, 1, 1]);
        } else {
            b.word(0);
        }
    });
    b.full(b"stsz", 0, |b| {
        b.words(&[0, n]);
        for (_, size) in samples.clone() {
            b.word(size);
        }
    });
    b.full(b"co64", 0, |b| {
        b.word(n);
        for (offset, _) in samples {
            b.long(offset);
        }
    });
}
