//! Reads large and unusual sample tables of flat MP4 from a source that is
//! made up as it is read, so files of many gigabytes need no storage.
use std::ops::Range;
use wmedia_core::{AnyPacket, Bytes, TimeBase, Timestamp};
use wmedia_format::demux::{Error, Event, Mp4Demuxer, Step};

fn atom(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = (body.len() as u32 + 8).to_be_bytes().to_vec();
    out.extend_from_slice(name);
    out.extend_from_slice(body);
    out
}

fn full(name: &[u8; 4], version: u8, words: impl IntoIterator<Item = u32>) -> Vec<u8> {
    let mut body = vec![version, 0, 0, 0];
    for w in words {
        body.extend_from_slice(&w.to_be_bytes());
    }
    atom(name, &body)
}

fn table<const N: usize>(name: &[u8; 4], version: u8, rows: &[[u32; N]]) -> Vec<u8> {
    let rows = rows.iter().flatten().copied();
    full(
        name,
        version,
        [rows.clone().count() as u32 / N as u32]
            .into_iter()
            .chain(rows),
    )
}

#[derive(Clone)]
struct Track {
    video: bool,
    scale: u32,
    times: Vec<[u32; 2]>,
    delays: Option<(u8, Vec<[u32; 2]>)>,
    chunks: Vec<[u32; 3]>,
    places: Vec<u64>,
    wide: bool,
    /// One size for all with zero bits.
    sizes: (u8, Vec<u32>),
    count: u32,
    sync: Option<Vec<[u32; 1]>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Sample {
    offset: u64,
    size: u32,
    dts: i64,
    pts: i64,
    duration: u32,
    description: u32,
    key: bool,
}

impl Track {
    fn write(&self, id: u32) -> Vec<u8> {
        let entry = if self.video {
            let mut body = vec![0; 78];
            (body[7], body[25], body[27]) = (1, 64, 48);
            atom(b"vp09", &body)
        } else {
            let mut body = vec![0; 28];
            (body[7], body[17], body[19]) = (1, 2, 16);
            body[24..28].copy_from_slice(&(48_000u32 << 16).to_be_bytes());
            let head = [0, 2, 0, 0, 0, 0, 0xbb, 0x80, 0, 0, 0];
            body.extend(atom(b"dOps", &head));
            atom(b"Opus", &body)
        };
        let mut unknown = vec![0; 78];
        unknown[7] = 1;
        let mut stsd = vec![0, 0, 0, 0, 0, 0, 0, 2];
        stsd.extend(entry);
        stsd.extend(atom(b"what", &unknown));
        let (bits, sizes) = &self.sizes;
        let sizes = match bits {
            0 => full(b"stsz", 0, [sizes[0], self.count]),
            32 => full(
                b"stsz",
                0,
                [0, self.count].into_iter().chain(sizes.iter().copied()),
            ),
            _ => {
                let mut body = [0, u32::from(*bits), self.count]
                    .map(u32::to_be_bytes)
                    .concat();
                match bits {
                    4 => body.extend(
                        sizes
                            .chunks(2)
                            .map(|p| (p[0] << 4 | p.get(1).unwrap_or(&0)) as u8),
                    ),
                    8 => body.extend(sizes.iter().map(|&n| n as u8)),
                    _ => body.extend(sizes.iter().flat_map(|&n| (n as u16).to_be_bytes())),
                }
                atom(b"stz2", &body)
            }
        };
        let places = if self.wide {
            let words = self
                .places
                .iter()
                .flat_map(|&n| [(n >> 32) as u32, n as u32]);
            full(
                b"co64",
                0,
                [self.places.len() as u32].into_iter().chain(words),
            )
        } else {
            let rows: Vec<_> = self.places.iter().map(|&n| [n as u32]).collect();
            table(b"stco", 0, &rows)
        };
        let mut stbl = [
            atom(b"stsd", &stsd),
            table(b"stts", 0, &self.times),
            table(b"stsc", 0, &self.chunks),
            sizes,
            places,
        ]
        .concat();
        if let Some((version, rows)) = &self.delays {
            stbl.extend(table(b"ctts", *version, rows));
        }
        if let Some(sync) = &self.sync {
            stbl.extend(table(b"stss", 0, sync));
        }
        let kind = if self.video { *b"vide" } else { *b"soun" };
        let mdia = [
            full(b"mdhd", 0, [0, 0, self.scale, 0, 0]),
            full(b"hdlr", 0, [0, u32::from_be_bytes(kind), 0, 0, 0]),
            atom(b"minf", &atom(b"stbl", &stbl)),
        ];
        let tkhd = full(b"tkhd", 0, [0, 0, id]);
        atom(b"trak", &[tkhd, atom(b"mdia", &mdia.concat())].concat())
    }

