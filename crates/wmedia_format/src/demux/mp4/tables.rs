// Table layouts from mp4-rust 0.14.0, src/track.rs (sample_size,
// sample_offset, sample_time, sample_rendering_offset, is_sync_sample) and
// src/mp4box/{stsz,stco,co64,stsc,stts,ctts,stss}.rs (MIT).
// See LICENSE-mp4-rust. The tables stay as they are in the file. A cursor
// decodes one sample at a time, so an index of hours needs no second copy.
use super::{
    Error, Result, TIME,
    boxes::{Cursor, find, require},
    movie::SampleRef,
};
use wmedia_core::Bytes;

/// Fixed-size entries of a table.
#[derive(Clone)]
struct Rows<const N: usize>(Bytes);

impl<const N: usize> Rows<N> {
    fn len(&self) -> usize {
        self.0.len() / N
    }

    fn get(&self, i: usize) -> Option<[u8; N]> {
        self.0.as_chunks().0.get(i).copied()
    }

    /// Entry of two or more numbers.
    fn words<const W: usize>(&self, i: usize) -> Option<[u32; W]> {
        let row = self.get(i)?;
        let words = row.as_chunks::<4>().0;
        Some(std::array::from_fn(|w| u32::from_be_bytes(words[w])))
    }
}

#[derive(Clone)]
enum Sizes {
    Fixed(u32),
    /// Bits of each entry: 4, 8, 16 or 32.
    Packed(Bytes, u8),
}

impl Sizes {
    fn get(&self, i: usize) -> Option<u32> {
        let (data, bits) = match self {
            Self::Fixed(size) => return Some(*size),
            Self::Packed(data, bits) => (data, *bits),
        };
        if bits == 4 {
            let byte = *data.get(i / 2)?;
            return Some(u32::from(if i.is_multiple_of(2) {
                byte >> 4
            } else {
                byte & 15
            }));
        }
        let width = usize::from(bits / 8);
        let bytes = data.get(i * width..)?.get(..width)?;
        Some(bytes.iter().fold(0, |n, &b| n << 8 | u32::from(b)))
    }
}

/// The index of one track in a flat file.
#[derive(Clone)]
pub(super) struct Tables {
    pub count: usize,
    sizes: Sizes,
    narrow: Option<Rows<4>>,
    wide: Option<Rows<8>>,
    /// First chunk, samples in each and description. All start at one.
    chunks: Rows<12>,
    /// Samples and their duration.
    times: Rows<8>,
    /// Samples and their composition offset, with the version of the box.
    delays: Option<(u8, Rows<8>)>,
    /// Numbers of the sync samples from one. Without a table all are.
    sync: Option<Rows<4>>,
    /// Sum of all durations.
    pub length: i64,
}

/// Consecutive samples with the same description, duration and offset.
#[derive(Clone, Copy)]
pub(super) struct Segment {
    pub first: usize,
    pub len: usize,
    /// Relative to the first sample of the track.
    pub dts: i64,
    pub duration: u32,
    pub delay: i64,
    pub description: u8,
}

/// Remaining samples of the current entry in a table of runs.
#[derive(Clone, Copy, Default)]
struct Run {
    next: usize,
    left: usize,
    value: u32,
}

impl Run {
    fn fill(&mut self, table: &Rows<8>) {
        while self.left == 0
            && let Some([count, value]) = table.words(self.next)
        {
            self.next += 1;
            (self.left, self.value) = (count as usize, value);
        }
    }

    /// Leave out samples and return the sum of their values.
    fn skip(&mut self, table: &Rows<8>, mut samples: usize) -> i64 {
        let mut sum = 0i64;
        while samples > 0 {
            self.fill(table);
            let n = self.left.min(samples);
            if n == 0 {
                break;
            }
            // Tables::read has checked the sum of the durations. That of the
            // composition offsets is not used.
            sum = sum.wrapping_add((n as i64).wrapping_mul(self.value.into()));
            self.left -= n;
            samples -= n;
        }
        sum
    }
}

