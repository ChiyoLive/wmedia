use super::{
    CodecInfo, CodecKind, Error, failed,
    transform::{Locked, Step, Transform, media_type, sample},
};
use std::{collections::BTreeMap, sync::Arc};
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVDecVideoAcceleration_H264, CODECAPI_AVLowLatencyMode, IMFSample,
    MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MFMediaType_Video, MFSampleExtension_FrameCorruption,
    MFVideoFormat_H264, MFVideoFormat_IYUV,
};
use wmedia_core::{
    AnyFrame, Bytes, Codec, ColorTags, Decoder, Frame, Output, Packet, PixelFormat, Session,
    SharedPlane, StreamDesc, SubmitError, Timestamp, Video, Yuv420p,
};
use wmedia_h264::{
    ANNEX_B, Feature, H264, LENGTH_PREFIXED, Marking, MarkingOperation, ParameterStore, Pictures,
    SliceHeader, SliceKind, Sps, avc::AvcRecord, bits::BitReader, nal, recovery_point,
};

// Time between two packets as the codec sees it. It only identifies the
// frames.
const STEP: i64 = 10_000;
// More packets than this never wait for their frame.
const MOST_WAITING: usize = 128;

/// Settings of an [H264Decoder].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct H264DecoderConfig {
    /// Return each frame as soon as the display order allows. This is the
    /// default. Without it the decoder of Windows keeps about 40 frames, but
    /// uses more threads and is about three times as fast.
    pub low_latency: bool,
}

impl Default for H264DecoderConfig {
    fn default() -> Self {
        Self { low_latency: true }
    }
}

/// What a frame needs besides its samples.
#[derive(Clone, Copy)]
struct Info {
    size: Video,
    crop: [usize; 2],
    color: Option<ColorTags>,
    pts: Option<Timestamp>,
    reference: bool,
    // Counts the pictures from which on damage before them has no effect.
    epoch: u64,
    // Data before this picture is missing.
    damaged: bool,
    // Display order in the first sequence, if that begins with an IDR
    // picture. Else no frame comes out before the first one.
    order: Option<i32>,
}

/// How to read the samples of the codec.
#[derive(Clone, Copy, Default)]
struct Layout {
    stride: usize,
    rows: usize,
}

/// What the packets tell about the stream.
#[derive(Default)]
struct Reader {
    stream: Option<Arc<StreamDesc<Video>>>,
    // Bytes per length field, or none for start codes.
    length_size: Option<usize>,
    sets: ParameterStore,
    // The same sets as NAL units, for the codec. Sorted by type and ID.
    units: BTreeMap<(u8, u32), Vec<u8>>,
    // The codec does not have all of them.
    announce: bool,
    // There was a picture where decoding can start.
    started: bool,
    epoch: u64,
    pictures: Pictures<()>,
    // In the sequence of an IDR picture where decoding has started.
    opening: bool,
    // Data is missing since the last clean picture.
    lost: bool,
    // frame_num from which on a recovery point promises right pictures.
    repaired: Option<u16>,
}

/// H.264 decoder of Windows for progressive video with 8 bits per sample and
/// 4:2:0 chroma, from 48×48 to 4096×2304 pixels. It runs on the processor.
///
/// It takes the same packets and returns the same frames as the decoder of
/// `wmedia_h264_dec`, and starts at the same pictures. Differences:
///
/// - Threads belong to Windows and cannot be configured.
/// - A frame is [damaged](Frame::damaged) if Windows says so, if `frame_num`
///   shows that reference pictures are missing before it, or if a reference
///   picture between it and the last clean one was damaged. Frames that come
///   out before the damaged picture they refer to are not marked.
/// - After a jump to a picture that is not an IDR picture, frames that lie
///   before it in display order are missing instead of damaged.
pub struct H264Decoder {
    transform: Transform,
    reader: Reader,
    layout: Layout,
    running: bool,
    // Input that did not fit yet, with its time.
    held: Option<(IMFSample, i64, Info)>,
    waiting: BTreeMap<i64, Info>,
    count: i64,
    // No frame has come out yet.
    first: bool,
    // Epoch and time of the first damaged reference picture.
    damage: Option<(u64, i64)>,
    finished: bool,
}

// SAFETY: samples of Media Foundation are free-threaded. The other fields are
// Send on their own.
unsafe impl Send for H264Decoder {}

