use super::{
    CodecInfo, CodecKind, Error, failed,
    transform::{Locked, Step, Transform, media_type, refused, sample},
};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
    task::Waker,
    time::Duration,
};
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVEncCommonBufferSize, CODECAPI_AVEncCommonMaxBitRate,
    CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonQuality,
    CODECAPI_AVEncCommonQualityVsSpeed, CODECAPI_AVEncCommonRateControlMode,
    CODECAPI_AVEncH264CABACEnable, CODECAPI_AVEncMPVDefaultBPictureCount, CODECAPI_AVEncMPVGOPSize,
    CODECAPI_AVEncVideoEncodeQP, CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode,
    MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
    MF_MT_MPEG_SEQUENCE_HEADER, MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO, MFMediaType_Video,
    MFVideoFormat_H264, MFVideoFormat_NV12, MFVideoInterlace_Progressive,
    eAVEncCommonRateControlMode_CBR, eAVEncCommonRateControlMode_PeakConstrainedVBR,
    eAVEncCommonRateControlMode_Quality, eAVEncCommonRateControlMode_UnconstrainedVBR,
    eAVEncH264VProfile_Base, eAVEncH264VProfile_High, eAVEncH264VProfile_Main,
};
use wmedia_core::{
    AnyFrame, Bytes, Codec, CodecParameters, ColorTags, Encoder, Output, Packet, PacketFlags,
    PacketTiming, PixelFormat, Plane, Rounding, Session, StreamDesc, SubmitError, TimeBase, Video,
};
use wmedia_h264::{ANNEX_B, H264, Sps, Vui, nal};

/// H.264 profile. It also selects the entropy coding.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum Profile {
    /// Baseline with CAVLC.
    Baseline,
    /// Main with CABAC.
    Main,
    /// High with CABAC.
    #[default]
    High,
}

/// How many bits the encoder spends. Bitrates are in bits per second and VBV
/// sizes in bits. Without a VBV size the encoder uses its own.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum RateControl {
    /// The same QP for all pictures, from 16 to 51.
    Cqp(u8),
    /// Constant quality, from 1 for the smallest stream to 100 for the best
    /// picture. The scale belongs to the encoder.
    Quality(u8),
    /// Constant bitrate.
    Cbr {
        /// Target.
        bitrate: u32,
        /// Size of the decoder's buffer.
        vbv_size: Option<u32>,
    },
    /// Average bitrate over a long time. Any peak is possible.
    Abr {
        /// Target.
        bitrate: u32,
    },
    /// Average bitrate with a limit for the peaks.
    Vbr {
        /// Target.
        bitrate: u32,
        /// Highest rate at which the buffer is filled.
        max_bitrate: u32,
        /// Size of the decoder's buffer.
        vbv_size: Option<u32>,
    },
}

impl RateControl {
    fn bitrate(self) -> Option<u32> {
        match self {
            Self::Cqp(_) | Self::Quality(_) => None,
            Self::Cbr { bitrate, .. } | Self::Abr { bitrate } | Self::Vbr { bitrate, .. } => {
                Some(bitrate)
            }
        }
    }

    fn check(self) -> Result<(), Error> {
        let invalid = |setting, reason| Err(Error::Invalid { setting, reason });
        match self {
            Self::Cqp(16..=51) | Self::Quality(1..=100) => return Ok(()),
            Self::Cqp(_) => return invalid("QP", "must be from 16 to 51"),
            Self::Quality(_) => return invalid("quality", "must be from 1 to 100"),
            _ => {}
        }
        if self.bitrate() == Some(0) {
            return invalid("bitrate", "must not be zero");
        }
        if let Self::Cbr { vbv_size, .. } | Self::Vbr { vbv_size, .. } = self
            && vbv_size.is_some_and(|size| size < 8)
        {
            return invalid("VBV size", "must not be zero");
        }
        match self {
            Self::Vbr {
                bitrate,
                max_bitrate,
                ..
            } if bitrate > max_bitrate => invalid("bitrate", "above the maximum bitrate"),
            _ => Ok(()),
        }
    }
}

