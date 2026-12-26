//! Submission of pictures through Direct3D 12.
use super::{
    Error, Layout, Request,
    surface::{Fence, Picture, Report as AnyReport, Slot, pixel_format},
};
use crate::d3d::{self, Event, Texture, failed};
use std::{ffi::c_void, mem::ManuallyDrop, sync::Arc, time::Duration};
use windows::{
    Win32::{
        Graphics::{
            Direct3D12::{
                D3D12_COMMAND_LIST_TYPE_VIDEO_DECODE, D3D12_COMMAND_QUEUE_DESC,
                D3D12_FENCE_FLAG_NONE, D3D12_HEAP_FLAG_NONE, D3D12_HEAP_PROPERTIES,
                D3D12_HEAP_TYPE_DEFAULT, D3D12_HEAP_TYPE_READBACK, D3D12_HEAP_TYPE_UPLOAD,
                D3D12_QUERY_HEAP_DESC, D3D12_QUERY_HEAP_TYPE_VIDEO_DECODE_STATISTICS,
                D3D12_QUERY_TYPE_VIDEO_DECODE_STATISTICS, D3D12_RANGE, D3D12_RESOURCE_BARRIER,
                D3D12_RESOURCE_BARRIER_0, D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                D3D12_RESOURCE_BARRIER_TYPE_TRANSITION, D3D12_RESOURCE_DESC,
                D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS,
                D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_RESOURCE_STATE_VIDEO_DECODE_READ,
                D3D12_RESOURCE_STATE_VIDEO_DECODE_WRITE, D3D12_RESOURCE_STATES,
                D3D12_RESOURCE_TRANSITION_BARRIER, ID3D12CommandAllocator, ID3D12CommandList,
                ID3D12CommandQueue, ID3D12Device, ID3D12Fence, ID3D12QueryHeap, ID3D12Resource,
            },
            Dxgi::Common::{
                DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709, DXGI_FORMAT, DXGI_RATIONAL,
                DXGI_SAMPLE_DESC,
            },
        },
        Media::MediaFoundation::{
            D3D12_BITSTREAM_ENCRYPTION_TYPE_NONE, D3D12_FEATURE_DATA_VIDEO_DECODE_SUPPORT,
            D3D12_FEATURE_VIDEO_DECODE_SUPPORT, D3D12_QUERY_DATA_VIDEO_DECODE_STATISTICS,
            D3D12_VIDEO_DECODE_ARGUMENT_TYPE_INVERSE_QUANTIZATION_MATRIX,
            D3D12_VIDEO_DECODE_ARGUMENT_TYPE_PICTURE_PARAMETERS,
            D3D12_VIDEO_DECODE_ARGUMENT_TYPE_SLICE_CONTROL,
            D3D12_VIDEO_DECODE_COMPRESSED_BITSTREAM, D3D12_VIDEO_DECODE_CONFIGURATION,
            D3D12_VIDEO_DECODE_CONFIGURATION_FLAG_HEIGHT_ALIGNMENT_MULTIPLE_32_REQUIRED,
            D3D12_VIDEO_DECODE_CONFIGURATION_FLAG_REFERENCE_ONLY_ALLOCATIONS_REQUIRED,
            D3D12_VIDEO_DECODE_CONVERSION_ARGUMENTS, D3D12_VIDEO_DECODE_FRAME_ARGUMENT,
            D3D12_VIDEO_DECODE_INPUT_STREAM_ARGUMENTS, D3D12_VIDEO_DECODE_OUTPUT_STREAM_ARGUMENTS,
            D3D12_VIDEO_DECODE_REFERENCE_FRAMES, D3D12_VIDEO_DECODE_SUPPORT_FLAG_SUPPORTED,
            D3D12_VIDEO_DECODE_TIER_2, D3D12_VIDEO_DECODER_DESC, D3D12_VIDEO_DECODER_HEAP_DESC,
            D3D12_VIDEO_FRAME_CODED_INTERLACE_TYPE_NONE, ID3D12VideoDecodeCommandList,
            ID3D12VideoDecoder, ID3D12VideoDecoderHeap, ID3D12VideoDevice,
        },
    },
    core::{GUID, Interface as _},
};
use wmedia_core::Listener;