impl H264Decoder {
    /// Open a decoder from [probe](super::probe). It learns everything else
    /// from the packets.
    pub fn new(codec: &CodecInfo, config: H264DecoderConfig) -> Result<Self, Error> {
        let transform = Transform::open(codec, CodecKind::H264Decoder)?;
        if config.low_latency || transform.supports(&CODECAPI_AVLowLatencyMode) {
            let value = u32::from(config.low_latency);
            transform.set(&CODECAPI_AVLowLatencyMode, value, "low latency")?;
        }
        // Without a device it decodes on the processor anyway.
        if transform.supports(&CODECAPI_AVDecVideoAcceleration_H264) {
            let key = &CODECAPI_AVDecVideoAcceleration_H264;
            transform.set(key, 0u32, "decoding on the processor")?;
        }
        Ok(Self {
            transform,
            reader: Reader::default(),
            layout: Layout::default(),
            running: false,
            held: None,
            waiting: BTreeMap::new(),
            count: 0,
            first: true,
            damage: None,
            finished: false,
        })
    }

    fn start(&mut self) -> Result<(), Error> {
        if self.running {
            return Ok(());
        }
        let input = media_type([MFMediaType_Video, MFVideoFormat_H264], &[])?;
        self.transform
            .set_input(&input)
            .map_err(failed("setting the input format"))?;
        self.choose()?;
        self.transform.start()?;
        self.running = true;
        Ok(())
    }

    /// Take the output in three planes.
    fn choose(&mut self) -> Result<(), Error> {
        let output = self.transform.offered(&MFVideoFormat_IYUV)?;
        self.transform
            .set_output(&output)
            .map_err(failed("choosing the output format"))?;
        // SAFETY: the object is live.
        let (size, stride) = unsafe {
            (
                output.GetUINT64(&MF_MT_FRAME_SIZE)?,
                output.GetUINT32(&MF_MT_DEFAULT_STRIDE),
            )
        };
        let width = (size >> 32) as u32;
        self.layout = Layout {
            stride: stride.unwrap_or(width) as usize,
            rows: size as u32 as usize,
        };
        self.transform.measure()
    }

    /// Give the held packet to the codec. Returns false if there is no room.
    fn push(&mut self) -> Result<bool, Error> {
        if let Some((sample, time, info)) = self.held.take() {
            if !self.transform.input(&sample)? {
                self.held = Some((sample, time, info));
                return Ok(false);
            }
            self.waiting.insert(time, info);
            if self.waiting.len() > MOST_WAITING {
                self.waiting.pop_first();
            }
        }
        Ok(true)
    }

    /// Time of the frame that is displayed first after the start.
    fn opening(&self) -> Option<i64> {
        let waiting = self.waiting.iter();
        let ordered = waiting.filter_map(|(&time, info)| Some((info.order?, time)));
        let oldest = self.waiting.keys().next().copied();
        ordered.min().map(|(_, time)| time).or(oldest)
    }

    fn frame(&mut self, sample: &IMFSample) -> Result<Option<Frame<Yuv420p>>, Error> {
        // SAFETY: the object is live.
        let (time, corrupt) = unsafe {
            (
                sample.GetSampleTime().map_err(failed("GetSampleTime"))?,
                sample.GetUINT32(&MFSampleExtension_FrameCorruption),
            )
        };
        let first = std::mem::take(&mut self.first);
        // The codec can make up the time of its first frame from those that
        // follow, which can even be the time of another frame.
        let time = if first {
            self.opening().unwrap_or(time)
        } else {
            time
        };
        let Some(info) = self.waiting.remove(&time) else {
            return Ok(None);
        };
        let mut damaged = info.damaged || corrupt.is_ok_and(|v| v != 0);
        let before = |&(epoch, at): &(u64, i64)| epoch == info.epoch && at < time;
        damaged |= self.damage.as_ref().is_some_and(before);
        if damaged && info.reference {
            // The first one of the newest epoch counts.
            let known = self
                .damage
                .is_some_and(|(epoch, at)| (epoch, time) > (info.epoch, at) || epoch > info.epoch);
            if !known {
                self.damage = Some((info.epoch, time));
            }
        }
        let data = Bytes::from_owner(Locked::new(sample)?);
        let Layout { stride, rows } = self.layout;
        let [left, top] = info.crop;
        let luma = stride * rows;
        let chroma = luma / 4;
        let plane = |start: usize, stride: usize, crop: [usize; 2]| {
            let start = start + crop[1] * stride + crop[0];
            (start <= data.len()).then(|| SharedPlane {
                data: data.slice(start..),
                stride,
            })
        };
        let half = [left / 2, top / 2];
        let planes = [
            plane(0, stride, [left, top]),
            plane(luma, stride / 2, half),
            plane(luma + chroma, stride / 2, half),
        ];
        let [Some(y), Some(u), Some(v)] = planes else {
            return Err(Error::Damaged);
        };
        let frame = AnyFrame::from_planes(PixelFormat::Yuv420p, info.size, &[y, u, v])
            .and_then(|frame| frame.into_layout::<Yuv420p>().ok());
        let mut frame = frame.ok_or(Error::Damaged)?;
        (frame.pts, frame.color, frame.damaged) = (info.pts, info.color, damaged);
        Ok(Some(frame))
    }
}