/// Settings of an [H264Encoder]. A setting that the chosen encoder does not
/// have is an error.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct H264Config {
    /// Profile.
    pub profile: Profile,
    /// Bitrate or quality.
    pub rate: RateControl,
    /// Pictures from one IDR picture to the next.
    pub keyframe_interval: u32,
    /// Largest number of consecutive B pictures, up to two and not with
    /// Baseline. Needs strictly increasing input times. Packets then arrive
    /// in decode order, and the first decode time lies before the first
    /// presentation time. Many hardware encoders have none.
    pub b_frames: u8,
    /// Return each packet before the next picture is needed. The software
    /// encoder otherwise keeps about 17 pictures, one per thread.
    pub low_latency: bool,
    /// From 0 for speed to 100 for quality. `None` leaves the choice to the
    /// encoder.
    pub effort: Option<u8>,
    /// Color description of the input. The samples are not converted. `None`
    /// leaves the interpretation to the player.
    pub color: Option<ColorTags>,
}

impl H264Config {
    /// High profile with low delay, without B pictures and with 250 pictures
    /// from one IDR picture to the next.
    pub fn new(rate: RateControl) -> Self {
        Self {
            profile: Profile::High,
            rate,
            keyframe_interval: 250,
            b_frames: 0,
            low_latency: true,
            effort: None,
            color: None,
        }
    }

    fn check(&self, size: Video) -> Result<(), Error> {
        self.rate.check()?;
        for (valid, setting, reason) in [
            (
                self.keyframe_interval > 0,
                "keyframe interval",
                "must not be zero",
            ),
            (self.b_frames <= 2, "B frames", "must be from 0 to 2"),
            (
                self.b_frames == 0 || self.profile != Profile::Baseline,
                "B frames",
                "need Main or High",
            ),
            (
                self.effort.is_none_or(|n| n <= 100),
                "effort",
                "must be from 0 to 100",
            ),
            (
                (size.width.get() | size.height.get()) & 1 == 0,
                "picture size",
                "must be even",
            ),
        ] {
            if !valid {
                return Err(Error::Invalid { setting, reason });
            }
        }
        Ok(())
    }

    /// Settings that have to be made before the formats.
    fn apply(&self, to: &Transform) -> Result<(), Error> {
        let mode = match self.rate {
            RateControl::Cqp(_) | RateControl::Quality(_) => eAVEncCommonRateControlMode_Quality,
            RateControl::Cbr { .. } => eAVEncCommonRateControlMode_CBR,
            RateControl::Abr { .. } => eAVEncCommonRateControlMode_UnconstrainedVBR,
            RateControl::Vbr { .. } => eAVEncCommonRateControlMode_PeakConstrainedVBR,
        };
        let key = &CODECAPI_AVEncCommonRateControlMode;
        to.set(key, mode.0 as u32, "this rate control")?;
        if let Some(bitrate) = self.rate.bitrate() {
            to.set(&CODECAPI_AVEncCommonMeanBitRate, bitrate, "bitrate")?;
        }
        let mut buffer = None;
        match self.rate {
            // The lowest 16 bits count for all kinds of pictures.
            RateControl::Cqp(qp) => {
                to.set(&CODECAPI_AVEncVideoEncodeQP, u64::from(qp), "constant QP")?;
            }
            RateControl::Quality(quality) => {
                let key = &CODECAPI_AVEncCommonQuality;
                to.set(key, u32::from(quality), "constant quality")?;
            }
            RateControl::Cbr { vbv_size, .. } => buffer = vbv_size,
            RateControl::Abr { .. } => {}
            RateControl::Vbr {
                max_bitrate,
                vbv_size,
                ..
            } => {
                let key = &CODECAPI_AVEncCommonMaxBitRate;
                to.set(key, max_bitrate, "maximum bitrate")?;
                buffer = vbv_size;
            }
        }
        if let Some(bits) = buffer {
            // For H.264 this property counts bytes.
            to.set(&CODECAPI_AVEncCommonBufferSize, bits / 8, "VBV size")?;
        }
        let key = &CODECAPI_AVEncMPVGOPSize;
        to.set(key, self.keyframe_interval, "keyframe interval")?;
        // Defaults differ, so set zero too. Encoders without B pictures may
        // lack the property.
        let key = &CODECAPI_AVEncMPVDefaultBPictureCount;
        if self.b_frames > 0 || to.supports(key) {
            to.set(key, u32::from(self.b_frames), "B frames")?;
        }
        let key = &CODECAPI_AVLowLatencyMode;
        if self.low_latency || to.supports(key) {
            to.set(key, self.low_latency, "low latency")?;
        }
        let key = &CODECAPI_AVEncH264CABACEnable;
        let cabac = self.profile != Profile::Baseline;
        if cabac || to.supports(key) {
            to.set(key, cabac, "CABAC")?;
        }
        if let Some(effort) = self.effort {
            let key = &CODECAPI_AVEncCommonQualityVsSpeed;
            to.set(key, u32::from(effort), "effort")?;
        }
        Ok(())
    }
}

