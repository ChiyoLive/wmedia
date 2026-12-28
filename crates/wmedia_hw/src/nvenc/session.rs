//! The running encoder.
use super::{
    ApiVersion, AreaStatistics, Capabilities, Error, H264Config, Image, Nvenc, Payload, Picture,
    PictureKind, QpMap, RateMode, Report, Slices, Statistics, Status,
    api::{Handle, call},
    device::textures,
    surface::{HostBuffer, OutputSlot, Target, Textures, fence, with_event},
    sys,
};
use crate::d3d::{self, Device, Event, Lease, Texture, TextureId};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
    task::Waker,
    time::{Duration, Instant},
};
use windows::{Win32::Graphics::Direct3D12::ID3D12Fence, core::Interface as _};
use wmedia_core::{
    Bytes, Chroma, Codec, CodecParameters, FramingId, Listener, Output, Packet, PacketFlags,
    PacketTiming, Rounding, Session, StreamDesc, SubmitError, TimeBase, Video,
};
use wmedia_h264::H264;

/// How long closing or resetting waits for the GPU.
const DRAIN: Duration = Duration::from_secs(5);

/// Where the pixels of a submitted picture live.
enum Input {
    Host(HostBuffer),
    Texture(TextureId),
}

/// A picture between submission and its packet.
struct Submitted {
    input: Option<Input>,
    pts: Option<i64>,
    duration: Option<u64>,
    /// Memory that the driver may still read.
    _payload: Payload,
    _resource: Option<Box<sys::NV_ENC_INPUT_RESOURCE_D3D12>>,
    /// The decoder must not write to the texture before.
    _lease: Option<Lease>,
}

// SAFETY: the raw pointers inside belong to the encoder that holds this value.
unsafe impl Send for Submitted {}

/// An output buffer waiting for its packet.
struct Waiting {
    slot: OutputSlot,
    number: u64,
    stream: Arc<StreamDesc<Video>>,
}

/// H.264 encoder on an NVIDIA GPU.
///
/// Packets are complete access units in Annex B framing, as from the software
/// encoder. [wmedia_core::Encoder::receive] never blocks. Use [Self::wait] or
/// a waker to sleep until a packet is ready.
pub struct Encoder {
    // Dropped first, while the device is alive.
    handle: Handle,
    device: Device,
    capabilities: Capabilities,
    config: H264Config,
    size: Video,
    interval: TimeBase,
    stream: Arc<StreamDesc<Video>>,
    /// The next accepted picture starts a new sequence.
    force_idr: bool,
    free: Vec<OutputSlot>,
    waiting: VecDeque<Waiting>,
    submitted: BTreeMap<u64, Submitted>,
    hosts: Vec<HostBuffer>,
    textures: Textures,
    decode_times: VecDeque<i64>,
    last_pts: Option<i64>,
    /// Pictures given to the driver since the encoder was created.
    count: u64,
    /// Pictures of earlier sequences, before the last reset.
    base: u64,
    /// Pictures that the driver certainly codes without more input.
    ready: u64,
    finish: Event,
    finishing: bool,
    fence: Option<ID3D12Fence>,
    fence_value: u64,
    listener: Arc<Listener>,
    report: Option<Report>,
}

impl Nvenc {
    /// Start encoding. `interval` is the duration of one picture in seconds
    /// and `time_base` the unit of packet timestamps.
    pub fn encoder(
        self,
        config: H264Config,
        size: Video,
        interval: TimeBase,
        time_base: TimeBase,
    ) -> Result<Encoder, Error> {
        let Self {
            handle,
            device,
            capabilities,
        } = self;
        let direct3d12 = matches!(device, Device::D3d12(_));
        config.check(&capabilities, direct3d12)?;
        check_size(&config, &capabilities, size)?;
        let mut raw_config = config.write(handle.api);
        let mut params = initialize(&handle, &config, size, interval, direct3d12);
        params.encodeConfig = &mut *raw_config;
        call!(handle, nvEncInitializeEncoder, &mut params).map_err(refused)?;
        let stream = describe(&handle, size, time_base)?;
        let largest = config.max_size.unwrap_or(size);
        let output_bytes = (0..config.input.planes())
            .filter_map(|i| config.input.shape(largest, i))
            .map(|(bytes, rows)| bytes * rows)
            .sum::<usize>()
            // Lossless noise can exceed the source size. NVIDIA recommends twice the input.
            .saturating_mul(2)
            .max(1 << 16)
            .next_multiple_of(4096);
        let finish = Event::new()?;
        let fence = fence(&device)?;
        let mut encoder = Encoder {
            handle,
            device,
            capabilities,
            config,
            size,
            interval,
            stream,
            force_idr: false,
            free: Vec::new(),
            waiting: VecDeque::new(),
            submitted: BTreeMap::new(),
            hosts: Vec::new(),
            textures: Textures::default(),
            decode_times: VecDeque::new(),
            last_pts: None,
            count: 0,
            base: 0,
            ready: 0,
            finish,
            finishing: false,
            fence,
            fence_value: 0,
            listener: Arc::default(),
            report: None,
        };
        if !direct3d12 {
            with_event(&encoder.handle, &encoder.finish, |handle, params| {
                call!(handle, nvEncRegisterAsyncEvent, params)
            })?;
        }
        for _ in 0..encoder.capacity() {
            let slot = OutputSlot::new(&encoder.handle, &encoder.device, output_bytes)?;
            encoder.free.push(slot);
        }
        Ok(encoder)
    }
}