fn configuration(profile: GUID) -> D3D12_VIDEO_DECODE_CONFIGURATION {
    D3D12_VIDEO_DECODE_CONFIGURATION {
        DecodeProfile: profile,
        BitstreamEncryption: D3D12_BITSTREAM_ENCRYPTION_TYPE_NONE,
        InterlaceType: D3D12_VIDEO_FRAME_CODED_INTERLACE_TYPE_NONE,
    }
}

/// How the device decodes pictures of this kind, or none if it does not.
pub(crate) fn support(
    device: &ID3D12Device,
    profile: GUID,
    format: DXGI_FORMAT,
    [width, height]: [u32; 2],
) -> Result<Support, Error> {
    let video: ID3D12VideoDevice = device.cast().map_err(|_| Error::NoDecoder)?;
    let mut data = D3D12_FEATURE_DATA_VIDEO_DECODE_SUPPORT {
        Configuration: configuration(profile),
        Width: width,
        Height: height,
        DecodeFormat: format,
        FrameRate: DXGI_RATIONAL {
            Numerator: 60,
            Denominator: 1,
        },
        ..Default::default()
    };
    // SAFETY: the structure belongs to this feature and has its size.
    unsafe {
        video.CheckFeatureSupport(
            D3D12_FEATURE_VIDEO_DECODE_SUPPORT,
            std::ptr::from_mut(&mut data).cast(),
            size_of_val(&data) as u32,
        )
    }
    .map_err(failed("CheckFeatureSupport"))?;
    let flags = data.ConfigurationFlags;
    if data.SupportFlags.0 & D3D12_VIDEO_DECODE_SUPPORT_FLAG_SUPPORTED.0 == 0 {
        return Err(Error::NoDecoder);
    }
    if data.DecodeTier.0 < D3D12_VIDEO_DECODE_TIER_2.0
        || flags.contains(D3D12_VIDEO_DECODE_CONFIGURATION_FLAG_REFERENCE_ONLY_ALLOCATIONS_REQUIRED)
    {
        return Err(Error::NeedsCopy);
    }
    let tall = D3D12_VIDEO_DECODE_CONFIGURATION_FLAG_HEIGHT_ALIGNMENT_MULTIPLE_32_REQUIRED;
    Ok(Support {
        rows: if flags.contains(tall) { 32 } else { 16 },
    })
}

pub(crate) struct Support {
    // The height of the textures is a multiple of this.
    rows: u32,
}

// Reported for unknown numbers of macroblocks.
const UNKNOWN: u64 = u64::MAX;

/// Statistics of one picture in memory that the device writes.
#[derive(Clone)]
pub(crate) struct Report {
    buffer: Arc<Statistics>,
    index: usize,
}

impl Report {
    pub fn failed(&self) -> bool {
        // SAFETY: the buffer has an entry for each slot. The device has
        // written this one, and nobody else uses it before the slot is free.
        let data = unsafe { self.buffer.data.add(self.index).read_volatile() };
        data.Status != 0 || !matches!(data.NumMacroblocksAffected, 0 | UNKNOWN)
    }
}

struct Statistics {
    heap: ID3D12QueryHeap,
    buffer: ID3D12Resource,
    data: *const D3D12_QUERY_DATA_VIDEO_DECODE_STATISTICS,
}

// SAFETY: Direct3D objects are free-threaded, and the memory stays mapped as
// long as the buffer lives.
unsafe impl Send for Statistics {}
// SAFETY: as above.
unsafe impl Sync for Statistics {}