/// H.264 encoder of Windows or of a GPU vendor.
///
/// Pictures come from host memory, as [Nv12](PixelFormat::Nv12) or
/// [Yuv420p](PixelFormat::Yuv420p). Packets are complete access units in
/// Annex B framing, as from the software encoder of wmedia.
///
/// A hardware encoder works on its own.
/// [receive](wmedia_core::Encoder::receive) then returns
/// [Pending](Output::Pending). Use [wait](Session::wait) or a waker to sleep
/// until a packet is ready. The software encoder works inside of the calls.
pub struct H264Encoder {
    transform: Transform,
    codec: CodecInfo,
    config: H264Config,
    size: Video,
    interval: TimeBase,
    stream: Arc<StreamDesc<Video>>,
    // The next accepted picture starts a new sequence.
    force_idr: bool,
    // Pictures given to the codec, and the times of those inside of it.
    count: i64,
    times: BTreeMap<i64, Option<i64>>,
    decode_times: VecDeque<i64>,
    last_pts: Option<i64>,
    // With B pictures the codec shifts the times by this many pictures.
    shift: Option<i64>,
    waker: Option<Waker>,
    finished: bool,
}

/// Set up the codec. Returns it with its parameter sets.
fn open(
    codec: &CodecInfo,
    config: &H264Config,
    size: Video,
    interval: TimeBase,
) -> Result<(Transform, Vec<u8>), Error> {
    // The encoder of NVIDIA opens a session of NVENC inside.
    #[cfg(feature = "h264_nvenc")]
    let _guard = codec.hardware.then(crate::nvenc::opening);
    let mut transform = Transform::open(codec, CodecKind::H264Encoder)?;
    config.apply(&transform)?;
    let (seconds, pictures) = interval.ratio();
    let pair = |a: u32, b: u32| u64::from(a) << 32 | u64::from(b);
    let profile = match config.profile {
        Profile::Baseline => eAVEncH264VProfile_Base,
        Profile::Main => eAVEncH264VProfile_Main,
        Profile::High => eAVEncH264VProfile_High,
    };
    let progressive = (MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32);
    // The bitrate is required even if the rate control does not use it.
    let bitrate = config.rate.bitrate().unwrap_or(1_000_000);
    let coded = media_type(
        [MFMediaType_Video, MFVideoFormat_H264],
        &[
            progressive,
            (MF_MT_AVG_BITRATE, bitrate),
            (MF_MT_MPEG2_PROFILE, profile.0 as u32),
        ],
    )?;
    let input = media_type([MFMediaType_Video, MFVideoFormat_NV12], &[progressive])?;
    for kind in [&coded, &input] {
        // SAFETY: the objects are live.
        unsafe {
            kind.SetUINT64(&MF_MT_FRAME_SIZE, pair(size.width.get(), size.height.get()))?;
            kind.SetUINT64(&MF_MT_FRAME_RATE, pair(pictures, seconds))?;
            kind.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
        }
    }
    let formats = transform
        .set_output(&coded)
        .and_then(|()| transform.set_input(&input));
    formats.map_err(|e| match refused(e.code()) {
        true => Error::Unsupported {
            setting: "this picture size, frame rate, bitrate or profile",
        },
        false => failed("setting the formats")(e),
    })?;
    let header = transform.current()?;
    // SAFETY: the object is live and the buffer has the size that it names.
    let sets = unsafe {
        let length = header
            .GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER)
            .map_err(failed("asking for the parameter sets"))?;
        let mut data = vec![0; length as usize];
        header.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut data, None)?;
        data
    };
    transform.start()?;
    Ok((transform, sets))
}