/// The driver's answer to a combination that passed the tables.
fn refused(error: Error) -> Error {
    match error {
        Error::Driver { status, .. } if status.0 == sys::NV_ENC_ERR_OUT_OF_MEMORY => {
            Error::SessionLimit
        }
        other => other,
    }
}

fn dimensions(size: Video) -> (u32, u32) {
    (size.width.get(), size.height.get())
}

fn check_size(config: &H264Config, caps: &Capabilities, size: Video) -> Result<(), Error> {
    let (width, height) = dimensions(size);
    let invalid = |reason| {
        Err(Error::Invalid {
            setting: "picture size",
            reason,
        })
    };
    if width < caps.min_width || height < caps.min_height {
        return invalid("smaller than the GPU supports");
    }
    let (max_width, max_height) = dimensions(config.max_size.unwrap_or(size));
    if max_width > caps.max_width || max_height > caps.max_height {
        return invalid("larger than the GPU supports");
    }
    if width > max_width || height > max_height {
        return invalid("larger than the maximum size of the settings");
    }
    let odd = match config.coding.chroma {
        Chroma::Yuv420 => (width | height) & 1,
        Chroma::Yuv422 => width & 1,
        Chroma::Yuv444 => 0,
    };
    if odd != 0 {
        return invalid("must be even with subsampled chroma");
    }
    Ok(())
}

fn initialize(
    handle: &Handle,
    config: &H264Config,
    size: Video,
    interval: TimeBase,
    direct3d12: bool,
) -> sys::NV_ENC_INITIALIZE_PARAMS {
    let (width, height) = dimensions(size);
    let (dar_width, dar_height) = config.display_aspect.unwrap_or((width, height));
    // Direct3D 12 sessions require a maximum.
    let (max_width, max_height) = dimensions(config.max_size.unwrap_or(size));
    let (seconds, pictures) = interval.ratio();
    let mut raw = sys::NV_ENC_INITIALIZE_PARAMS {
        version: sys::NV_ENC_INITIALIZE_PARAMS_VER.of(handle.api),
        encodeGUID: sys::NV_ENC_CODEC_H264_GUID,
        presetGUID: config.preset().guid(),
        encodeWidth: width,
        encodeHeight: height,
        darWidth: dar_width,
        darHeight: dar_height,
        frameRateNum: pictures,
        frameRateDen: seconds,
        // Direct3D 12 sessions report completion through a fence.
        enableEncodeAsync: (!direct3d12).into(),
        enablePTD: (!config.structure.manual_types).into(),
        maxEncodeWidth: max_width,
        maxEncodeHeight: max_height,
        tuningInfo: config.tuning().raw(),
        bufferFormat: if direct3d12 { config.raw_input() } else { 0 },
        outputStatsLevel: config.statistics.raw(),
        ..Default::default()
    };
    raw.set_enableWeightedPrediction(config.structure.weighted_prediction.into());
    raw.set_enableUniDirectionalB(config.structure.unidirectional_b.into());
    raw.set_enableOutputStats((config.statistics != Statistics::Off).into());
    if let Some(counts) = config.motion_hints {
        raw.set_enableExternalMEHints(1);
        raw.maxMEHintCountsPerBlock = counts.map(|c| c.raw());
    }
    raw
}

/// Ask the driver for the parameter sets of the current settings.
fn describe(
    handle: &Handle,
    size: Video,
    time_base: TimeBase,
) -> Result<Arc<StreamDesc<Video>>, Error> {
    let mut data = vec![0u8; 4096];
    let mut length = 0;
    let mut raw = sys::NV_ENC_SEQUENCE_PARAM_PAYLOAD {
        version: sys::NV_ENC_SEQUENCE_PARAM_PAYLOAD_VER.of(handle.api),
        inBufferSize: data.len() as u32,
        spsppsBuffer: data.as_mut_ptr().cast(),
        outSPSPPSPayloadSize: &mut length,
        ..Default::default()
    };
    call!(handle, nvEncGetSequenceParams, &mut raw)?;
    data.truncate(length as usize);
    Ok(Arc::new(StreamDesc {
        media: size,
        codec: CodecParameters {
            codec: H264::ID,
            framing: FramingId("h264/annex-b"),
            init_data: Bytes::from(data),
        },
        time_base,
    }))
}