/// What the device uses while it decodes a picture.
struct Job {
    allocator: ID3D12CommandAllocator,
    event: Event,
    value: u64,
    bitstream: Option<Upload>,
    // Of the last picture, until it is complete.
    report: Option<Report>,
    // The last picture failed.
    failed: bool,
    // Command lists do not keep the objects that they refer to.
    _used: Option<(Arc<Stage>, Vec<ID3D12Resource>)>,
}

impl Job {
    fn new(allocator: ID3D12CommandAllocator) -> Result<Self, Error> {
        Ok(Self {
            allocator,
            event: Event::new()?,
            value: 0,
            bitstream: None,
            report: None,
            failed: false,
            _used: None,
        })
    }
}

struct Upload {
    buffer: ID3D12Resource,
    data: *mut u8,
    size: usize,
}

// SAFETY: as for Statistics. Only the engine writes to the memory.
unsafe impl Send for Upload {}
// SAFETY: as above.
unsafe impl Sync for Upload {}

/// Everything that depends on the size of the pictures.
struct Stage {
    profile: GUID,
    format: DXGI_FORMAT,
    size: [u32; 2],
    largest: Option<[u32; 2]>,
    decoder: ID3D12VideoDecoder,
    heap: ID3D12VideoDecoderHeap,
    // Only if the application wants to know about errors.
    statistics: Option<Arc<Statistics>>,
}

pub(crate) struct Engine {
    device: ID3D12Device,
    video: ID3D12VideoDevice,
    queue: ID3D12CommandQueue,
    list: ID3D12VideoDecodeCommandList,
    fence: ID3D12Fence,
    value: u64,
    jobs: Vec<Job>,
    // The last allocator that was replaced.
    retired: Option<ID3D12CommandAllocator>,
    detect_errors: bool,
    stage: Option<Arc<Stage>>,
    texture: D3D12_RESOURCE_DESC,
    // Two for each slot. The second one is for references without film grain.
    textures: Vec<Option<ID3D12Resource>>,
}

impl Engine {
    pub fn new(device: &ID3D12Device, detect_errors: bool) -> Result<Self, Error> {
        let kind = D3D12_COMMAND_LIST_TYPE_VIDEO_DECODE;
        let video: ID3D12VideoDevice = device.cast().map_err(|_| Error::NoDecoder)?;
        let desc = D3D12_COMMAND_QUEUE_DESC {
            Type: kind,
            ..Default::default()
        };
        // SAFETY: the device is live and all descriptions are complete.
        unsafe {
            let queue = device
                .CreateCommandQueue(&desc)
                .map_err(failed("CreateCommandQueue"))?;
            let allocator: ID3D12CommandAllocator = device
                .CreateCommandAllocator(kind)
                .map_err(failed("CreateCommandAllocator"))?;
            let list: ID3D12VideoDecodeCommandList = device
                .CreateCommandList(0, kind, &allocator, None)
                .map_err(failed("CreateCommandList"))?;
            list.Close().map_err(failed("Close"))?;
            let fence = device
                .CreateFence(0, D3D12_FENCE_FLAG_NONE)
                .map_err(failed("CreateFence"))?;
            Ok(Self {
                device: device.clone(),
                video,
                queue,
                list,
                fence,
                value: 0,
                // The list refers to the allocator until its first reset.
                jobs: vec![Job::new(allocator)?],
                retired: None,
                detect_errors,
                stage: None,
                texture: D3D12_RESOURCE_DESC::default(),
                textures: Vec::new(),
            })
        }
    }