/// Put the color description into the sequence parameter sets. The encoders
/// of Windows do not write it reliably. Returns none if nothing changes.
fn describe_color(data: &[u8], color: ColorTags) -> Result<Option<Vec<u8>>, Error> {
    let mut changed = false;
    let mut out = Vec::with_capacity(data.len() + 16);
    for unit in nal::annex_b_units(data) {
        if unit.first().is_some_and(|b| b & 31 == 7) {
            let mut sps = Sps::read(unit).map_err(|_| Error::InvalidConfiguration)?;
            if sps.color() != Some(color) {
                sps.vui.get_or_insert_with(Vui::default).color = Some(color);
                sps.write(&mut out)
                    .map_err(|_| Error::InvalidConfiguration)?;
                changed = true;
                continue;
            }
        }
        out.extend([0, 0, 0, 1]);
        out.extend_from_slice(unit);
    }
    Ok(changed.then_some(out))
}

impl H264Encoder {
    /// Start encoding with an encoder from [probe](super::probe). `interval`
    /// is the duration of one picture in seconds and `time_base` the unit of
    /// packet timestamps.
    pub fn new(
        codec: &CodecInfo,
        config: H264Config,
        size: Video,
        interval: TimeBase,
        time_base: TimeBase,
    ) -> Result<Self, Error> {
        config.check(size)?;
        let (transform, mut sets) = open(codec, &config, size, interval)?;
        if let Some(color) = config.color
            && let Some(changed) = describe_color(&sets, color)?
        {
            sets = changed;
        }
        Ok(Self {
            transform,
            codec: codec.clone(),
            config,
            size,
            interval,
            stream: Arc::new(StreamDesc {
                media: size,
                codec: CodecParameters {
                    codec: H264::ID,
                    framing: ANNEX_B,
                    init_data: sets.into(),
                },
                time_base,
            }),
            force_idr: false,
            count: 0,
            times: BTreeMap::new(),
            decode_times: VecDeque::new(),
            last_pts: None,
            shift: None,
            waker: None,
            finished: false,
        })
    }

    /// Settings in use.
    pub fn config(&self) -> &H264Config {
        &self.config
    }

    /// Visible size of the pictures.
    pub fn size(&self) -> Video {
        self.size
    }

    /// Code the next accepted picture as an IDR picture. A rejected one
    /// leaves the request in place.
    pub fn request_idr(&mut self) {
        self.force_idr = true;
    }

    /// Change the target bitrate from the next accepted picture on. The VBV
    /// size stays. Only constant bitrate can change. With the other modes, the
    /// encoders of Windows and NVIDIA accept a new target and ignore it.
    pub fn set_bitrate(&mut self, bitrate: u32) -> Result<(), Error> {
        let RateControl::Cbr { vbv_size, .. } = self.config.rate else {
            return Err(Error::Invalid {
                setting: "bitrate",
                reason: "can only change with CBR",
            });
        };
        let rate = RateControl::Cbr { bitrate, vbv_size };
        rate.check()?;
        let key = &CODECAPI_AVEncCommonMeanBitRate;
        self.transform
            .set(key, bitrate, "changing the bitrate while encoding")?;
        self.config.rate = rate;
        Ok(())
    }