    /// Go through the tables in the most simple way.
    fn expand(&self) -> Vec<Sample> {
        let runs = |rows: &[[u32; 2]]| -> Vec<u32> {
            let run = |&[n, v]: &[u32; 2]| std::iter::repeat_n(v, n as usize);
            rows.iter().flat_map(run).collect()
        };
        let times = runs(&self.times);
        let delays = self.delays.as_ref().map(|(version, rows)| {
            let signed = |v| {
                if *version == 1 {
                    i64::from(v as i32)
                } else {
                    i64::from(v)
                }
            };
            runs(rows).into_iter().map(signed).collect::<Vec<_>>()
        });
        let mut out = Vec::new();
        let mut dts = 0;
        for (chunk, &place) in self.places.iter().enumerate() {
            let number = chunk as u32 + 1;
            let &[_, each, description] = self.chunks.iter().rfind(|c| c[0] <= number).unwrap();
            let mut offset = place;
            for _ in 0..each {
                let i = out.len();
                let size = self.sizes.1[if self.sizes.0 == 0 { 0 } else { i }];
                let sync = self.sync.as_ref();
                out.push(Sample {
                    offset,
                    size,
                    dts,
                    pts: dts + delays.as_ref().map_or(0, |d| d[i]),
                    duration: times[i],
                    description,
                    key: sync.is_none_or(|s| s.contains(&[i as u32 + 1])),
                });
                dts += i64::from(times[i]);
                offset += u64::from(size);
            }
        }
        out
    }
}

/// One mdat of `media` bytes and then the index.
struct Source {
    media: u64,
    moov: Bytes,
    reads: Vec<Range<u64>>,
}

impl Source {
    fn new(media: u64, tracks: &[Track]) -> Self {
        let mut body = full(b"mvhd", 0, [0, 0, 1000, 0]);
        for (i, t) in tracks.iter().enumerate() {
            body.extend(t.write(i as u32 + 1));
        }
        Self {
            media: 16 + media,
            moov: atom(b"moov", &body).into(),
            reads: Vec::new(),
        }
    }

    fn size(&self) -> u64 {
        self.media + self.moov.len() as u64
    }

    fn read(&mut self, range: Range<u64>) -> Bytes {
        self.reads.push(range.clone());
        assert!(range.end <= self.size());
        if range.start >= self.media {
            let at = |n: u64| (n - self.media) as usize;
            return self.moov.slice(at(range.start)..at(range.end));
        }
        let mut header = b"\0\0\0\x01mdat".to_vec();
        header.extend_from_slice(&self.media.to_be_bytes());
        (range.start..range.end)
            .map(|at| header.get(at as usize).copied().unwrap_or(at as u8))
            .collect()
    }

    fn next(&mut self, reader: &mut Mp4Demuxer) -> Result<Option<Event>, Error> {
        let (mut offset, mut window) = (0, Bytes::new());
        loop {
            match reader.poll(offset, &window)? {
                Step::Read(range) => {
                    offset = range.start;
                    window = self.read(range);
                }
                Step::Event(event) => return Ok(Some(event)),
                Step::End => return Ok(None),
            }
        }
    }