impl Encoder {
    /// Interface version of this session.
    pub fn api(&self) -> ApiVersion {
        self.handle.api
    }

    /// Settings in use.
    pub fn config(&self) -> &H264Config {
        &self.config
    }

    /// What the driver reported about the last packet from
    /// [wmedia_core::Encoder::receive].
    pub fn report(&self) -> Option<&Report> {
        self.report.as_ref()
    }

    /// Number that the next picture gets. Compare with [Report::picture].
    pub fn next_picture(&self) -> u64 {
        self.count
    }

    /// Whether the encoder still reads this texture.
    pub fn uses(&self, texture: &Texture) -> bool {
        self.textures.uses(texture)
    }

    /// Code the next accepted picture as an IDR picture. A rejected one
    /// leaves the request in place.
    pub fn request_idr(&mut self) {
        self.force_idr = true;
    }

    /// Change the target bitrate from the next accepted picture on. The VBV
    /// size and the maximum bitrate stay. A target above the maximum is an
    /// error. Use [Self::reconfigure] to change both.
    pub fn set_bitrate(&mut self, bitrate: u32) -> Result<(), Error> {
        if self.config.rate.mode == RateMode::ConstantQp {
            return Err(Error::Invalid {
                setting: "bitrate",
                reason: "needs variable or constant bitrate",
            });
        }
        let mut config = self.config.clone();
        config.rate.bitrate = bitrate;
        self.reconfigure(config, self.size, self.interval, false)
    }

    /// Change settings, picture size or frame rate from the next picture on.
    /// `restart` also forgets the rate control history and starts with an IDR
    /// picture. The driver refuses changes that need a new encoder, and the
    /// old settings stay in use then.
    pub fn reconfigure(
        &mut self,
        config: H264Config,
        size: Video,
        interval: TimeBase,
        restart: bool,
    ) -> Result<(), Error> {
        let (old, new) = (&self.config, &config);
        let (a, b) = (&old.structure, &new.structure);
        for (setting, changed) in [
            ("preset", old.preset() != new.preset()),
            ("tuning", old.tuning() != new.tuning()),
            ("input format", old.input != new.input),
            ("plane order", old.plane_order != new.plane_order),
            ("maximum size", old.max_size != new.max_size),
            ("queue", old.queue != new.queue),
            ("statistics", old.statistics != new.statistics),
            ("motion hints", old.motion_hints != new.motion_hints),
            ("lookahead", old.rate.lookahead != new.rate.lookahead),
            (
                "distance of P pictures",
                a.anchor_distance != b.anchor_distance,
            ),
            ("B reference mode", a.b_reference != b.b_reference),
            ("picture type decision", a.manual_types != b.manual_types),
        ] {
            if changed {
                return Err(Error::Invalid {
                    setting,
                    reason: "cannot change while encoding",
                });
            }
        }
        let resized = size != self.size;
        if resized && config.max_size.is_none() {
            return Err(Error::Invalid {
                setting: "picture size",
                reason: "changes need a maximum size in the settings",
            });
        }
        let caps = &self.capabilities;
        let modes = (old.rate.mode, new.rate.mode);
        for (setting, allowed) in [
            (
                "changing the bitrate",
                caps.change_bitrate
                    || (old.rate.bitrate, old.rate.max_bitrate)
                        == (new.rate.bitrate, new.rate.max_bitrate),
            ),
            (
                "changing the rate control mode",
                caps.change_rate_mode
                    || modes.0 == modes.1
                    || (modes.1 == RateMode::ConstantQp && caps.change_to_constant_qp),
            ),
        ] {
            if !allowed {
                return Err(Error::Unsupported { setting });
            }
        }
        let direct3d12 = self.fence.is_some();
        config.check(caps, direct3d12)?;
        check_size(&config, caps, size)?;
        let mut raw_config = config.write(self.handle.api);
        let mut raw = sys::NV_ENC_RECONFIGURE_PARAMS {
            version: sys::NV_ENC_RECONFIGURE_PARAMS_VER.of(self.handle.api),
            reInitEncodeParams: initialize(&self.handle, &config, size, interval, direct3d12),
            ..Default::default()
        };
        raw.reInitEncodeParams.encodeConfig = &mut *raw_config;
        raw.set_resetEncoder(restart.into());
        raw.set_forceIDR((restart || resized).into());
        call!(self.handle, nvEncReconfigureEncoder, &mut raw)?;
        self.config = config;
        self.size = size;
        self.interval = interval;
        let stream = describe(&self.handle, size, self.stream.time_base)?;
        if stream != self.stream {
            self.stream = stream;
        }
        if resized {
            self.textures.trim(&self.handle, 0);
        }
        Ok(())
    }