    /// Length of a number of pictures in units of 100 ns.
    fn time(&self, pictures: i64) -> i64 {
        let unit = TimeBase::from_sample_rate(std::num::NonZeroU32::MIN.saturating_add(9_999_999));
        self.interval
            .rescale(pictures, unit, Rounding::Nearest)
            .unwrap_or(i64::MAX)
    }

    fn check(&self, frame: &AnyFrame) -> Result<Option<i64>, Error> {
        let invalid = |reason| {
            Err(Error::Invalid {
                setting: "presentation time",
                reason,
            })
        };
        let pts = match frame.pts {
            None => None,
            Some(t) => match t.rescale(self.stream.time_base, Rounding::Nearest) {
                Some(t) => Some(t.ticks),
                None => return invalid("does not fit the time base"),
            },
        };
        if self.config.b_frames > 0 {
            if pts.is_none() {
                return invalid("is required with B pictures");
            }
            if pts <= self.last_pts {
                return invalid("must increase with B pictures");
            }
        }
        Ok(pts)
    }

    fn submit(&mut self, frame: &AnyFrame) -> Result<bool, Error> {
        let pts = self.check(frame)?;
        if !self.transform.has_room() {
            return Ok(false);
        }
        let (width, height) = (
            self.size.width.get() as usize,
            self.size.height.get() as usize,
        );
        let time = self.time(self.count);
        let duration = self.time(self.count + 1) - time;
        let input = sample(width * height * 3 / 2, time, duration, |to| {
            write_nv12(frame, width, to);
        })?;
        if self.force_idr {
            let key = &CODECAPI_AVEncVideoForceKeyFrame;
            self.transform.set(key, 1u32, "requested IDR pictures")?;
        }
        if !self.transform.input(&input)? {
            return Ok(false);
        }
        self.force_idr = false;
        self.times.insert(self.count, pts);
        self.count += 1;
        if self.config.b_frames > 0
            && let Some(pts) = pts
        {
            // The times in input order, one picture earlier. The first one
            // lies before the first picture.
            if self.last_pts.is_none() {
                let step = self
                    .interval
                    .rescale(1, self.stream.time_base, Rounding::Ceil)
                    .unwrap_or(1);
                self.decode_times.push_back(pts.saturating_sub(step));
            }
            self.decode_times.push_back(pts);
            self.last_pts = Some(pts);
        }
        Ok(true)
    }

    fn packet(&mut self, data: Bytes, time: i64) -> Result<Packet<Video>, Error> {
        // Rounding of the times is far below half a picture.
        let unit = TimeBase::from_sample_rate(std::num::NonZeroU32::MIN.saturating_add(9_999_999));
        let number = unit
            .rescale(time, self.interval, Rounding::Nearest)
            .ok_or(Error::Timestamp)?;
        let shift = *self.shift.get_or_insert(number);
        let pts = self.times.remove(&(number - shift)).flatten();
        let dts = if self.config.b_frames > 0 {
            self.decode_times.pop_front()
        } else {
            pts
        };
        // The first slice tells the kind of the picture.
        let slice = nal::annex_b_units(&data)
            .filter_map(|unit| Some(unit.first()? & 31))
            .find(|kind| matches!(kind, 1..=5));
        let data = match self.config.color {
            Some(color) if slice == Some(5) => {
                describe_color(&data, color)?.map_or(data, Bytes::from)
            }
            _ => data,
        };
        let duration = self
            .interval
            .rescale(1, self.stream.time_base, Rounding::Nearest);
        Ok(Packet {
            stream: self.stream.clone(),
            data,
            timing: PacketTiming {
                pts,
                dts,
                duration: duration.and_then(|n| u64::try_from(n).ok()),
            },
            flags: PacketFlags {
                random_access: slice == Some(5),
            },
        })
    }
}