    /// The next packet, and nothing at the end.
    fn packet(&mut self, reader: &mut Mp4Demuxer) -> Option<(u32, Sample)> {
        while let Some(event) = self.next(reader).unwrap() {
            if let Event::Packet(s) = event {
                let (timing, data, key) = match s.packet {
                    AnyPacket::Video(p) => (p.timing, p.data, p.flags.random_access),
                    AnyPacket::Audio(p) => (p.timing, p.data, p.flags.random_access),
                };
                let offset = self.reads.last().unwrap().start;
                assert_eq!(data.first().copied().unwrap_or(offset as u8), offset as u8);
                return Some((
                    s.track,
                    Sample {
                        offset,
                        size: data.len() as u32,
                        dts: timing.dts.unwrap(),
                        pts: timing.pts.unwrap(),
                        duration: timing.duration.unwrap() as u32,
                        description: 1,
                        key,
                    },
                ));
            }
        }
        None
    }
}

fn open(source: &Source) -> Mp4Demuxer {
    Mp4Demuxer::new(source.size())
}

struct Random(u64);
impl Random {
    fn below(&mut self, n: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % u64::from(n)) as u32
    }

    fn runs(&mut self, count: u32, value: u32) -> Vec<[u32; 2]> {
        let mut rows = Vec::new();
        let mut left = count;
        while left > 0 {
            // Empty runs are allowed.
            let n = self.below(6).min(left);
            rows.push([n, self.below(value)]);
            left -= n;
        }
        rows
    }
}

#[test]
fn all_layouts_of_the_tables_agree_with_a_simple_reader() {
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    for round in 0..400 {
        let r = &mut random;
        let (mut chunks, mut places, mut count) = (Vec::new(), 0, 0);
        for _ in 0..1 + r.below(5) {
            let (n, each) = (1 + r.below(4), 1 + r.below(5));
            let known = u32::from(r.below(5) == 0);
            chunks.push([places + 1, each, 1 + known]);
            places += n;
            count += n * each;
        }
        let bits = [0, 4, 8, 16, 32][r.below(5) as usize];
        let limit = if bits == 4 { 15 } else { 90 };
        let sizes = (0..count).map(|_| 1 + r.below(limit)).collect();
        let track = Track {
            video: r.below(3) > 0,
            scale: 1000,
            times: r.runs(count, 40),
            delays: (r.below(2) == 0).then(|| {
                let version = r.below(2) as u8;
                let mut rows = r.runs(count, 200);
                if version == 1 {
                    rows.iter_mut()
                        .for_each(|row| row[1] = row[1].wrapping_sub(100));
                }
                (version, rows)
            }),
            chunks,
            places: (0..places).map(|i| 16 + u64::from(i) * 1000).collect(),
            wide: r.below(2) == 0,
            sizes: (bits, sizes),
            count,
            sync: (r.below(2) == 0).then(|| {
                (1..=count)
                    .filter(|_| r.below(3) == 0)
                    .map(|n| [n])
                    .collect()
            }),
        };
        let all = track.expand();
        assert_eq!(all.len(), count as usize);
        let from = |first: usize| all[first..].iter().filter(|s| s.description == 1).copied();
        let mut source = Source::new(1_000_000, std::slice::from_ref(&track));
        let mut reader = open(&source);
        for want in from(0) {
            assert_eq!(source.packet(&mut reader), Some((1, want)), "round {round}");
        }
        assert_eq!(source.packet(&mut reader), None);

        for _ in 0..12 {
            let target = i64::from(r.below(1200)) - 200;
            let points = all
                .iter()
                .enumerate()
                .filter(|(_, s)| s.key && s.description == 1);
            let points: Vec<_> = points.map(|(i, s)| (s.pts, i)).collect();
            let best = points.iter().filter(|p| p.0 <= target).max();
            let mut start = best.or(points.iter().min()).map(|p| p.1);
            if !track.video {
                // Opus gets 200 ms before the target, and one for rounding.
                let first = all.iter().position(|s| s.pts > target - 201);
                start = Some(first.unwrap_or(all.len()));
            }
            let time = Timestamp {
                ticks: target,
                time_base: TimeBase::new(1, 1000).unwrap(),
            };
            let Some(first) = start else {
                assert!(matches!(reader.seek(time), Err(Error::Unsupported(_))));
                continue;
            };
            reader.seek(time).unwrap();
            for want in from(first) {
                assert_eq!(source.packet(&mut reader), Some((1, want)), "round {round}");
            }
            assert_eq!(source.packet(&mut reader), None);
        }
    }
}