    /// Stop predicting from a picture that the receiver has lost, and from
    /// everything predicted from it. `picture` counts submissions from zero.
    pub fn invalidate_reference(&mut self, picture: u64) -> Result<(), Error> {
        if !self.capabilities.reference_invalidation {
            return Err(Error::Unsupported {
                setting: "reference invalidation",
            });
        }
        if picture >= self.count {
            return Err(Error::Invalid {
                setting: "reference invalidation",
                reason: "the picture was not submitted yet",
            });
        }
        call!(self.handle, nvEncInvalidateRefFrames, picture)
    }

    fn capacity(&self) -> usize {
        (self.config.delay() + self.config.queue) as usize
    }

    fn dimensions(&self) -> (u32, u32) {
        dimensions(self.size)
    }

    fn blocks(&self) -> (usize, usize) {
        let (width, height) = self.dimensions();
        (width.div_ceil(16) as usize, height.div_ceil(16) as usize)
    }

    /// Whether the oldest packet arrives without more input.
    fn expected(&self) -> bool {
        self.waiting
            .front()
            .is_some_and(|w| self.finishing || w.number < self.ready)
    }

    /// Check everything the driver reads through pointers or would ignore.
    fn check(&self, picture: &Picture) -> Result<Option<i64>, Error> {
        let invalid = |setting, reason| Err(Error::Invalid { setting, reason });
        let options = &picture.options;
        options.check(self.handle.api)?;
        let (columns, rows) = self.blocks();
        let c = &self.config;
        if let Some(map) = &options.qp_map {
            if c.rate.qp_map == QpMap::Disabled {
                return invalid("QP map", "is disabled in the settings");
            }
            if map.len() != columns * rows {
                return invalid("QP map", "needs one value per 16×16 block");
            }
            if c.rate.qp_map == QpMap::Emphasis && map.iter().any(|n| !(0..=5).contains(n)) {
                return invalid("QP map", "emphasis levels are from 0 to 5");
            }
        }
        if let Some(motion) = &options.motion_hints {
            let Some(limits) = c.motion_hints else {
                return invalid("motion hints", "are disabled in the settings");
            };
            let within = motion.counts.iter().zip(&limits).all(|(n, max)| {
                n.fields()
                    .into_iter()
                    .zip(max.fields())
                    .all(|(n, max)| n <= max)
            });
            if !within {
                return invalid("motion hints", "exceed the counts in the settings");
            }
            let each: usize = motion.counts.iter().map(|n| n.total()).sum();
            if motion.hints.len() != each * columns * rows {
                return invalid("motion hints", "do not match the counts per block");
            }
            if !motion.hints.iter().all(|h| h.valid()) {
                return invalid("motion hints", "contain a value outside its range");
            }
        }
        let idr = self.force_idr || options.manual.is_some_and(|m| m.kind == PictureKind::Idr);
        if options.parameter_sets && !idr {
            return invalid(
                "parameter sets",
                "are only written before a requested IDR picture",
            );
        }
        if options.slices.is_some() && !self.capabilities.dynamic_slices {
            return Err(Error::Unsupported {
                setting: "changing the size of slices",
            });
        }
        if options.sei.iter().any(|s| s.cut_off()) {
            return invalid(
                "SEI message",
                "has more zero bytes than the driver can escape",
            );
        }
        let long = c.structure.long_term.map_or(0, |l| l.frames);
        if options.mark_long_term.is_some_and(|index| index >= long) {
            return invalid("long-term reference", "exceeds the number in the settings");
        }
        if options
            .use_long_term
            .is_some_and(|mask| long == 0 || mask == 0 || (long < 32 && mask >> long != 0))
        {
            return invalid("long-term references", "are not in the settings");
        }
        if options.constrained && !c.coding.constrained_encoding {
            return invalid("constrained picture", "is disabled in the settings");
        }
        if options.intra_refresh.is_some() {
            if !self.capabilities.intra_refresh {
                return Err(Error::Unsupported {
                    setting: "intra refresh",
                });
            }
            if c.structure.anchor_distance > 1 {
                return invalid("intra refresh", "not with B pictures");
            }
        }
        if options
            .slices
            .is_some_and(|s| s.raw().0 != c.coding.slices.raw().0)
        {
            return invalid("slices", "the kind of division cannot change");
        }
        if !options.intra_slices.is_empty() {
            let Slices::Count(count) = options.slices.unwrap_or(c.coding.slices) else {
                return invalid("intra slices", "need a fixed number of slices");
            };
            if options.intra_slices.iter().any(|&n| n >= count) {
                return invalid("intra slices", "exceed the number of slices");
            }
        }
        if let Some(code) = &options.time_code {
            if !c.headers.time_code {
                return invalid("time code", "is disabled in the settings");
            }
            if !code.clocks.iter().all(|c| c.valid()) {
                return invalid("time code", "contains a value outside its range");
            }
        }
        match (c.structure.manual_types, options.manual) {
            (true, None) => return invalid("picture type", "is missing"),
            (false, Some(_)) => return invalid("picture type", "is chosen by the driver"),
            (true, Some(_)) if options.force_intra => {
                return invalid("forced intra picture", "conflicts with the given type");
            }
            (true, Some(m)) if self.force_idr && m.kind != PictureKind::Idr => {
                return invalid("picture type", "must be IDR after a request for one");
            }
            _ => {}
        }
        let pts = match picture.pts {
            None => None,
            Some(t) => match t.rescale(self.stream.time_base, Rounding::Nearest) {
                Some(t) => Some(t.ticks),
                None => return invalid("presentation time", "does not fit the time base"),
            },
        };
        if self.config.reorder() > 0 {
            if pts.is_none() {
                return invalid("presentation time", "is required with B pictures");
            }
            if pts <= self.last_pts {
                return invalid("presentation time", "must increase with B pictures");
            }
        }
        Ok(pts)
    }