fn rows(plane: Option<Plane<'_>>) -> std::slice::Chunks<'_, u8> {
    let (data, stride) = plane.map_or((&[][..], 1), |p| (p.data, p.stride));
    data.chunks(stride)
}

/// Copy the visible pixels without gaps between the rows.
fn write_nv12(frame: &AnyFrame, width: usize, to: &mut [u8]) {
    let (luma, chroma) = to.split_at_mut(to.len() / 3 * 2);
    for (to, from) in luma.chunks_exact_mut(width).zip(rows(frame.plane(0))) {
        to.copy_from_slice(&from[..width]);
    }
    if frame.format() == PixelFormat::Nv12 {
        for (to, from) in chroma.chunks_exact_mut(width).zip(rows(frame.plane(1))) {
            to.copy_from_slice(&from[..width]);
        }
        return;
    }
    let blue = rows(frame.plane(1));
    let red = rows(frame.plane(2));
    for (to, (blue, red)) in chroma.chunks_exact_mut(width).zip(blue.zip(red)) {
        let pairs = to.as_chunks_mut::<2>().0;
        for (to, (blue, red)) in pairs.iter_mut().zip(blue.iter().zip(red)) {
            *to = [*blue, *red];
        }
    }
}

impl Session for H264Encoder {
    type Error = Error;

    fn finish(&mut self) -> Result<(), Error> {
        if self.finished {
            return Ok(());
        }
        self.finished = true;
        if self.count > 0 {
            self.transform.drain()?;
        }
        Ok(())
    }

    /// Opens the codec again, because old events of a hardware encoder could
    /// arrive later.
    fn reset(&mut self) -> Result<(), Error> {
        if self.count > 0 {
            let (transform, _) = open(&self.codec, &self.config, self.size, self.interval)?;
            self.transform = transform;
            if let (Some(waker), Some(listener)) = (&self.waker, self.transform.listener()) {
                listener.set(waker);
            }
        }
        self.count = 0;
        self.times.clear();
        self.decode_times.clear();
        self.last_pts = None;
        self.shift = None;
        self.force_idr = false;
        self.finished = false;
        Ok(())
    }

    fn set_waker(&mut self, waker: &Waker) {
        if let Some(listener) = self.transform.listener() {
            listener.set(waker);
            self.waker = Some(waker.clone());
        }
    }

    fn wait(&self, limit: Duration) -> bool {
        (self.count > 0 || !self.finished) && self.transform.wait(limit)
    }
}

impl Encoder for H264Encoder {
    type Input = AnyFrame;
    type Media = Video;

    fn stream(&self) -> &Arc<StreamDesc<Video>> {
        &self.stream
    }

    fn send(&mut self, frame: AnyFrame) -> Result<(), SubmitError<AnyFrame, Error>> {
        if self.finished {
            return Err(SubmitError::Finished(frame));
        }
        let known = matches!(frame.format(), PixelFormat::Nv12 | PixelFormat::Yuv420p);
        if !known || frame.size() != self.size {
            return Err(SubmitError::Unsupported(frame));
        }
        match self.submit(&frame) {
            Ok(true) => Ok(()),
            Ok(false) => Err(SubmitError::Full(frame)),
            Err(error) => Err(SubmitError::Failed(frame, error)),
        }
    }

    fn receive(&mut self) -> Result<Output<Packet<Video>>, Error> {
        if self.count == 0 && self.finished {
            return Ok(Output::End);
        }
        loop {
            match self.transform.output()? {
                Step::Ready(sample) => {
                    let data = Bytes::copy_from_slice(Locked::new(&sample)?.as_ref());
                    // SAFETY: the object is live.
                    let time =
                        unsafe { sample.GetSampleTime() }.map_err(failed("GetSampleTime"))?;
                    return self.packet(data, time).map(Output::Ready);
                }
                Step::Changed => {
                    let output = self.transform.offered(&MFVideoFormat_H264)?;
                    self.transform
                        .set_output(&output)
                        .map_err(failed("choosing the output format"))?;
                    self.transform.measure()?;
                }
                Step::Pending => return Ok(Output::Pending),
                Step::Empty if self.finished => return Ok(Output::End),
                Step::Empty => return Ok(Output::NeedInput),
            }
        }
    }
}
