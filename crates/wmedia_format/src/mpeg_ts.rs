//! Write MPEG-TS for live transport (ITU-T H.222.0).
use crate::MuxError;
use std::sync::Arc;
use wmedia_aac::{Aac, AudioSpecificConfig};
use wmedia_core::{
    Audio, Bytes, Codec, Packet, PacketTiming, Rounding, StreamDesc, TimeBase, Video,
};
use wmedia_h264::{ANNEX_B, H264, nal};

const PACKET: usize = 188;
const PAYLOAD: usize = PACKET - 4;
const PAT: u16 = 0;
const PMT: u16 = 0x1000;
const VIDEO: u16 = 0x100;
const AUDIO: u16 = 0x101;
/// Ticks per second of all times in the stream. They wrap at 33 bits.
const CLOCK: i64 = 90_000;
const WRAP: i64 = 1 << 33;
/// How far the program clock is behind the decode times. A track may come
/// this much later than the other one before a receiver misses it.
const LEAD: i64 = CLOCK * 400 / 1000;
/// The standard wants a program clock every 100 ms, and the next AAC unit can
/// come 23 ms later.
const CLOCK_EVERY: i64 = CLOCK * 70 / 1000;
/// How long a receiver that joins without a keyframe waits for the tables.
const TABLES_EVERY: i64 = CLOCK / 2;
/// Access unit delimiter for pictures with any type of slice.
const DELIMITER: [u8; 6] = [0, 0, 0, 1, 9, 0xf0];

/// Writes one program with at most one H.264 and one AAC-LC track for live
/// transport such as SRT. For a file, append everything it returns.
///
/// Each call returns whole packets of 188 bytes and holds nothing back, so
/// there is no end to write. A rejected call changes nothing.
///
/// Times are only converted to the clock of the format and never moved.
/// Tracks and muxers whose packets share a clock can be compared in the
/// output. A receiver sees them modulo 2^33 / 90000 seconds, about 26.5 hours.
///
/// After a lost connection, continue with a new muxer and a keyframe.
#[derive(Debug)]
pub struct MpegTsMuxer {
    video: Option<Picture>,
    audio: Option<Sound>,
    program: Program,
}

#[derive(Debug)]
struct Picture {
    stream: Arc<StreamDesc<Video>>,
    /// Decode time of the last picture. None before the first keyframe.
    last: Option<i64>,
}

#[derive(Debug)]
struct Sound {
    stream: Arc<StreamDesc<Audio>>,
    /// ADTS header for a frame without data.
    header: [u8; ADTS],
    last: Option<i64>,
}

const ADTS: usize = 7;

impl MpegTsMuxer {
    /// Announce the tracks. An encoder describes its stream before the first
    /// packet. At least one is required, and none can be added later.
    pub fn new(
        video: Option<&Arc<StreamDesc<Video>>>,
        audio: Option<&Arc<StreamDesc<Audio>>>,
    ) -> Result<Self, MuxError> {
        if video.is_none() && audio.is_none() {
            return Err(MuxError::Unsupported);
        }
        if let Some(stream) = video {
            check_video(stream)?;
        }
        let audio = audio.map(|stream| {
            Ok(Sound {
                stream: stream.clone(),
                header: adts(stream)?,
                last: None,
            })
        });
        Ok(Self {
            program: Program::new(video.is_some(), audio.is_some()),
            video: video.map(|stream| Picture {
                stream: stream.clone(),
                last: None,
            }),
            audio: audio.transpose()?,
        })
    }