impl Tables {
    /// Check everything whose size does not depend on the number of samples
    /// and keep the tables. `movie` holds `table`. Samples are checked when
    /// their turn comes.
    pub fn read(movie: &Bytes, table: &[u8], descriptions: usize) -> Result<Option<Self>> {
        let rows = |r: &Cursor<'_>, len: usize| movie.slice_ref(&r.0[..len]);
        let (count, sizes) = sizes(movie, table)?;
        if count == 0 {
            return Ok(None);
        }
        let (mut narrow, mut wide) = (None, None);
        let places = if let Some(data) = find(table, b"co64")? {
            let mut r = Cursor(data);
            r.full(0)?;
            let n = r.count(8)?;
            wide = Some(Rows(rows(&r, n * 8)));
            n
        } else {
            let mut r = Cursor(require(table, b"stco")?);
            r.full(0)?;
            let n = r.count(4)?;
            narrow = Some(Rows(rows(&r, n * 4)));
            n
        };

        let mut r = Cursor(require(table, b"stsc")?);
        r.full(0)?;
        let runs = r.count(12)?;
        let chunks = Rows::<12>(rows(&r, runs * 12));
        if runs == 0 || runs > places || places > count {
            return Err(Error::Invalid("stsc first chunk"));
        }
        let mut samples = 0usize;
        for i in 0..runs {
            let [first, each, description] = chunks.words(i).unwrap_or_default();
            let next = match chunks.words::<3>(i + 1) {
                Some([next, ..]) => next as usize,
                None => places + 1,
            };
            let first = first as usize;
            if (i == 0 && first != 1) || each == 0 || next <= first || next > places + 1 {
                return Err(Error::Invalid("stsc chunk run"));
            }
            if description == 0 || description as usize > descriptions {
                return Err(Error::Invalid("MP4 description index"));
            }
            samples = (next - first)
                .checked_mul(each as usize)
                .and_then(|n| n.checked_add(samples))
                .filter(|&n| n <= count)
                .ok_or(Error::Invalid("stsc chunk run"))?;
        }
        if samples != count {
            return Err(Error::Invalid("stsc sample count"));
        }

        let (_, times) = timing(movie, require(table, b"stts")?, count, 0)?;
        let mut length = 0i64;
        for i in 0..times.len() {
            let [n, duration] = times.words(i).unwrap_or_default();
            length = i64::from(n)
                .checked_mul(duration.into())
                .and_then(|t| t.checked_add(length))
                .ok_or(TIME)?;
        }
        let delays = find(table, b"ctts")?
            .map(|data| timing(movie, data, count, 1))
            .transpose()?;
        let sync = match find(table, b"stss")? {
            Some(data) => {
                let mut r = Cursor(data);
                r.full(0)?;
                let n = r.count(4)?;
                let sync = Rows::<4>(rows(&r, n * 4));
                let mut last = 0;
                for i in 0..n {
                    let [number] = sync.words(i).unwrap_or_default();
                    if number <= last || number as usize > count {
                        return Err(Error::Invalid("stss sample number"));
                    }
                    last = number;
                }
                Some(sync)
            }
            None => None,
        };
        Ok(Some(Self {
            count,
            sizes,
            narrow,
            wide,
            chunks,
            times,
            delays,
            sync,
            length,
        }))
    }

    fn place(&self, chunk: usize) -> Option<u64> {
        match (&self.wide, &self.narrow) {
            (Some(t), _) => t.get(chunk).map(u64::from_be_bytes),
            (_, Some(t)) => t.get(chunk).map(|b| u32::from_be_bytes(b).into()),
            _ => None,
        }
    }

    /// First chunk from zero, chunks, samples in each and description.
    fn chunk_run(&self, i: usize) -> Option<(usize, usize, usize, u8)> {
        let [first, each, description] = self.chunks.words(i)?;
        let next = match self.chunks.words::<3>(i + 1) {
            Some([next, ..]) => next as usize,
            None => match (&self.wide, &self.narrow) {
                (Some(t), _) => t.len() + 1,
                (_, Some(t)) => t.len() + 1,
                _ => return None,
            },
        };
        let first = first as usize;
        Some((
            first - 1,
            next - first,
            each as usize,
            (description - 1) as u8,
        ))
    }