const PICTURE: u32 = 200_000;
const UNIT: u32 = 340;

/// Two hours as our writer stores them: 60 pictures per second in the order
/// I P B B, and sound of 1024 samples per packet, each a chunk of its own.
fn recording(sounds: u32) -> (u64, Vec<Track>) {
    let (pictures, units) = (432_000u32, 337_500u32);
    let single = |n: u32, v: u32| vec![[1, v]; n as usize];
    let mut tracks = vec![Track {
        video: true,
        scale: 60,
        times: single(pictures, 1),
        delays: Some((
            0,
            (0..pictures)
                .map(|i| [1, [1, 3, 0, 0][i as usize % 4]])
                .collect(),
        )),
        chunks: vec![[1, 1, 1]],
        places: Vec::new(),
        wide: true,
        sizes: (32, vec![PICTURE; pictures as usize]),
        count: pictures,
        sync: Some((0..pictures).step_by(120).map(|i| [i + 1]).collect()),
    }];
    for _ in 0..sounds {
        tracks.push(Track {
            video: false,
            scale: 48_000,
            times: vec![[units, 1024]],
            delays: None,
            chunks: vec![[1, 1, 1]],
            places: Vec::new(),
            wide: true,
            sizes: (32, vec![UNIT; units as usize]),
            count: units,
            sync: None,
        });
    }
    // Interleaved by time. 32 pictures last as long as 25 units.
    let mut at = 16;
    let mut unit = 0;
    for i in 0..pictures {
        tracks[0].places.push(at);
        at += u64::from(PICTURE);
        while unit * 32 < (i + 1) * 25 && unit < units {
            for t in &mut tracks[1..] {
                t.places.push(at);
                at += u64::from(UNIT);
            }
            unit += 1;
        }
    }
    (at - 16, tracks)
}

fn seconds(ticks: i64) -> Timestamp {
    Timestamp {
        ticks,
        time_base: TimeBase::new(1, 1).unwrap(),
    }
}