    /// Write an access unit in Annex B. Returns nothing before the first
    /// random access picture. Such a picture gets the parameter sets of its
    /// stream unless it contains some, and can begin a new configuration, for
    /// example with another size. Decode times must increase.
    pub fn video(&mut self, packet: &Packet<Video>) -> Result<Bytes, MuxError> {
        let track = self.video.as_mut().ok_or(MuxError::Container)?;
        let key = packet.flags.random_access;
        let changed = !Arc::ptr_eq(&track.stream, &packet.stream) && track.stream != packet.stream;
        if changed {
            if !key {
                return Err(MuxError::ConfigurationChanged);
            }
            check_video(&packet.stream)?;
        }
        if track.last.is_none() && !key {
            return Ok(Bytes::new());
        }
        let (pts, dts) = times(packet.timing, packet.stream.time_base, track.last)?;
        let head = Head::read(&packet.data)?;
        let sets: &[u8] = if key && !head.sets {
            &packet.stream.codec.init_data
        } else {
            &[]
        };
        let (delimiter, rest) = packet.data.split_at(head.delimiter);
        let delimiter = if delimiter.is_empty() {
            &DELIMITER[..]
        } else {
            delimiter
        };
        let unit = pes(0xe0, pts, dts, &[delimiter, sets, rest])?;
        if changed {
            track.stream = packet.stream.clone();
        }
        track.last = Some(dts);
        Ok(self.program.unit(VIDEO, &unit, dts, key))
    }

    /// Write a raw AAC access unit. It does not wait for a picture. Times
    /// must increase, and gaps are allowed. For another configuration start a
    /// new muxer.
    pub fn audio(&mut self, packet: &Packet<Audio>) -> Result<Bytes, MuxError> {
        let track = self.audio.as_mut().ok_or(MuxError::Container)?;
        if !Arc::ptr_eq(&track.stream, &packet.stream) && track.stream != packet.stream {
            return Err(MuxError::ConfigurationChanged);
        }
        if packet.data.is_empty() {
            return Err(MuxError::Unsupported);
        }
        let (pts, dts) = times(packet.timing, packet.stream.time_base, track.last)?;
        if pts != dts {
            return Err(MuxError::Timestamp);
        }
        let size = packet.data.len() + ADTS;
        if size >= 1 << 13 {
            return Err(MuxError::Limit);
        }
        let mut header = track.header;
        header[3] |= (size >> 11) as u8;
        header[4] = (size >> 3) as u8;
        header[5] |= (size << 5) as u8;
        let unit = pes(0xc0, pts, dts, &[&header, &packet.data])?;
        track.last = Some(dts);
        // Every unit is an entry point, but only without pictures it matters.
        Ok(self.program.unit(AUDIO, &unit, dts, self.video.is_none()))
    }
}

fn check_video(stream: &StreamDesc<Video>) -> Result<(), MuxError> {
    let codec = &stream.codec;
    if codec.codec != H264::ID || codec.framing != ANNEX_B {
        return Err(MuxError::Unsupported);
    }
    let sets = nal::split_annex_b(&codec.init_data).map_err(|_| MuxError::Unsupported)?;
    let has = |kind| sets.iter().any(|unit| unit[0] & 31 == kind);
    let slice = sets.iter().any(|unit| (1..=5).contains(&(unit[0] & 31)));
    if !has(7) || !has(8) || slice {
        return Err(MuxError::Unsupported);
    }
    Ok(())
}

/// The header of all frames of this stream. ADTS describes no more than AAC-LC
/// in one of the standard layouts and sample rates.
fn adts(stream: &StreamDesc<Audio>) -> Result<[u8; ADTS], MuxError> {
    let codec = &stream.codec;
    let config = AudioSpecificConfig::read(&codec.init_data).map_err(|_| MuxError::Unsupported)?;
    let (media, framing, _) = Aac::describe(&config);
    if codec.codec != Aac::ID
        || codec.framing != framing
        || media != stream.media
        || AudioSpecificConfig::lc(media) != Ok(config)
    {
        return Err(MuxError::Unsupported);
    }
    let [a, b, ..] = config.write()[..] else {
        return Err(MuxError::Unsupported);
    };
    let (rate, channels) = ((a & 7) << 1 | b >> 7, b >> 3 & 15);
    if rate == 15 {
        return Err(MuxError::Unsupported);
    }
    // MPEG-4 without a checksum. The buffer fullness is unknown.
    Ok([
        0xff,
        0xf1,
        1 << 6 | rate << 2 | channels >> 2,
        channels << 6,
        0,
        0x1f,
        0xfc,
    ])
}