    /// Go through the times without looking at each sample.
    pub fn segments(&self) -> impl Iterator<Item = Segment> + '_ {
        let (mut time, mut delay) = (Run::default(), Run::default());
        let (mut run, mut left, mut description) = (0, 0, 0);
        let (mut first, mut dts) = (0, 0i64);
        std::iter::from_fn(move || {
            time.fill(&self.times);
            if let Some((_, delays)) = &self.delays {
                delay.fill(delays);
            } else {
                delay.left = usize::MAX;
            }
            if left == 0 {
                let (_, chunks, each, kind) = self.chunk_run(run)?;
                (left, description) = (chunks * each, kind);
                run += 1;
            }
            let len = left.min(time.left).min(delay.left);
            let segment = Segment {
                first,
                len,
                dts,
                duration: time.value,
                delay: self.delay(delay.value),
                description,
            };
            first += len;
            left -= len;
            time.left -= len;
            delay.left -= len;
            // The sum of all of them was checked.
            dts += len as i64 * i64::from(time.value);
            (len > 0).then_some(segment)
        })
    }

    fn delay(&self, value: u32) -> i64 {
        match self.delays {
            Some((version, _)) => composition(version, value),
            None => 0,
        }
    }

    /// Positions of the sync samples in a segment, in its order. With all of
    /// them sync samples `None`.
    pub fn sync_in(
        &self,
        segment: &Segment,
        next: &mut usize,
    ) -> Option<impl Iterator<Item = usize>> {
        let sync = self.sync.as_ref()?;
        let end = segment.first + segment.len;
        let number = |i| sync.words::<1>(i).map_or(usize::MAX, |[n]| n as usize - 1);
        let from = *next;
        while number(*next) < end {
            *next += 1;
        }
        Some((from..*next).map(number))
    }

    /// Continue at this sample, or at the end.
    pub fn at(&self, sample: usize) -> Result<Walk> {
        let mut walk = Walk {
            sample,
            ..Walk::default()
        };
        if sample >= self.count {
            return Ok(walk);
        }
        // Samples from the start of the current run of chunks.
        let mut ahead = sample;
        while let Some((first, chunks, each, description)) = self.chunk_run(walk.run) {
            walk.run += 1;
            if ahead >= chunks * each {
                ahead -= chunks * each;
                continue;
            }
            let (skipped, within) = (ahead / each, ahead % each);
            walk.chunk = first + skipped + 1;
            walk.chunks_left = chunks - skipped - 1;
            walk.each = each;
            walk.left = each - within;
            walk.description = description;
            let before = match self.sizes {
                Sizes::Fixed(size) => (within as u64).checked_mul(size.into()),
                _ => (sample - within..sample).try_fold(0u64, |sum, i| {
                    sum.checked_add(self.sizes.get(i).unwrap_or(0).into())
                }),
            };
            walk.offset = before
                .zip(self.place(walk.chunk - 1))
                .and_then(|(n, offset)| offset.checked_add(n))
                .ok_or(Error::Invalid("MP4 sample offset"))?;
            break;
        }
        walk.dts = walk.time.skip(&self.times, sample);
        if let Some((_, delays)) = &self.delays {
            walk.delay.skip(delays, sample);
        }
        if let Some(sync) = &self.sync {
            let number = |b: &[u8; 4]| u32::from_be_bytes(*b) as usize;
            walk.sync = sync
                .0
                .as_chunks()
                .0
                .partition_point(|b| number(b) <= sample);
        }
        Ok(walk)
    }
}

/// Position of the next sample in all tables.
#[derive(Clone, Default)]
pub(super) struct Walk {
    pub sample: usize,
    /// Next run of chunks, next chunk and how many more the run before has.
    run: usize,
    chunk: usize,
    chunks_left: usize,
    each: usize,
    /// Samples left in the current chunk.
    left: usize,
    offset: u64,
    description: u8,
    time: Run,
    dts: i64,
    delay: Run,
    sync: usize,
}