#[test]
fn two_hours_with_33_sound_tracks_open_and_seek_without_reading_the_media() {
    let (media, tracks) = recording(33);
    assert!(media > 80 << 30);
    let first: Vec<_> = tracks.iter().map(|t| t.places[0]).collect();
    let last: Vec<_> = tracks.iter().map(|t| *t.places.last().unwrap()).collect();
    let mut source = Source::new(media, &tracks);
    drop(tracks);
    let index = source.moov.len() as u64;
    assert!(index > 128 << 20);

    let mut reader = open(&source);
    let mut announced = Vec::new();
    while announced.len() < 34 {
        let Some(Event::Track(t)) = source.next(&mut reader).unwrap() else {
            panic!("a track is missing")
        };
        announced.push(t.id);
    }
    assert!(announced.iter().copied().eq(1..=34));
    // Two box headers and the index.
    assert!(source.reads.len() <= 5, "{:?}", source.reads);
    let bytes: u64 = source.reads.iter().map(|r| r.end - r.start).sum();
    assert!(bytes < index + 64);

    let read = |source: &mut Source, reader: &mut Mp4Demuxer, first: &[u64]| {
        let mut seen = vec![None; 34];
        while seen.contains(&None) {
            let (track, sample) = source.packet(reader).unwrap();
            seen[track as usize - 1].get_or_insert(sample);
        }
        for (sample, &offset) in seen.iter().zip(first) {
            assert_eq!(sample.unwrap().offset, offset);
        }
        (seen[0].unwrap(), seen[33].unwrap())
    };
    let (picture, sound) = read(&mut source, &mut reader, &first);
    assert_eq!((picture.dts, picture.pts, picture.key), (0, 1, true));
    assert_eq!((sound.dts, sound.pts, sound.size), (0, 0, UNIT));

    // The middle, close to the end and back to the start.
    for second in [3601, 7199, 0, 7198, 0] {
        source.reads.clear();
        reader.seek(seconds(second)).unwrap();
        let (mut picture, mut sound) = (None, None);
        while picture.is_none() || sound.is_none() {
            match source.packet(&mut reader).unwrap() {
                (1, s) => _ = picture.get_or_insert(s),
                (34, s) => _ = sound.get_or_insert(s),
                _ => {}
            }
        }
        let (picture, sound): (Sample, Sample) = (picture.unwrap(), sound.unwrap());
        let key = (second * 60 - 1).max(0) / 120 * 120;
        assert_eq!(
            (picture.dts, picture.pts, picture.key),
            (key, key + 1, true)
        );
        let start = picture.pts * 800;
        // The first one less than 201 ms before the picture.
        let from = (start - 201 * 48).max(-1);
        assert!(sound.pts > from && sound.pts <= from + 1024, "{second}");
        // Nothing but the packets.
        assert!(
            source
                .reads
                .iter()
                .all(|r| r.end - r.start <= u64::from(PICTURE))
        );
        // Ten packets of each track that prepare Opus, and some headers.
        assert!(source.reads.len() < 400);
    }
    reader.seek(seconds(7199)).unwrap();
    let mut ends = vec![0; 34];
    while let Some((track, sample)) = source.packet(&mut reader) {
        ends[track as usize - 1] = sample.offset;
    }
    assert_eq!(ends, last);
}

#[test]
fn many_samples_and_a_large_index_are_separate_limits() {
    // Six million samples in 1000 chunks, with an index of a few kilobytes.
    let compact = Track {
        video: false,
        scale: 48_000,
        times: vec![[6_000_000, 1024]],
        delays: None,
        chunks: vec![[1, 6000, 1]],
        places: (0..1000).map(|i| 16 + (i << 23)).collect(),
        wide: true,
        sizes: (0, vec![7]),
        count: 6_000_000,
        sync: None,
    };
    let mut source = Source::new(1000 << 23, std::slice::from_ref(&compact));
    assert!(source.moov.len() < 10_000);
    let mut reader = open(&source);
    source.packet(&mut reader).unwrap();
    reader.seek(seconds(100_000)).unwrap();
    // The first packet that starts less than 201 ms before.
    let n = (100_000 * 48_000 - 201 * 48) / 1024 + 1;
    let (_, sample) = source.packet(&mut reader).unwrap();
    assert_eq!(sample.pts, n * 1024);
    let (chunk, within) = (n as u64 / 6000, n as u64 % 6000);
    assert_eq!(sample.offset, 16 + (chunk << 23) + within * 7);

    // Two million pictures with more than 64 MiB of tables.
    let count = 2_300_000u32;
    let large = Track {
        video: true,
        scale: 60,
        times: vec![[1, 1]; count as usize],
        delays: Some((0, vec![[1, 2]; count as usize])),
        chunks: vec![[1, 1, 1]],
        places: (0..u64::from(count)).map(|i| 16 + i * 5000).collect(),
        wide: true,
        sizes: (32, vec![5000; count as usize]),
        count,
        sync: Some((0..count).step_by(2).map(|i| [i + 1]).collect()),
    };
    let mut source = Source::new(u64::from(count) * 5000, &[large]);
    let index = source.moov.len() as u64;
    assert!(index > 64 << 20);
    let mut reader = open(&source);
    source.packet(&mut reader).unwrap();
    reader.seek(seconds(38_000)).unwrap();
    assert_eq!(source.packet(&mut reader).unwrap().1.pts, 38_000 * 60);

    // The application chooses the budget, and it is checked before reading.
    let mut reader = open(&source).with_index_limit(64 << 20);
    source.reads.clear();
    assert_eq!(
        source.next(&mut reader).unwrap_err(),
        Error::Limit("MP4 movie index")
    );
    assert!(source.reads.iter().all(|r| r.end - r.start <= 16));
}