    pub fn configure(&mut self, layout: Layout) -> Result<(), Error> {
        let Layout {
            profile,
            format,
            size,
            references,
            slots,
            largest,
        } = layout;
        let support = support(&self.device, profile, format, size)?;
        let height = size[1].next_multiple_of(support.rows);
        let config = configuration(profile);
        // Not all drivers allow references of another heap. The heap also has
        // the state that VP9 passes from picture to picture.
        let last = self.stage.as_ref().filter(|stage| {
            let same = stage.profile == profile && stage.format == format;
            largest.is_some() && same && stage.largest == largest
        });
        let (decoder, heap) = match last {
            Some(stage) => (stage.decoder.clone(), stage.heap.clone()),
            None => {
                let [width, height] = largest.unwrap_or([size[0], height]);
                // SAFETY: the device is live and all descriptions are complete.
                unsafe {
                    let decoder = self
                        .video
                        .CreateVideoDecoder(&D3D12_VIDEO_DECODER_DESC {
                            NodeMask: 0,
                            Configuration: config,
                        })
                        .map_err(failed("CreateVideoDecoder"))?;
                    let heap = self
                        .video
                        .CreateVideoDecoderHeap(&D3D12_VIDEO_DECODER_HEAP_DESC {
                            NodeMask: 0,
                            Configuration: config,
                            DecodeWidth: width,
                            DecodeHeight: height,
                            Format: format,
                            FrameRate: DXGI_RATIONAL::default(),
                            BitRate: 0,
                            MaxDecodePictureBufferCount: references as u32 + 1,
                        })
                        .map_err(failed("CreateVideoDecoderHeap"))?;
                    (decoder, heap)
                }
            }
        };
        let statistics = match self.detect_errors {
            true => Some(Arc::new(self.statistics(slots)?)),
            false => None,
        };
        self.stage = Some(Arc::new(Stage {
            profile,
            format,
            size,
            largest,
            decoder,
            heap,
            statistics,
        }));
        self.texture = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            // VP9 has pictures with odd sizes, but textures with chroma have not.
            Width: size[0].next_multiple_of(2).into(),
            Height: height,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            // The application reads pictures on its own queue while later ones
            // are predicted from them here.
            Flags: D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS,
            ..Default::default()
        };
        self.textures.clear();
        self.textures.resize(2 * slots, None);
        Ok(())
    }

    fn statistics(&self, slots: usize) -> Result<Statistics, Error> {
        let bytes = slots * size_of::<D3D12_QUERY_DATA_VIDEO_DECODE_STATISTICS>();
        let desc = D3D12_QUERY_HEAP_DESC {
            Type: D3D12_QUERY_HEAP_TYPE_VIDEO_DECODE_STATISTICS,
            Count: slots as u32,
            NodeMask: 0,
        };
        let mut heap = None;
        let mut data = std::ptr::null_mut();
        let buffer = d3d::buffer(
            &self.device,
            D3D12_HEAP_TYPE_READBACK,
            bytes as u64,
            D3D12_RESOURCE_STATE_COPY_DEST,
        )?;
        // SAFETY: the description is complete and the outputs are valid.
        unsafe {
            self.device
                .CreateQueryHeap(&desc, &mut heap)
                .map_err(failed("CreateQueryHeap"))?;
            buffer
                .Map(0, None, Some(&mut data))
                .map_err(failed("Map"))?;
        }
        Ok(Statistics {
            heap: heap.ok_or(d3d::Error::Lost)?,
            buffer,
            data: data.cast_const().cast(),
        })
    }

    /// A texture of a slot. It is created when it is needed first.
    fn target(&mut self, slot: usize, clean: bool) -> Result<ID3D12Resource, Error> {
        let at = 2 * slot + usize::from(clean);
        if let Some(Some(texture)) = self.textures.get(at) {
            return Ok(texture.clone());
        }
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        };
        let mut texture = None;
        // SAFETY: the descriptions are complete and the output is valid.
        unsafe {
            self.device.CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &self.texture,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut texture,
            )
        }
        .map_err(failed("CreateCommittedResource"))?;
        let texture: ID3D12Resource = texture.ok_or(d3d::Error::Lost)?;
        self.textures[at] = Some(texture.clone());
        Ok(texture)
    }

    fn texture(&self, texture: ID3D12Resource, value: u64) -> Texture {
        Texture::D3d12 {
            texture,
            fence: self.fence.clone(),
            value,
        }
    }

    /// A picture that was not decoded.
    pub fn empty(&mut self, slot: Slot) -> Result<Picture, Error> {
        let stage = self.stage.clone().ok_or(Error::NoDecoder)?;
        let texture = self.target(slot.index, false)?;
        Ok(self.picture(&stage, slot, texture, 0, 0, AnyReport::None))
    }

    fn picture(
        &self,
        stage: &Stage,
        slot: Slot,
        texture: ID3D12Resource,
        entry: u8,
        value: u64,
        report: AnyReport,
    ) -> Picture {
        Picture {
            texture: self.texture(texture, value),
            clean: None,
            format: pixel_format(self.texture.Format),
            size: stage.size,
            slot: Arc::new(slot),
            entry,
            fence: Fence::D3d12(self.fence.clone()),
            value,
            report,
            lost: false,
            missing: false,
            unknown: false,
            used: Vec::new(),
        }
    }

    pub fn decode(
        &mut self,
        slot: Slot,
        entry: u8,
        request: &Request<'_>,
        listener: &Arc<Listener>,
    ) -> Result<Picture, Error> {
        let stage = self.stage.clone().ok_or(Error::NoDecoder)?;
        let output = self.target(slot.index, false)?;
        let clean = match request.grain {
            true => Some(self.target(slot.index, true)?),
            false => None,
        };
        let mut job = self.job()?;
        job.event.reset()?;
        let bitstream = upload(&self.device, &mut job.bitstream, request.bitstream)?;
        // Entries that nothing refers to stay empty.
        let count = request.references.iter().map(|(entry, _)| entry + 1).max();
        let mut textures = vec![None; count.unwrap_or(0).into()];
        let mut heaps = vec![Some(stage.heap.clone()); textures.len()];
        for (entry, picture) in request.references {
            if let Texture::D3d12 { texture, .. } = &picture.texture {
                let texture = picture.clean.as_ref().unwrap_or(texture);
                textures[usize::from(*entry)] = Some(texture.clone());
            }
        }
        let mut used: Vec<_> = textures.iter().flatten().cloned().collect();
        used.sort_by_key(|t| t.as_raw());
        used.dedup_by_key(|t| t.as_raw());
        let (common, read) = (
            D3D12_RESOURCE_STATE_COMMON,
            D3D12_RESOURCE_STATE_VIDEO_DECODE_READ,
        );
        let write = D3D12_RESOURCE_STATE_VIDEO_DECODE_WRITE;
        let mut states: Vec<_> = used.iter().map(|t| (t, common, read)).collect();
        states.extend(clean.iter().chain([&output]).map(|t| (t, common, write)));
        if request.copies {
            // NVIDIA's driver loses the device if it does not find it here.
            let entry = usize::from(entry);
            let count = textures.len().max(entry + 1);
            textures.resize(count, None);
            heaps.resize(count, Some(stage.heap.clone()));
            textures[entry] = Some(clean.as_ref().unwrap_or(&output).clone());
        }
        let mut subresources = vec![0u32; textures.len()];
        let mut input = D3D12_VIDEO_DECODE_INPUT_STREAM_ARGUMENTS {
            ReferenceFrames: D3D12_VIDEO_DECODE_REFERENCE_FRAMES {
                NumTexture2Ds: textures.len() as u32,
                ppTexture2Ds: textures.as_mut_ptr(),
                pSubresources: subresources.as_mut_ptr(),
                ppHeaps: heaps.as_mut_ptr(),
            },
            CompressedBitstream: D3D12_VIDEO_DECODE_COMPRESSED_BITSTREAM {
                pBuffer: ManuallyDrop::new(Some(bitstream)),
                Offset: 0,
                Size: request.bitstream.len() as u64,
            },
            pHeap: ManuallyDrop::new(Some(stage.heap.clone())),
            ..Default::default()
        };
        let arguments = [
            (
                D3D12_VIDEO_DECODE_ARGUMENT_TYPE_PICTURE_PARAMETERS,
                request.parameters,
            ),
            (
                D3D12_VIDEO_DECODE_ARGUMENT_TYPE_INVERSE_QUANTIZATION_MATRIX,
                request.matrices,
            ),
            (
                D3D12_VIDEO_DECODE_ARGUMENT_TYPE_SLICE_CONTROL,
                request.slices,
            ),
        ];
        for (kind, data) in arguments.into_iter().filter(|(_, data)| !data.is_empty()) {
            input.FrameArguments[input.NumFrameArguments as usize] =
                D3D12_VIDEO_DECODE_FRAME_ARGUMENT {
                    Type: kind,
                    Size: data.len() as u32,
                    pData: data.as_ptr().cast_mut().cast::<c_void>(),
                };
            input.NumFrameArguments += 1;
        }
        // Both textures have the same colors. Only their equality matters.
        let space = DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709;
        let mut target = D3D12_VIDEO_DECODE_OUTPUT_STREAM_ARGUMENTS {
            pOutputTexture2D: ManuallyDrop::new(Some(output.clone())),
            OutputSubresource: 0,
            ConversionArguments: D3D12_VIDEO_DECODE_CONVERSION_ARGUMENTS {
                Enable: clean.is_some().into(),
                pReferenceTexture2D: ManuallyDrop::new(clean.clone()),
                ReferenceSubresource: 0,
                OutputColorSpace: space,
                DecodeColorSpace: space,
            },
        };
        let index = slot.index as u32;
        let query = D3D12_QUERY_TYPE_VIDEO_DECODE_STATISTICS;
        let size = size_of::<D3D12_QUERY_DATA_VIDEO_DECODE_STATISTICS>();
        // SAFETY: the job is not in use, and all pointers in the arguments are
        // valid during the call. The job keeps the objects for the device.
        let recorded = unsafe {
            (|| {
                job.allocator.Reset().map_err(failed("Reset"))?;
                self.list.Reset(&job.allocator).map_err(failed("Reset"))?;
                transition(&self.list, &states, false);
                self.list.DecodeFrame(&stage.decoder, &target, &input);
                if let Some(statistics) = &stage.statistics {
                    self.list.EndQuery(&statistics.heap, query, index);
                }
                transition(&self.list, &states, true);
                if let Some(statistics) = &stage.statistics {
                    let at = index as u64 * size as u64;
                    let (heap, buffer) = (&statistics.heap, &statistics.buffer);
                    self.list
                        .ResolveQueryData(heap, query, index, 1, buffer, at);
                }
                self.list.Close().map_err(failed("Close"))?;
                self.list
                    .cast::<ID3D12CommandList>()
                    .map_err(failed("QueryInterface"))
            })()
        };
        // SAFETY: each is dropped once and not used again.
        unsafe {
            ManuallyDrop::drop(&mut input.CompressedBitstream.pBuffer);
            ManuallyDrop::drop(&mut input.pHeap);
            ManuallyDrop::drop(&mut target.pOutputTexture2D);
            ManuallyDrop::drop(&mut target.ConversionArguments.pReferenceTexture2D);
        }
        drop(states);
        let list = recorded?;
        self.value += 1;
        // SAFETY: the list is closed, and all objects are live.
        unsafe {
            self.queue.ExecuteCommandLists(&[Some(list)]);
            self.queue
                .Signal(&self.fence, self.value)
                .map_err(failed("Signal"))?;
        }
        Fence::D3d12(self.fence.clone()).signal(self.value, job.event.raw())?;
        job.event.notify(listener)?;
        job.value = self.value;
        used.extend(clean.iter().chain([&output]).cloned());
        job.report = stage.statistics.as_ref().map(|buffer| Report {
            buffer: buffer.clone(),
            index: slot.index,
        });
        let report = job.report.clone().map_or(AnyReport::None, AnyReport::D3d12);
        let mut picture = self.picture(&stage, slot, output, entry, self.value, report);
        picture.clean = clean;
        job._used = Some((stage, used));
        self.jobs.push(job);
        Ok(picture)
    }

    /// Take a job that the device has finished, or a new one.
    fn job(&mut self) -> Result<Job, Error> {
        // SAFETY: the fence is live.
        let done = unsafe { self.fence.GetCompletedValue() };
        // Before a later picture can write its report to the same place.
        for job in self.jobs.iter_mut().filter(|job| job.value <= done) {
            job.failed |= job.report.take().is_some_and(|report| report.failed());
        }
        if let Some(at) = self.jobs.iter().position(|j| j.value <= done) {
            let mut job = self.jobs.swap_remove(at);
            // NVIDIA's driver keeps the status of an H.265 picture in the
            // memory of the allocator and only ever sets it. With the same
            // allocator, all later pictures would fail too.
            if std::mem::take(&mut job.failed) {
                let old = std::mem::replace(&mut job.allocator, self.allocator()?);
                // The driver crashes without the allocator that the command
                // list had last, so keep this one until the next is replaced.
                self.retired = Some(old);
            }
            return Ok(job);
        }
        Job::new(self.allocator()?)
    }

    fn allocator(&self) -> Result<ID3D12CommandAllocator, Error> {
        // SAFETY: the device is live.
        let allocator = unsafe {
            self.device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_VIDEO_DECODE)
        };
        Ok(allocator.map_err(failed("CreateCommandAllocator"))?)
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // The device must not lose what it works with.
        Fence::D3d12(self.fence.clone()).wait(self.value, Duration::from_secs(5));
    }
}