impl Reader {
    fn store(&mut self, unit: &[u8]) -> Result<(), Error> {
        if !self.sets.insert(unit)? {
            return Ok(());
        }
        let kind = unit[0] & 31;
        // Profile and level come before the ID of a sequence parameter set.
        let id = BitReader::new(&unit[if kind == 7 { 4 } else { 1 }..]).ue()?;
        if self.units.get(&(kind, id)).is_none_or(|old| old != unit) {
            self.units.insert((kind, id), unit.to_vec());
        }
        Ok(())
    }

    fn configure(&mut self, stream: &Arc<StreamDesc<Video>>) -> Result<(), Error> {
        let same = |old: &Arc<_>| Arc::ptr_eq(old, stream) || old == stream;
        if self.stream.as_ref().is_some_and(same) {
            return Ok(());
        }
        let data = &stream.codec.init_data;
        if stream.codec.framing == LENGTH_PREFIXED {
            let record = AvcRecord::read(data)?;
            for unit in &record.units {
                self.store(unit)?;
            }
            self.length_size = Some(record.length_size);
        } else {
            for unit in nal::annex_b_units(data) {
                self.store(unit)?;
            }
            self.length_size = None;
        }
        self.announce = true;
        self.stream = Some(stream.clone());
        Ok(())
    }

    /// Check a packet and write it with start codes. Returns none if decoding
    /// cannot start here.
    fn read(&mut self, packet: &Packet<Video>, out: &mut Vec<u8>) -> Result<Option<Info>, Error> {
        self.configure(&packet.stream)?;
        let units: Vec<&[u8]> = match self.length_size {
            Some(size) => nal::length_prefixed_units(&packet.data, size).collect(),
            None => nal::annex_b_units(&packet.data).collect(),
        };
        let mut raw = Vec::new();
        let mut info = None;
        let mut recovery = None;
        let mut first = None;
        let mut used = Vec::with_capacity(units.len());
        for unit in units {
            let kind = match unit.first() {
                Some(header) => header & 31,
                None => continue,
            };
            match kind {
                1..=5 => {}
                6 => recovery = recovery_point(unit).or(recovery),
                // A damaged set shows when a slice refers to it.
                7 | 8 => _ = self.store(unit),
                _ => {}
            }
            if !matches!(kind, 1..=5) {
                used.push(unit);
                continue;
            }
            nal::unescape_into(&unit[1..], &mut raw);
            let mut found = Err(wmedia_h264::Error::MissingParameterSet);
            let sets = &self.sets;
            let header = SliceHeader::read(unit[0], &mut BitReader::new(&raw), |id| {
                found = sets.get(id);
                found.as_ref().ok().map(|(sps, pps)| (&***sps, &***pps))
            });
            let header = match (header, &found) {
                (Ok(header), _) => header,
                (Err(e @ wmedia_h264::Error::Unsupported(_)), _) => return Err(e.into()),
                // Without its sets, a stream can only be joined later.
                (Err(wmedia_h264::Error::MissingParameterSet), Err(e)) => {
                    let starts = kind == 5 || packet.flags.random_access;
                    return if self.started || starts {
                        Err((*e).into())
                    } else {
                        Ok(None)
                    };
                }
                // The codec shall see the damage too.
                (Err(_), _) => {
                    used.push(unit);
                    continue;
                }
            };
            let sps = found?.0.clone();
            if header.redundant > 0 {
                continue;
            }
            used.push(unit);
            if let Some(first) = &mut first {
                if header.first_mb < *first {
                    if sps.profile == 66 && sps.constraints & 0x40 == 0 {
                        return Err(Error::Stream(Feature::SliceOrder));
                    }
                } else {
                    *first = header.first_mb;
                }
                continue;
            }
            first = Some(header.first_mb);
            if !self.started {
                let intra = header.kind == SliceKind::I && header.first_mb == 0;
                let starts = header.idr.is_some() || recovery.is_some();
                if !starts && !packet.flags.random_access && !intra {
                    return Ok(None);
                }
            }
            sps.require_basic()?;
            info = Some(self.picture(&header, &sps, recovery, packet)?);
        }
        let Some(info) = info else {
            // A packet without a picture gives no frame.
            return Ok(None);
        };
        if self.announce {
            for unit in self.units.values() {
                nal_unit(out, unit);
            }
            self.announce = false;
        }
        for unit in used {
            nal_unit(out, unit);
        }
        Ok(Some(info))
    }