    fn matches(&self, image: &Image) -> bool {
        let (size, format) = (self.dimensions(), self.config.input);
        let takes = |found| textures(self.device.interface()).any(|t| t == (format, found));
        match image {
            Image::Frame(frame) => {
                matches!(self.device, Device::D3d11(_))
                    && (frame.format(), frame.size()) == (format, self.size)
            }
            Image::Texture(texture) => texture.size(&self.device, takes) == Some(size),
            // Decoders round the size of their textures up.
            Image::Decoded(frame) => {
                let whole = frame.texture.size(&self.device, takes);
                (frame.size, frame.crop) == (self.size, [0, 0])
                    && whole.is_some_and(|whole| whole.0 >= size.0 && whole.1 >= size.1)
            }
        }
    }

    fn prepare(
        &mut self,
        image: &Image,
        raw: &mut sys::NV_ENC_PIC_PARAMS,
    ) -> Result<(Input, Option<Box<sys::NV_ENC_INPUT_RESOURCE_D3D12>>), Error> {
        let (size, format) = (self.dimensions(), self.config.input);
        let raw_format = self.config.raw_input();
        let keep = self.capacity() * 2;
        let texture = match image {
            Image::Frame(frame) => {
                let buffer = loop {
                    match self.hosts.pop() {
                        Some(buffer) if buffer.size == size => break buffer,
                        Some(buffer) => buffer.destroy(&self.handle),
                        None => break HostBuffer::new(&self.handle, size, raw_format)?,
                    }
                };
                return match buffer.fill(&self.handle, frame) {
                    Ok(pitch) => {
                        raw.inputBuffer = buffer.raw;
                        raw.inputPitch = pitch;
                        Ok((Input::Host(buffer), None))
                    }
                    Err(error) => {
                        buffer.destroy(&self.handle);
                        Err(error)
                    }
                };
            }
            Image::Texture(texture) => texture,
            Image::Decoded(frame) => &frame.texture,
        };
        let (key, mapped) = self
            .textures
            .acquire(&self.handle, texture, size, format, keep)?;
        raw.inputBuffer = mapped;
        let resource = if let Texture::D3d12 { fence, value, .. } = texture {
            let mut resource = Box::new(sys::NV_ENC_INPUT_RESOURCE_D3D12 {
                version: sys::NV_ENC_INPUT_RESOURCE_D3D12_VER.of(self.handle.api),
                pInputBuffer: mapped,
                ..Default::default()
            });
            let point = &mut resource.inputFencePoint;
            point.version = sys::NV_ENC_FENCE_POINT_D3D12_VER.of(self.handle.api);
            point.pFence = fence.as_raw();
            point.waitValue = *value;
            point.set_bWait(1);
            raw.inputBuffer = std::ptr::from_mut(&mut *resource).cast();
            Some(resource)
        } else {
            None
        };
        Ok((Input::Texture(key), resource))
    }

    fn release(&mut self, input: Option<Input>) {
        match input {
            Some(Input::Host(buffer)) => self.hosts.push(buffer),
            Some(Input::Texture(key)) => self.textures.release(&self.handle, key),
            None => {}
        }
    }

