//! Decoded pictures in GPU memory and their way back to the processor.
use super::{Device, Error, Event, Texture, failed};
use std::{fmt, mem::ManuallyDrop, sync::Arc, time::Duration};
use windows::{
    Win32::Graphics::{
        Direct3D11::{
            D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC,
            D3D11_USAGE_STAGING, ID3D11Device, ID3D11Texture2D,
        },
        Direct3D12::{
            D3D12_COMMAND_LIST_TYPE_COPY, D3D12_COMMAND_QUEUE_DESC, D3D12_FENCE_FLAG_NONE,
            D3D12_HEAP_TYPE_READBACK, D3D12_PLACED_SUBRESOURCE_FOOTPRINT, D3D12_RANGE,
            D3D12_RESOURCE_STATE_COPY_DEST, D3D12_TEXTURE_COPY_LOCATION,
            D3D12_TEXTURE_COPY_LOCATION_0, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, ID3D12CommandAllocator, ID3D12CommandList,
            ID3D12CommandQueue, ID3D12Device, ID3D12Fence, ID3D12GraphicsCommandList,
            ID3D12Resource,
        },
    },
    core::Interface as _,
};
use wmedia_core::{AnyFrame, Bytes, ColorTags, PixelFormat, SharedPlane, Timestamp, Video};

/// Keeps the memory of a frame from being reused.
#[derive(Clone)]
pub(crate) struct Lease(#[allow(dead_code)] pub Arc<dyn Send + Sync>);

impl fmt::Debug for Lease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Lease")
    }
}

/// Decoded picture in GPU memory. Cloning it refers to the same picture.
///
/// It means the same as a frame in host memory. The decoder can still read the
/// texture to predict other pictures, so nobody may write to it. The texture
/// is used for another picture once all clones are gone. Keep one until the
/// GPU has finished all work that reads the texture.
#[derive(Clone, Debug)]
pub struct Frame {
    pub(crate) texture: Texture,
    pub(crate) format: PixelFormat,
    pub(crate) size: Video,
    pub(crate) crop: [u32; 2],
    pub(crate) lease: Lease,
    /// Presentation position, if known.
    pub pts: Option<Timestamp>,
    /// Interpretation of the samples.
    pub color: Option<ColorTags>,
    /// Whether data was missing, as in [Frame::damaged](wmedia_core::Frame::damaged).
    pub damaged: bool,
}

impl Frame {
    /// The texture, which can be larger than the picture.
    pub fn texture(&self) -> &Texture {
        &self.texture
    }

    /// Memory layout, NV12 or P010.
    pub fn format(&self) -> PixelFormat {
        self.format
    }

    /// Visible dimensions.
    pub fn size(&self) -> Video {
        self.size
    }

    /// Column and row of the texture where the visible part begins. Both are
    /// zero for nearly all streams.
    pub fn crop(&self) -> [u32; 2] {
        self.crop
    }
}

/// Copies pictures from GPU memory to host memory.
///
/// Each copy blocks until the GPU has finished it, and moves 3 MB for a
/// picture of 1920×1080. Drawing and encoding on the GPU need none.
pub struct Download(Backend);

enum Backend {
    D3d11 {
        device: ID3D11Device,
        staging: Option<ID3D11Texture2D>,
    },
    D3d12(Box<Copy12>),
}

struct Copy12 {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
    value: u64,
    buffer: Option<(ID3D12Resource, u64)>,
}

impl Download {
    /// Copy pictures of this device.
    pub fn new(device: &Device) -> Result<Self, Error> {
        Ok(Self(match device {
            Device::D3d11(device) => Backend::D3d11 {
                device: device.clone(),
                staging: None,
            },
            Device::D3d12(device) => Backend::D3d12(Box::new(Copy12::new(device)?)),
        }))
    }

    /// Copy the visible part of a picture.
    pub fn frame(&mut self, frame: &Frame) -> Result<AnyFrame, Error> {
        let planes = match (&mut self.0, &frame.texture) {
            (
                Backend::D3d11 { device, staging },
                Texture::D3d11 {
                    texture,
                    subresource,
                },
            ) => copy11(device, staging, texture, *subresource, frame)?,
            (
                Backend::D3d12(copy),
                Texture::D3d12 {
                    texture,
                    fence,
                    value,
                },
            ) => copy.planes(texture, fence, *value, frame)?,
            _ => return Err(Error::OtherDevice),
        };
        let mut result =
            AnyFrame::from_planes(frame.format, frame.size, &planes).ok_or(Error::OtherDevice)?;
        result.pts = frame.pts;
        result.color = frame.color;
        result.damaged = frame.damaged;
        Ok(result)
    }
}

/// Copy the visible part of a plane.
///
/// # Safety
///
/// `data` must have rows of `stride` bytes for the whole texture.
unsafe fn plane(data: *const u8, stride: usize, index: usize, frame: &Frame) -> SharedPlane {
    let sample = if frame.format == PixelFormat::Nv12 {
        1
    } else {
        2
    };
    let size = [frame.size.width.get(), frame.size.height.get()].map(|v| v as usize);
    let [x, y] = frame.crop.map(|v| v as usize);
    let (first, bytes, rows) = if index == 0 {
        (y * stride + x * sample, size[0] * sample, size[1])
    } else {
        let columns = size[0].div_ceil(2) * 2;
        (
            y / 2 * stride + x * sample,
            columns * sample,
            size[1].div_ceil(2),
        )
    };
    let mut copy = Vec::with_capacity(bytes * rows);
    for row in 0..rows {
        // SAFETY: the visible part lies in the texture.
        copy.extend_from_slice(unsafe {
            std::slice::from_raw_parts(data.add(first + row * stride), bytes)
        });
    }
    SharedPlane {
        data: Bytes::from(copy),
        stride: bytes,
    }
}