/// PTS and DTS in ticks of the format.
fn times(timing: PacketTiming, base: TimeBase, last: Option<i64>) -> Result<(i64, i64), MuxError> {
    let clock = TimeBase::new(1, CLOCK as u32).ok_or(MuxError::Timestamp)?;
    let ticks = |t| base.rescale(t, clock, Rounding::Nearest);
    let pts = timing.pts.ok_or(MuxError::Timestamp)?;
    let dts = timing.dts.unwrap_or(pts);
    if dts < 0 || pts < dts {
        return Err(MuxError::Timestamp);
    }
    let (Some(pts), Some(dts)) = (ticks(pts), ticks(dts)) else {
        return Err(MuxError::Timestamp);
    };
    // Half of the range is what a receiver can tell from a step back.
    if last.is_some_and(|last| dts <= last) || pts - dts >= WRAP / 2 {
        return Err(MuxError::Timestamp);
    }
    Ok((pts, dts))
}

/// What comes before the first slice.
struct Head {
    /// Length of the access unit delimiter at the start, if there is one.
    delimiter: usize,
    /// Has its own SPS and PPS.
    sets: bool,
}

impl Head {
    fn read(data: &[u8]) -> Result<Self, MuxError> {
        let mut head = Self {
            delimiter: 0,
            sets: false,
        };
        let (mut sps, mut pps) = (false, false);
        let mut at = 0;
        let mut first = true;
        while let Some(found) = nal::start_code(&data[at..]) {
            let start = at + found;
            if first && data[..start].iter().any(|&b| b != 0) {
                break;
            }
            if !first && head.delimiter == usize::MAX {
                // A fourth byte of the start code belongs to the next unit.
                head.delimiter = start - usize::from(data[start - 1] == 0);
            }
            at = start + 3;
            let Some(&header) = data.get(at) else { break };
            match header & 0x9f {
                1 | 5 if at + 1 < data.len() => {
                    head.sets = sps && pps;
                    return Ok(head);
                }
                7 => sps = true,
                8 => pps = true,
                9 if first => head.delimiter = usize::MAX,
                6 | 10..=31 => (),
                _ => break,
            }
            first = false;
        }
        Err(MuxError::Unsupported)
    }
}

/// A PES packet with the parts as its payload.
fn pes(id: u8, pts: i64, dts: i64, parts: &[&[u8]]) -> Result<Vec<u8>, MuxError> {
    let both = pts != dts;
    let times = if both { 10 } else { 5 };
    let size = 3 + usize::from(times) + parts.iter().map(|p| p.len()).sum::<usize>();
    // Zero means that the packet lasts until the next one, which only video
    // may use. With a length the receiver knows the end earlier.
    let length = u16::try_from(size).unwrap_or(0);
    let mut out = Vec::with_capacity(6 + size);
    out.extend([0, 0, 1, id]);
    out.extend(length.to_be_bytes());
    out.extend([0x80, if both { 0xc0 } else { 0x80 }, times]);
    out.extend(stamp(if both { 3 } else { 2 }, pts));
    if both {
        out.extend(stamp(1, dts));
    }
    for part in parts {
        out.extend_from_slice(part);
    }
    Ok(out)
}

fn stamp(prefix: u8, ticks: i64) -> [u8; 5] {
    let t = ticks % WRAP;
    [
        prefix << 4 | (t >> 29) as u8 & 14 | 1,
        (t >> 22) as u8,
        (t >> 14) as u8 | 1,
        (t >> 7) as u8,
        (t << 1) as u8 | 1,
    ]
}

/// The transport layer below the tracks.
#[derive(Debug)]
struct Program {
    tables: [Vec<u8>; 2],
    /// The track that carries the program clock.
    clock: u16,
    /// Next continuity counters.
    counters: [u8; 4],
    /// When the tables were written.
    announced: Option<i64>,
    /// Last program clock. It never goes back.
    told: Option<i64>,
}

impl Program {
    fn new(video: bool, audio: bool) -> Self {
        let clock = if video { VIDEO } else { AUDIO };
        let pid = |pid: u16| [0xe0 | (pid >> 8) as u8, pid as u8];
        let mut pat = vec![0, 1];
        pat.extend(pid(PMT));
        let mut pmt = pid(clock).to_vec();
        pmt.extend([0xf0, 0]);
        for (there, kind, track) in [(video, 0x1b, VIDEO), (audio, 0x0f, AUDIO)] {
            if there {
                pmt.push(kind);
                pmt.extend(pid(track));
                pmt.extend([0xf0, 0]);
            }
        }
        Self {
            tables: [section(0, &pat), section(2, &pmt)],
            clock,
            counters: [0; 4],
            announced: None,
            told: None,
        }
    }