    /// Attach an output buffer to the picture and submit it.
    fn submit(
        &mut self,
        slot: &mut OutputSlot,
        raw: &mut sys::NV_ENC_PIC_PARAMS,
    ) -> Result<bool, Status> {
        raw.outputBitstream = slot.raw();
        raw.completionEvent = match &mut slot.target {
            Target::Driver(_) => slot.event.raw().0,
            Target::D3d12 { output, .. } => {
                if let Some(fence) = &self.fence {
                    let point = &mut output.outputFencePoint;
                    point.pFence = fence.as_raw();
                    point.signalValue = self.fence_value + 1;
                    point.set_bSignal(1);
                    // SAFETY: the fence and the event are live.
                    let watch = unsafe {
                        fence.SetEventOnCompletion(self.fence_value + 1, slot.event.raw())
                    };
                    if watch.is_err() {
                        return Err(Status(sys::NV_ENC_ERR_DEVICE_NOT_EXIST));
                    }
                }
                std::ptr::null_mut()
            }
        };
        let Some(encode) = self.handle.table.nvEncEncodePicture else {
            return Err(Status(sys::NV_ENC_ERR_UNIMPLEMENTED));
        };
        // SAFETY: the session is initialized. All pointers in the parameters
        // refer to memory that lives until the packet arrives.
        let status = unsafe { encode(self.handle.encoder, raw) };
        match status {
            sys::NV_ENC_SUCCESS => Ok(true),
            sys::NV_ENC_ERR_NEED_MORE_INPUT => Ok(false),
            _ => Err(Status(status)),
        }
    }

    fn failure(&self, call: &'static str, status: Status) -> Error {
        if status.0 == sys::NV_ENC_ERR_DEVICE_NOT_EXIST || self.device.lost() {
            return Error::Device(d3d::Error::Lost);
        }
        status.error(call, self.handle.detail())
    }

    /// Decode timestamps are the presentation timestamps in order, delayed by
    /// the reordering depth. The first ones lie before the first picture.
    fn schedule(&mut self, pts: i64) {
        let depth = i64::from(self.config.reorder());
        if self.last_pts.is_none() {
            for n in (1..=depth).rev() {
                let step = self
                    .interval
                    .rescale(n, self.stream.time_base, Rounding::Ceil)
                    .unwrap_or(n);
                self.decode_times.push_back(pts.saturating_sub(step));
            }
        }
        self.decode_times.push_back(pts);
        self.last_pts = Some(pts);
    }