impl Walk {
    /// Decode the next sample. `shift` moves its times.
    pub fn next(&mut self, tables: &Tables, shift: i64) -> Result<Option<SampleRef>> {
        if self.sample >= tables.count {
            return Ok(None);
        }
        // Tables::read has checked that each table covers all samples.
        const SHORT: Error = Error::Invalid("MP4 sample table");
        if self.left == 0 {
            if self.chunks_left == 0 {
                let run = tables.chunk_run(self.run).ok_or(SHORT)?;
                (_, self.chunks_left, self.each, self.description) = run;
                self.run += 1;
            }
            self.offset = tables.place(self.chunk).ok_or(SHORT)?;
            self.chunk += 1;
            self.chunks_left -= 1;
            self.left = self.each;
        }
        self.time.fill(&tables.times);
        if let Some((_, delays)) = &tables.delays {
            self.delay.fill(delays);
            self.delay.left -= 1;
        }
        let number = self.sample as u64 + 1;
        let sync = match &tables.sync {
            Some(sync) => {
                let found = sync
                    .words::<1>(self.sync)
                    .is_some_and(|[n]| u64::from(n) == number);
                self.sync += usize::from(found);
                found
            }
            None => true,
        };
        let dts = self.dts.checked_add(shift).ok_or(TIME)?;
        let sample = SampleRef {
            offset: self.offset,
            dts,
            pts: dts
                .checked_add(tables.delay(self.delay.value))
                .ok_or(TIME)?,
            size: tables.sizes.get(self.sample).ok_or(SHORT)?,
            duration: self.time.value,
            description: self.description,
            sync,
        };
        self.offset = sample.end()?;
        self.dts += i64::from(self.time.value);
        self.time.left -= 1;
        self.left -= 1;
        self.sample += 1;
        Ok(Some(sample))
    }
}

pub(super) fn composition(version: u8, value: u32) -> i64 {
    if version == 1 {
        i64::from(value as i32)
    } else {
        i64::from(value)
    }
}

/// A table of runs that covers exactly all samples.
fn timing(movie: &Bytes, data: &[u8], count: usize, version: u8) -> Result<(u8, Rows<8>)> {
    let mut r = Cursor(data);
    let (version, _) = r.full(version)?;
    let runs = r.count(8)?;
    let table = Rows::<8>(movie.slice_ref(&r.0[..runs * 8]));
    let mut left = count;
    for i in 0..runs {
        let [n, _] = table.words(i).unwrap_or_default();
        left = left
            .checked_sub(n as usize)
            .ok_or(Error::Invalid("MP4 time run"))?;
    }
    if left != 0 {
        return Err(Error::Invalid("incomplete MP4 time table"));
    }
    Ok((version, table))
}

fn sizes(movie: &Bytes, table: &[u8]) -> Result<(usize, Sizes)> {
    if let Some(data) = find(table, b"stsz")? {
        let mut r = Cursor(data);
        r.full(0)?;
        let size = r.word()?;
        return if size == 0 {
            let n = r.count(4)?;
            Ok((n, Sizes::Packed(movie.slice_ref(&r.0[..n * 4]), 32)))
        } else {
            Ok((r.count(0)?, Sizes::Fixed(size)))
        };
    }
    let mut r = Cursor(require(table, b"stz2")?);
    r.full(0)?;
    let bits = r.word()? & 0xff;
    if !matches!(bits, 4 | 8 | 16) {
        return Err(Error::Invalid("stz2 field size"));
    }
    let count = r.word()? as usize;
    let len = (count as u64 * u64::from(bits)).div_ceil(8);
    if len > r.0.len() as u64 {
        return Err(Error::Truncated);
    }
    let data = movie.slice_ref(&r.0[..len as usize]);
    Ok((count, Sizes::Packed(data, bits as u8)))
}