    /// Follow the numbers of the pictures to notice missing ones.
    fn picture(
        &mut self,
        header: &SliceHeader,
        sps: &Sps,
        recovery: Option<u16>,
        packet: &Packet<Video>,
    ) -> Result<Info, Error> {
        let unsupported = Error::Unsupported {
            setting: "pictures of this size",
        };
        let (width, height) = (16 * sps.width_mbs, 16 * sps.height_mbs());
        if !(48..=4096).contains(&width) || !(48..=2304).contains(&height) {
            return Err(unsupported);
        }
        let size = sps.size().ok_or(Error::InvalidConfiguration)?;
        let modulus = 1u32 << sps.frame_num_bits;
        let number = header.frame_num;
        self.opening = match header.idr {
            Some(_) => !self.started,
            None => self.opening && self.started,
        };
        let begun = self.pictures.start(header, sps)?;
        let order = self.opening.then_some(begun.order);
        self.pictures.finish(header, begun, (), |()| ());
        if matches!(&header.marking, Marking::Operations(list)
            if list.contains(&MarkingOperation::DropAll))
        {
            // The order begins again after this picture.
            self.opening = false;
        }
        let mut clean = !self.started || header.idr.is_some();
        if !clean {
            self.lost |= begun.lost;
            clean |= self.repaired.is_some_and(|repaired| repaired == number);
        }
        if let Some(count) = recovery {
            let repaired = (u32::from(number) + u32::from(count)) % modulus;
            self.repaired = Some(repaired as u16);
            clean |= count == 0;
        }
        if clean {
            self.epoch += 1;
            self.lost = false;
            self.repaired = None;
        }
        self.started = true;
        Ok(Info {
            size,
            // Units of two samples for progressive 4:2:0.
            crop: [sps.crop[0], sps.crop[2]].map(|units| 2 * units as usize),
            color: sps.color(),
            pts: packet.timing.pts.map(|ticks| Timestamp {
                ticks,
                time_base: packet.stream.time_base,
            }),
            reference: header.reference,
            epoch: self.epoch,
            damaged: self.lost,
            order,
        })
    }

    /// Forget the pictures, but not the parameter sets.
    fn restart(&mut self) {
        self.pictures = Pictures::default();
        self.started = false;
        self.announce = true;
        self.lost = false;
        self.repaired = None;
    }
}

fn nal_unit(out: &mut Vec<u8>, unit: &[u8]) {
    out.extend([0, 0, 0, 1]);
    out.extend_from_slice(unit);
}

impl Session for H264Decoder {
    type Error = Error;

    fn finish(&mut self) -> Result<(), Error> {
        self.finished = true;
        if self.count > 0 && self.running && self.held.is_none() {
            self.running = false;
            self.transform.drain()?;
        }
        Ok(())
    }

    fn reset(&mut self) -> Result<(), Error> {
        self.finished = false;
        self.held = None;
        self.waiting.clear();
        self.damage = None;
        self.reader.restart();
        if self.count > 0 {
            self.transform.flush()?;
            self.running = true;
            // The codec gives the time zero to the first frame after a flush.
            self.count = 0;
            self.first = true;
        }
        Ok(())
    }
}

impl Decoder for H264Decoder {
    type Media = Video;
    type Frame = Frame<Yuv420p>;

    /// Decode one access unit.
    fn send(&mut self, packet: Packet<Video>) -> Result<(), SubmitError<Packet<Video>, Error>> {
        if self.finished {
            return Err(SubmitError::Finished(packet));
        }
        if self.held.is_some() {
            return Err(SubmitError::Full(packet));
        }
        let codec = &packet.stream.codec;
        if codec.codec != H264::ID || ![ANNEX_B, LENGTH_PREFIXED].contains(&codec.framing) {
            return Err(SubmitError::Unsupported(packet));
        }
        let mut data = Vec::with_capacity(packet.data.len() + 256);
        let result = self.reader.read(&packet, &mut data).and_then(|info| {
            let Some(info) = info else {
                return Ok(());
            };
            self.start()?;
            let time = self.count * STEP;
            let sample = sample(data.len(), time, STEP, |to| to.copy_from_slice(&data))?;
            self.count += 1;
            self.held = Some((sample, time, info));
            self.push().map(drop)
        });
        result.map_err(|error| SubmitError::Failed(packet, error))
    }

    fn receive(&mut self) -> Result<Output<Frame<Yuv420p>>, Error> {
        if self.count == 0 {
            return Ok(if self.finished {
                Output::End
            } else {
                Output::NeedInput
            });
        }
        loop {
            match self.transform.output()? {
                Step::Ready(sample) => {
                    if let Some(frame) = self.frame(&sample)? {
                        return Ok(Output::Ready(frame));
                    }
                }
                Step::Changed => self.choose()?,
                Step::Pending => return Ok(Output::Pending),
                Step::Empty if self.held.is_some() => {
                    if !self.push()? {
                        return Err(Error::Damaged);
                    }
                    if self.finished && self.running {
                        self.running = false;
                        self.transform.drain()?;
                    }
                }
                Step::Empty if self.finished => return Ok(Output::End),
                Step::Empty => return Ok(Output::NeedInput),
            }
        }
    }
}