    /// Submit a picture. Fails without an error when there is no room.
    fn accept(
        &mut self,
        image: &Image,
        mut raw: Box<sys::NV_ENC_PIC_PARAMS>,
        payload: Payload,
        pts: Option<i64>,
        duration: Option<u64>,
    ) -> Result<(), Option<Error>> {
        let Some(mut slot) = self.free.pop() else {
            return Err(None);
        };
        let prepared = slot
            .event
            .reset()
            .map_err(Error::from)
            .and_then(|()| self.prepare(image, &mut raw));
        let (input, resource) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                self.free.push(slot);
                let lost = self.device.lost();
                return Err(Some(if lost {
                    Error::Device(d3d::Error::Lost)
                } else {
                    error
                }));
            }
        };
        match self.submit(&mut slot, &mut raw) {
            Err(status) => {
                let error = self.failure("nvEncEncodePicture", status);
                self.release(Some(input));
                self.free.push(slot);
                let busy = status.0 == sys::NV_ENC_ERR_ENCODER_BUSY;
                Err((!busy).then_some(error))
            }
            Ok(coded) => {
                self.fence_value += u64::from(self.fence.is_some());
                self.submitted.insert(
                    self.count,
                    Submitted {
                        input: Some(input),
                        pts,
                        duration,
                        _payload: payload,
                        _resource: resource,
                        _lease: match image {
                            Image::Decoded(frame) => Some(frame.lease.clone()),
                            _ => None,
                        },
                    },
                );
                self.waiting.push_back(Waiting {
                    slot,
                    number: self.count,
                    stream: Arc::clone(&self.stream),
                });
                self.count += 1;
                if coded {
                    let held = u64::from(self.config.held());
                    self.ready = self.ready.max(self.count.saturating_sub(held));
                }
                if self.config.reorder() > 0
                    && let Some(pts) = pts
                {
                    self.schedule(pts);
                }
                Ok(())
            }
        }
    }

    /// Read a finished packet and recycle its buffers.
    fn collect(&mut self, mut waiting: Waiting) -> Result<Packet<Video>, Error> {
        let (columns, rows) = self.blocks();
        let entries = match self.config.statistics {
            Statistics::Off => 0,
            Statistics::Blocks => columns * rows,
            Statistics::Rows => rows,
        };
        // Blocks and rows have the same layout.
        let mut areas = vec![
            sys::NV_ENC_OUTPUT_STATS_BLOCK {
                version: sys::NV_ENC_OUTPUT_STATS_BLOCK_VER.of(self.handle.api),
                ..Default::default()
            };
            entries
        ];
        let mut raw = Box::new(sys::NV_ENC_LOCK_BITSTREAM {
            version: sys::NV_ENC_LOCK_BITSTREAM_VER.of(self.handle.api),
            outputBitstream: waiting.slot.raw(),
            ..Default::default()
        });
        raw.set_getRCStats(self.config.motion_statistics.into());
        if entries > 0 {
            raw.outputStatsPtr = areas.as_mut_ptr().cast();
            raw.outputStatsPtrSize = std::mem::size_of_val(&areas[..]) as u32;
        }
        let locked = call!(self.handle, nvEncLockBitstream, &mut *raw);
        let data = locked.and_then(|()| {
            let data = if raw.bitstreamBufferPtr.is_null() {
                Bytes::new()
            } else {
                // SAFETY: the driver returned a locked buffer of this size.
                Bytes::copy_from_slice(unsafe {
                    std::slice::from_raw_parts(
                        raw.bitstreamBufferPtr.cast::<u8>(),
                        raw.bitstreamSizeInBytes as usize,
                    )
                })
            };
            call!(self.handle, nvEncUnlockBitstream, waiting.slot.raw())?;
            Ok(data)
        });
        self.free.push(waiting.slot);
        let data = match data {
            Ok(data) => data,
            Err(_) if self.device.lost() => return Err(Error::Device(d3d::Error::Lost)),
            Err(error) => return Err(error),
        };
        // The packet can belong to another picture than its buffer, because B
        // pictures are coded after their successor.
        let number = raw.outputTimeStamp;
        let picture = self.submitted.remove(&number);
        let (mut pts, mut duration) = (None, None);
        if let Some(mut picture) = picture {
            (pts, duration) = (picture.pts, picture.duration);
            let input = picture.input.take();
            self.release(input);
        }
        let dts = if self.config.structure.manual_types && raw.pictureType == sys::NV_ENC_PIC_TYPE_B
        {
            None
        } else if self.config.reorder() > 0 {
            self.decode_times.pop_front()
        } else {
            pts
        };
        let kind = PictureKind::read(raw.pictureType).unwrap_or(PictureKind::Unknown);
        self.report = Some(Report {
            picture: number,
            kind,
            average_qp: raw.frameAvgQP,
            satd: raw.frameSatd,
            long_term: (raw.ltrFrame() != 0).then_some(raw.ltrFrameIdx),
            long_term_used: raw.ltrFrameBitmap,
            temporal_layer: raw.temporalId,
            display: raw.frameIdxDisplay,
            intra_blocks: raw.intraMBCount,
            inter_blocks: raw.interMBCount,
            average_motion: (raw.averageMVX, raw.averageMVY),
            statistics: areas
                .iter()
                .map(|a| AreaStatistics {
                    qp: a.QP,
                    bits: a.bitcount,
                    satd: a.satdCost,
                })
                .collect(),
        });
        Ok(Packet {
            stream: waiting.stream,
            data,
            timing: PacketTiming { pts, dts, duration },
            flags: PacketFlags {
                random_access: kind == PictureKind::Idr,
            },
        })
    }

    /// Finish and throw away everything that was submitted.
    fn drain(&mut self) -> Result<(), Error> {
        if self.waiting.is_empty() {
            return Ok(());
        }
        wmedia_core::Session::finish(self)?;
        let end = Instant::now() + DRAIN;
        while let Some(waiting) = self.waiting.front() {
            if !waiting
                .slot
                .event
                .wait(end.saturating_duration_since(Instant::now()))
            {
                return Err(if self.device.lost() {
                    Error::Device(d3d::Error::Lost)
                } else {
                    self.failure("draining", Status(sys::NV_ENC_ERR_ENCODER_BUSY))
                });
            }
            if let Some(waiting) = self.waiting.pop_front() {
                self.collect(waiting)?;
            }
        }
        Ok(())
    }
}

impl Session for Encoder {
    type Error = Error;

    fn finish(&mut self) -> Result<(), Error> {
        if self.finishing {
            return Ok(());
        }
        if self.count > self.base {
            self.finish.reset()?;
            let mut raw = Box::new(sys::NV_ENC_PIC_PARAMS {
                version: sys::NV_ENC_PIC_PARAMS_VER.of(self.handle.api),
                encodePicFlags: sys::NV_ENC_PIC_FLAG_EOS,
                ..Default::default()
            });
            if self.fence.is_none() {
                raw.completionEvent = self.finish.raw().0;
            }
            call!(self.handle, nvEncEncodePicture, &mut *raw)?;
        }
        self.finishing = true;
        self.arm()
    }