/// Copy the data to memory that the device reads.
fn upload(
    device: &ID3D12Device,
    slot: &mut Option<Upload>,
    data: &[u8],
) -> Result<ID3D12Resource, Error> {
    let upload = match slot {
        Some(upload) if upload.size >= data.len() => upload,
        _ => {
            let size = data.len().next_power_of_two().max(1 << 16);
            let buffer = d3d::buffer(
                device,
                D3D12_HEAP_TYPE_UPLOAD,
                size as u64,
                D3D12_RESOURCE_STATE_GENERIC_READ,
            )?;
            let mut memory = std::ptr::null_mut();
            // SAFETY: the buffer is live and stays mapped.
            unsafe { buffer.Map(0, Some(&D3D12_RANGE::default()), Some(&mut memory)) }
                .map_err(failed("Map"))?;
            slot.insert(Upload {
                buffer,
                data: memory.cast(),
                size,
            })
        }
    };
    // SAFETY: the memory is large enough, and the device does not read it now.
    unsafe { std::ptr::copy_nonoverlapping(data.as_ptr(), upload.data, data.len()) };
    Ok(upload.buffer.clone())
}

type Change<'a> = (
    &'a ID3D12Resource,
    D3D12_RESOURCE_STATES,
    D3D12_RESOURCE_STATES,
);

/// Change the state of the textures, or change it back.
///
/// # Safety
///
/// The list must be open.
unsafe fn transition(list: &ID3D12VideoDecodeCommandList, changes: &[Change<'_>], back: bool) {
    let mut barriers: Vec<_> = changes
        .iter()
        .map(|&(texture, before, after)| {
            let (before, after) = if back {
                (after, before)
            } else {
                (before, after)
            };
            D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                        pResource: ManuallyDrop::new(Some(texture.clone())),
                        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                        StateBefore: before,
                        StateAfter: after,
                    }),
                },
                ..Default::default()
            }
        })
        .collect();
    // SAFETY: the list is open. Each transition holds one reference, which is
    // released once.
    unsafe {
        list.ResourceBarrier(&barriers);
        for barrier in &mut barriers {
            ManuallyDrop::drop(&mut (*barrier.Anonymous.Transition).pResource);
        }
    }
}