    /// Everything that belongs before a unit, and the unit.
    fn unit(&mut self, pid: u16, unit: &[u8], dts: i64, entry: bool) -> Bytes {
        let mut out = Vec::with_capacity((unit.len() / PAYLOAD + 5) * PACKET);
        // Without pictures each unit is an entry, too many for the tables.
        let key = entry && pid == VIDEO;
        if key || self.announced.is_none_or(|t| dts - t >= TABLES_EVERY) {
            for (n, pid) in [PAT, PMT].into_iter().enumerate() {
                let table = std::mem::take(&mut self.tables[n]);
                self.write(&mut out, pid, &table, None, false);
                self.tables[n] = table;
            }
            self.announced = Some(dts);
        }
        let now = (dts - LEAD).max(0);
        let step = self.told.map_or(i64::MAX, |t| now - t);
        let own = pid == self.clock;
        let due = step >= if own { 1 } else { CLOCK_EVERY };
        if due {
            self.told = Some(now);
        }
        if due && !own {
            // Pictures pause, but the clock must go on.
            self.write(&mut out, self.clock, &[], Some(now), false);
        }
        self.write(&mut out, pid, unit, (due && own).then_some(now), entry);
        out.into()
    }

    /// Cut a unit into packets. Without data there is one with only the clock.
    fn write(
        &mut self,
        out: &mut Vec<u8>,
        pid: u16,
        mut data: &[u8],
        clock: Option<i64>,
        entry: bool,
    ) {
        let counter = &mut self.counters[match pid {
            PAT => 0,
            PMT => 1,
            VIDEO => 2,
            _ => 3,
        }];
        let mut fields = Vec::new();
        if entry || clock.is_some() {
            fields.push(u8::from(entry) << 6 | u8::from(clock.is_some()) << 4);
        }
        if let Some(clock) = clock {
            let base = clock % WRAP;
            fields.extend(((base >> 1) as u32).to_be_bytes());
            fields.extend([(base as u8) << 7 | 0x7e, 0]);
        }
        let mut start = !data.is_empty();
        loop {
            // The fields need a length byte in front.
            let room = PAYLOAD - fields.len() - usize::from(!fields.is_empty());
            let (now, later) = data.split_at(data.len().min(room));
            let padding = PAYLOAD - now.len();
            // A packet without data keeps the counter of the one before.
            let count = if now.is_empty() {
                counter.wrapping_sub(1)
            } else {
                *counter
            };
            out.extend([
                0x47,
                u8::from(start) << 6 | (pid >> 8) as u8,
                pid as u8,
                u8::from(padding > 0) << 5 | u8::from(!now.is_empty()) << 4 | count & 15,
            ]);
            if padding > 0 {
                let end = out.len() + padding;
                out.push((padding - 1) as u8);
                if padding > 1 && fields.is_empty() {
                    out.push(0);
                }
                out.append(&mut fields);
                out.resize(end, 0xff);
            }
            if !now.is_empty() {
                out.extend_from_slice(now);
                *counter = (*counter + 1) & 15;
            }
            data = later;
            start = false;
            if data.is_empty() {
                return;
            }
        }
    }
}

/// A table that fits into one packet, behind its pointer field and filled up.
fn section(table: u8, body: &[u8]) -> Vec<u8> {
    // Five bytes follow the length before the body, and the checksum after it.
    let mut out = vec![0, table, 0xb0, (5 + body.len() + 4) as u8];
    out.extend([0, 1, 0xc1, 0, 0]);
    out.extend_from_slice(body);
    let mut crc = u32::MAX;
    for &byte in &out[1..] {
        crc ^= u32::from(byte) << 24;
        for _ in 0..8 {
            crc = (crc << 1) ^ ((crc >> 31) * 0x04c1_1db7);
        }
    }
    out.extend(crc.to_be_bytes());
    out.resize(PAYLOAD, 0xff);
    out
}