    fn reset(&mut self) -> Result<(), Error> {
        self.drain()?;
        self.report = None;
        self.decode_times.clear();
        self.last_pts = None;
        if self.count > self.base {
            let config = self.config.clone();
            self.reconfigure(config, self.size, self.interval, true)?;
        }
        self.base = self.count;
        self.finishing = false;
        self.force_idr = false;
        Ok(())
    }

    fn set_waker(&mut self, waker: &Waker) {
        self.listener.set(waker);
        // A failure here appears again in receive.
        let _ = self.arm();
    }

    fn wait(&self, limit: Duration) -> bool {
        self.expected()
            && self
                .waiting
                .front()
                .is_some_and(|w| w.slot.event.wait(limit))
    }
}

impl Encoder {
    /// Watch the oldest packet if someone listens.
    fn arm(&mut self) -> Result<(), Error> {
        if !self.listener.is_set() || !self.expected() {
            return Ok(());
        }
        match self.waiting.front_mut() {
            Some(waiting) => Ok(waiting.slot.event.notify(&self.listener)?),
            None => Ok(()),
        }
    }
}

impl wmedia_core::Encoder for Encoder {
    type Input = Picture;
    type Media = Video;

    fn stream(&self) -> &Arc<StreamDesc<Video>> {
        &self.stream
    }

    fn send(&mut self, picture: Picture) -> Result<(), SubmitError<Picture, Error>> {
        if self.finishing {
            return Err(SubmitError::Finished(picture));
        }
        if self.free.is_empty() {
            return Err(SubmitError::Full(picture));
        }
        if !self.matches(&picture.image) {
            return Err(SubmitError::Unsupported(picture));
        }
        let pts = match self.check(&picture) {
            Ok(pts) => pts,
            Err(error) => return Err(SubmitError::Failed(picture, error)),
        };
        let (width, height) = self.dimensions();
        let mut raw = Box::new(sys::NV_ENC_PIC_PARAMS {
            version: sys::NV_ENC_PIC_PARAMS_VER.of(self.handle.api),
            inputWidth: width,
            inputHeight: height,
            inputPitch: width,
            frameIdx: (self.count - self.base) as u32,
            inputTimeStamp: self.count,
            inputDuration: 1,
            bufferFmt: self.config.raw_input(),
            pictureStruct: sys::NV_ENC_PIC_STRUCT_FRAME,
            ..Default::default()
        });
        // SAFETY: the union is zeroed, and all bit patterns are valid.
        let h = unsafe { &mut raw.codecPicParams.h264PicParams };
        (h.sliceMode, h.sliceModeData) = self.config.coding.slices.raw();
        let options = picture.options.clone();
        let payload = Payload::apply(options, self.force_idr, &mut raw);
        let Picture {
            image,
            pts: time,
            duration,
            options,
        } = picture;
        self.accept(&image, raw, payload, pts, duration)
            .map(|()| self.force_idr = false)
            .map_err(|error| {
                let picture = Picture {
                    image,
                    pts: time,
                    duration,
                    options,
                };
                match error {
                    Some(error) => SubmitError::Failed(picture, error),
                    None => SubmitError::Full(picture),
                }
            })
    }

    fn receive(&mut self) -> Result<Output<Packet<Video>>, Error> {
        let Some(front) = self.waiting.front() else {
            return Ok(if self.finishing {
                Output::End
            } else {
                Output::NeedInput
            });
        };
        if !front.slot.event.wait(Duration::ZERO) {
            if !self.expected() {
                return Ok(Output::NeedInput);
            }
            if self.device.lost() {
                return Err(Error::Device(d3d::Error::Lost));
            }
            self.arm()?;
            return Ok(Output::Pending);
        }
        match self.waiting.pop_front() {
            Some(waiting) => self.collect(waiting).map(Output::Ready),
            None => Ok(Output::NeedInput),
        }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // Buffers must not be freed while the GPU writes to them.
        let _ = self.drain();
        for (_, picture) in std::mem::take(&mut self.submitted) {
            if let Some(Input::Host(buffer)) = picture.input {
                self.hosts.push(buffer);
            }
        }
        self.textures.clear(&self.handle);
        for buffer in self.hosts.drain(..) {
            buffer.destroy(&self.handle);
        }
        for mut slot in self
            .free
            .drain(..)
            .chain(self.waiting.drain(..).map(|w| w.slot))
        {
            slot.destroy(&self.handle);
        }
        if self.fence.is_none() {
            let _ = with_event(&self.handle, &self.finish, |handle, params| {
                call!(handle, nvEncUnregisterAsyncEvent, params)
            });
        }
    }
}

impl Encoder {
    /// Visible size of the pictures.
    pub fn size(&self) -> Video {
        self.size
    }
}