fn copy11(
    device: &ID3D11Device,
    staging: &mut Option<ID3D11Texture2D>,
    texture: &ID3D11Texture2D,
    subresource: u32,
    frame: &Frame,
) -> Result<[SharedPlane; 2], Error> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: the texture is live and the output is valid.
    unsafe { texture.GetDesc(&mut desc) };
    desc.ArraySize = 1;
    desc.MipLevels = 1;
    desc.Usage = D3D11_USAGE_STAGING;
    desc.BindFlags = 0;
    desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
    desc.MiscFlags = 0;
    let same = staging.as_ref().is_some_and(|old| {
        let mut known = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: as above.
        unsafe { old.GetDesc(&mut known) };
        known == desc
    });
    if !same {
        // SAFETY: the description is complete and the output is valid.
        unsafe { device.CreateTexture2D(&desc, None, Some(staging)) }
            .map_err(failed("CreateTexture2D"))?;
    }
    let staging = staging.as_ref().ok_or(Error::Lost)?;
    // SAFETY: both textures have the same size and format and belong to the
    // device. The mapped memory covers both planes and is read before Unmap.
    unsafe {
        let context = device
            .GetImmediateContext()
            .map_err(failed("GetImmediateContext"))?;
        context.CopySubresourceRegion(staging, 0, 0, 0, 0, texture, subresource, None);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context
            .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(failed("Map"))?;
        let stride = mapped.RowPitch as usize;
        let data = mapped.pData.cast::<u8>().cast_const();
        let chroma = data.add(stride * desc.Height as usize);
        let planes = [
            plane(data, stride, 0, frame),
            plane(chroma, stride, 1, frame),
        ];
        context.Unmap(staging, 0);
        Ok(planes)
    }
}

impl Copy12 {
    fn new(device: &ID3D12Device) -> Result<Self, Error> {
        let desc = D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_COPY,
            ..Default::default()
        };
        // SAFETY: the device is live and all descriptions are complete.
        unsafe {
            let allocator: ID3D12CommandAllocator = device
                .CreateCommandAllocator(desc.Type)
                .map_err(failed("CreateCommandAllocator"))?;
            let list: ID3D12GraphicsCommandList = device
                .CreateCommandList(0, desc.Type, &allocator, None)
                .map_err(failed("CreateCommandList"))?;
            list.Close().map_err(failed("Close"))?;
            Ok(Self {
                device: device.clone(),
                queue: device
                    .CreateCommandQueue(&desc)
                    .map_err(failed("CreateCommandQueue"))?,
                allocator,
                list,
                fence: device
                    .CreateFence(0, D3D12_FENCE_FLAG_NONE)
                    .map_err(failed("CreateFence"))?,
                value: 0,
                buffer: None,
            })
        }
    }

    fn planes(
        &mut self,
        texture: &ID3D12Resource,
        ready: &ID3D12Fence,
        value: u64,
        frame: &Frame,
    ) -> Result<[SharedPlane; 2], Error> {
        let mut layouts = [D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); 2];
        let mut bytes = 0;
        // SAFETY: the texture is live and has two planes in one mip level.
        unsafe {
            self.device.GetCopyableFootprints(
                &texture.GetDesc(),
                0,
                2,
                0,
                Some(layouts.as_mut_ptr()),
                None,
                None,
                Some(&mut bytes),
            );
        }
        if self.buffer.as_ref().is_none_or(|(_, size)| *size < bytes) {
            let buffer = super::buffer(
                &self.device,
                D3D12_HEAP_TYPE_READBACK,
                bytes,
                D3D12_RESOURCE_STATE_COPY_DEST,
            )?;
            self.buffer = Some((buffer, bytes));
        }
        let (buffer, _) = self.buffer.as_ref().ok_or(Error::Lost)?;
        // SAFETY: the last copy has completed, so nothing uses the allocator.
        // The texture stays alive until the wait below has returned.
        unsafe {
            self.allocator.Reset().map_err(failed("Reset"))?;
            self.list
                .Reset(&self.allocator, None)
                .map_err(failed("Reset"))?;
            for (index, layout) in layouts.iter().enumerate() {
                let mut target = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: ManuallyDrop::new(Some(buffer.clone())),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                        PlacedFootprint: *layout,
                    },
                };
                let mut source = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: ManuallyDrop::new(Some(texture.clone())),
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                        SubresourceIndex: index as u32,
                    },
                };
                self.list.CopyTextureRegion(&target, 0, 0, 0, &source, None);
                ManuallyDrop::drop(&mut target.pResource);
                ManuallyDrop::drop(&mut source.pResource);
            }
            self.list.Close().map_err(failed("Close"))?;
            self.queue.Wait(ready, value).map_err(failed("Wait"))?;
            let list: ID3D12CommandList = self.list.cast().map_err(failed("QueryInterface"))?;
            self.queue.ExecuteCommandLists(&[Some(list)]);
            self.value += 1;
            self.queue
                .Signal(&self.fence, self.value)
                .map_err(failed("Signal"))?;
            let event = Event::new()?;
            self.fence
                .SetEventOnCompletion(self.value, event.raw())
                .map_err(failed("SetEventOnCompletion"))?;
            event.wait(Duration::MAX);
            let mut data = std::ptr::null_mut();
            buffer
                .Map(0, None, Some(&mut data))
                .map_err(failed("Map"))?;
            let mut index = 0;
            let planes = layouts.map(|layout| {
                let data = data.cast::<u8>().add(layout.Offset as usize).cast_const();
                index += 1;
                plane(data, layout.Footprint.RowPitch as usize, index - 1, frame)
            });
            buffer.Unmap(0, Some(&D3D12_RANGE::default()));
            Ok(planes)
        }
    }
}