#[test]
fn wrong_tables_give_an_error_of_their_kind() {
    let good = Track {
        video: true,
        scale: 60,
        times: vec![[4, 1]],
        delays: Some((0, vec![[4, 0]])),
        chunks: vec![[1, 2, 1]],
        places: vec![16, 1000],
        wide: true,
        sizes: (32, vec![10; 4]),
        count: 4,
        sync: Some(vec![[1], [3]]),
    };
    let run = |track: &Track, edit: &dyn Fn(&mut Vec<u8>)| {
        let mut source = Source::new(2000, std::slice::from_ref(track));
        let mut moov = source.moov.to_vec();
        edit(&mut moov);
        source.moov = moov.into();
        let mut reader = open(&source);
        loop {
            match source.next(&mut reader) {
                Ok(Some(_)) => {}
                Ok(None) => return None,
                Err(e) => return Some(e),
            }
        }
    };
    assert_eq!(run(&good, &|_| {}), None);
    let with = |edit: fn(&mut Track)| {
        let mut track = good.clone();
        edit(&mut track);
        run(&track, &|_| {})
    };
    type Edit = fn(&mut Track);
    let invalid: [Edit; 13] = [
        |t| t.times = vec![[5, 1]],
        |t| t.times = vec![[3, 1]],
        |t| t.times = vec![[u32::MAX, u32::MAX], [u32::MAX, 1]],
        |t| t.delays = Some((0, vec![[3, 0]])),
        |t| t.chunks = vec![[2, 2, 1]],
        |t| t.chunks = vec![[1, 0, 1]],
        |t| t.chunks = vec![[1, 3, 1]],
        |t| t.chunks = vec![[1, 2, 3]],
        |t| t.chunks = vec![[1, u32::MAX, 1], [2, u32::MAX, 1]],
        |t| t.sync = Some(vec![[3], [1]]),
        |t| t.sync = Some(vec![[5]]),
        |t| t.places = vec![16, 2010],
        |t| t.places = vec![16, u64::MAX - 3],
    ];
    for (i, edit) in invalid.into_iter().enumerate() {
        let error = with(edit);
        assert!(matches!(error, Some(Error::Invalid(_))), "{i} {error:?}");
    }
    assert!(matches!(
        with(|t| t.places[1] = 1 << 40),
        Some(Error::Truncated)
    ));
    assert!(matches!(
        with(|t| t.sizes.1[3] = u32::MAX),
        Some(Error::Limit(_))
    ));
    // Billions of samples in a few bytes open at once and end at the first
    // one that is not there.
    let huge = with(|t| {
        t.sizes = (0, vec![100]);
        t.count = u32::MAX;
        t.times = vec![[u32::MAX, 1]];
        t.delays = None;
        t.places = vec![16];
        t.chunks = vec![[1, u32::MAX, 1]];
    });
    assert!(matches!(huge, Some(Error::Invalid(_))), "{huge:?}");
    // Counts that the box does not hold.
    for name in [b"stsz", b"co64", b"stsc", b"stts", b"ctts", b"stss"] {
        let error = run(&good, &|moov| {
            let at = moov.windows(4).position(|w| w == name).unwrap();
            let at = at + if name == b"stsz" { 12 } else { 8 };
            moov[at..at + 4].fill(0xff);
        });
        assert_eq!(error, Some(Error::Truncated), "{name:?}");
    }
}
