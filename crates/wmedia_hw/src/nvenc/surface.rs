//! Driver resources: output buffers and registered textures.
use super::{Error, api::Handle, api::call, config::raw_format, sys};
use crate::d3d::{self, Device, Event, Interface, Texture, TextureId, failed};
use std::{
    ffi::c_void,
    sync::{Mutex, PoisonError},
};
use windows::{
    Win32::Graphics::Direct3D12::{
        D3D12_FENCE_FLAG_NONE, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST,
        ID3D12Fence, ID3D12Resource,
    },
    core::Interface as _,
};
use wmedia_core::{AnyFrame, PixelFormat, Plane};

/// Resource registered with the driver.
struct Registered {
    texture: Texture,
    resource: sys::NV_ENC_REGISTERED_PTR,
    mapped: sys::NV_ENC_INPUT_PTR,
    uses: usize,
}

/// Textures of the application, registered once and mapped while in use.
#[derive(Default)]
pub(crate) struct Textures(Vec<Registered>);

// SAFETY: Direct3D objects are free-threaded, and driver handles are only used
// with the encoder that owns them.
unsafe impl Send for Textures {}

impl Textures {
    /// Map a texture for one more picture and return the driver's pointer.
    pub fn acquire(
        &mut self,
        handle: &Handle,
        texture: &Texture,
        size: (u32, u32),
        format: PixelFormat,
        keep: usize,
    ) -> Result<(TextureId, sys::NV_ENC_INPUT_PTR), Error> {
        let key = texture.id();
        let index = match self.find(key) {
            Some(index) => index,
            None => {
                self.trim(handle, keep);
                let interface = match texture {
                    Texture::D3d11 { .. } => Interface::D3d11,
                    Texture::D3d12 { .. } => Interface::D3d12,
                };
                let resource = register(
                    handle,
                    interface,
                    key.object(),
                    key.subresource(),
                    size,
                    raw_format(format),
                    sys::NV_ENC_INPUT_IMAGE,
                )?;
                self.0.push(Registered {
                    texture: texture.clone(),
                    resource,
                    mapped: std::ptr::null_mut(),
                    uses: 0,
                });
                self.0.len() - 1
            }
        };
        let entry = &mut self.0[index];
        if entry.uses == 0 {
            entry.mapped = map(handle, entry.resource)?;
        }
        entry.uses += 1;
        Ok((key, entry.mapped))
    }

    fn find(&self, key: TextureId) -> Option<usize> {
        self.0.iter().position(|t| t.texture.id() == key)
    }

    pub fn release(&mut self, handle: &Handle, key: TextureId) {
        if let Some(index) = self.find(key) {
            let entry = &mut self.0[index];
            entry.uses -= 1;
            if entry.uses == 0 {
                let _ = call!(handle, nvEncUnmapInputResource, entry.mapped);
            }
        }
    }

    pub fn uses(&self, texture: &Texture) -> bool {
        self.find(texture.id())
            .is_some_and(|index| self.0[index].uses > 0)
    }

    /// Forget the oldest unused textures until fewer than `keep` remain.
    pub fn trim(&mut self, handle: &Handle, keep: usize) {
        let mut excess = (self.0.len() + 1).saturating_sub(keep);
        self.0.retain(|t| {
            if excess == 0 || t.uses > 0 {
                return true;
            }
            excess -= 1;
            let _ = call!(handle, nvEncUnregisterResource, t.resource);
            false
        });
    }

    /// Release everything, including textures of unfinished pictures.
    pub fn clear(&mut self, handle: &Handle) {
        for t in &mut self.0 {
            if t.uses > 0 {
                let _ = call!(handle, nvEncUnmapInputResource, t.mapped);
                t.uses = 0;
            }
        }
        self.trim(handle, 0);
    }
}

/// Registrations of two sessions on one Direct3D 12 device must not overlap.
/// The driver then crashes or loses the device, as seen with 610.88. The lock
/// covers the process, since all users of an adapter share one such device.
static REGISTERING: Mutex<()> = Mutex::new(());

fn register(
    handle: &Handle,
    interface: Interface,
    object: *mut c_void,
    subresource: u32,
    size: (u32, u32),
    format: sys::NV_ENC_BUFFER_FORMAT,
    usage: sys::NV_ENC_BUFFER_USAGE,
) -> Result<sys::NV_ENC_REGISTERED_PTR, Error> {
    let mut raw = sys::NV_ENC_REGISTER_RESOURCE {
        version: sys::NV_ENC_REGISTER_RESOURCE_VER.of(handle.api),
        resourceType: sys::NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX,
        width: size.0,
        height: size.1,
        subResourceIndex: subresource,
        resourceToRegister: object,
        bufferFormat: format,
        bufferUsage: usage,
        ..Default::default()
    };
    let _guard = (interface == Interface::D3d12)
        .then(|| REGISTERING.lock().unwrap_or_else(PoisonError::into_inner));
    call!(handle, nvEncRegisterResource, &mut raw)?;
    Ok(raw.registeredResource)
}

fn map(
    handle: &Handle,
    resource: sys::NV_ENC_REGISTERED_PTR,
) -> Result<sys::NV_ENC_INPUT_PTR, Error> {
    let mut raw = sys::NV_ENC_MAP_INPUT_RESOURCE {
        version: sys::NV_ENC_MAP_INPUT_RESOURCE_VER.of(handle.api),
        registeredResource: resource,
        ..Default::default()
    };
    call!(handle, nvEncMapInputResource, &mut raw)?;
    Ok(raw.mappedResource)
}

/// Destination of one packet.
pub(crate) struct OutputSlot {
    pub event: Event,
    pub target: Target,
}

pub(crate) enum Target {
    /// Buffer owned by the driver.
    Driver(sys::NV_ENC_OUTPUT_PTR),
    /// Readback buffer of the application's Direct3D 12 device.
    D3d12 {
        _buffer: ID3D12Resource,
        resource: sys::NV_ENC_REGISTERED_PTR,
        /// The driver keeps the address between submission and readback.
        output: Box<sys::NV_ENC_OUTPUT_RESOURCE_D3D12>,
    },
}

// SAFETY: Direct3D objects are free-threaded, and driver pointers are only
// used with the encoder that owns them.
unsafe impl Send for Target {}

impl OutputSlot {
    pub fn new(handle: &Handle, device: &Device, bytes: usize) -> Result<Self, Error> {
        let event = Event::new()?;
        let target = match device {
            Device::D3d11(_) => {
                let mut raw = sys::NV_ENC_CREATE_BITSTREAM_BUFFER {
                    version: sys::NV_ENC_CREATE_BITSTREAM_BUFFER_VER.of(handle.api),
                    ..Default::default()
                };
                call!(handle, nvEncCreateBitstreamBuffer, &mut raw)?;
                let slot = Self {
                    event,
                    target: Target::Driver(raw.bitstreamBuffer),
                };
                let registered = slot.with_event(handle, |handle, params| {
                    call!(handle, nvEncRegisterAsyncEvent, params)
                });
                if let Err(error) = registered {
                    let _ = call!(handle, nvEncDestroyBitstreamBuffer, raw.bitstreamBuffer);
                    return Err(error);
                }
                return Ok(slot);
            }
            Device::D3d12(device) => {
                let buffer = d3d::buffer(
                    device,
                    D3D12_HEAP_TYPE_READBACK,
                    bytes as u64,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                )?;
                let resource = register(
                    handle,
                    Interface::D3d12,
                    buffer.as_raw(),
                    0,
                    (bytes as u32, 1),
                    sys::NV_ENC_BUFFER_FORMAT_U8,
                    sys::NV_ENC_OUTPUT_BITSTREAM,
                )?;
                let mapped = match map(handle, resource) {
                    Ok(mapped) => mapped,
                    Err(error) => {
                        let _ = call!(handle, nvEncUnregisterResource, resource);
                        return Err(error);
                    }
                };
                let mut output = Box::new(sys::NV_ENC_OUTPUT_RESOURCE_D3D12 {
                    version: sys::NV_ENC_OUTPUT_RESOURCE_D3D12_VER.of(handle.api),
                    pOutputBuffer: mapped,
                    ..Default::default()
                });
                output.outputFencePoint.version = sys::NV_ENC_FENCE_POINT_D3D12_VER.of(handle.api);
                Target::D3d12 {
                    _buffer: buffer,
                    resource,
                    output,
                }
            }
        };
        Ok(Self { event, target })
    }

    pub fn raw(&mut self) -> sys::NV_ENC_OUTPUT_PTR {
        match &mut self.target {
            Target::Driver(raw) => *raw,
            Target::D3d12 { output, .. } => std::ptr::from_mut(&mut **output).cast(),
        }
    }

    fn with_event(
        &self,
        handle: &Handle,
        call: impl FnOnce(&Handle, *mut sys::NV_ENC_EVENT_PARAMS) -> Result<(), Error>,
    ) -> Result<(), Error> {
        with_event(handle, &self.event, call)
    }

    /// Return the driver's side of the slot.
    pub fn destroy(&mut self, handle: &Handle) {
        match &self.target {
            Target::Driver(raw) => {
                let _ = self.with_event(handle, |handle, params| {
                    call!(handle, nvEncUnregisterAsyncEvent, params)
                });
                let _ = call!(handle, nvEncDestroyBitstreamBuffer, *raw);
            }
            Target::D3d12 {
                resource, output, ..
            } => {
                let _ = call!(handle, nvEncUnmapInputResource, output.pOutputBuffer);
                let _ = call!(handle, nvEncUnregisterResource, *resource);
            }
        }
    }
}

pub(crate) fn with_event(
    handle: &Handle,
    event: &Event,
    call: impl FnOnce(&Handle, *mut sys::NV_ENC_EVENT_PARAMS) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut params = sys::NV_ENC_EVENT_PARAMS {
        version: sys::NV_ENC_EVENT_PARAMS_VER.of(handle.api),
        completionEvent: event.raw().0,
        ..Default::default()
    };
    call(handle, &mut params)
}

/// Fence that the encoder signals after each packet.
pub(crate) fn fence(device: &Device) -> Result<Option<ID3D12Fence>, Error> {
    match device {
        Device::D3d11(_) => Ok(None),
        // SAFETY: the device is a live COM object.
        Device::D3d12(device) => unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }
            .map(Some)
            .map_err(|e| failed("CreateFence")(e).into()),
    }
}

/// Input buffer of the driver for CPU images.
pub(crate) struct HostBuffer {
    pub raw: sys::NV_ENC_INPUT_PTR,
    pub size: (u32, u32),
    format: sys::NV_ENC_BUFFER_FORMAT,
}

// SAFETY: the pointer is only used with the encoder that owns it.
unsafe impl Send for HostBuffer {}

impl HostBuffer {
    pub fn new(
        handle: &Handle,
        size: (u32, u32),
        format: sys::NV_ENC_BUFFER_FORMAT,
    ) -> Result<Self, Error> {
        let mut raw = sys::NV_ENC_CREATE_INPUT_BUFFER {
            version: sys::NV_ENC_CREATE_INPUT_BUFFER_VER.of(handle.api),
            width: size.0,
            height: size.1,
            bufferFmt: format,
            ..Default::default()
        };
        call!(handle, nvEncCreateInputBuffer, &mut raw)?;
        Ok(Self {
            raw: raw.inputBuffer,
            size,
            format,
        })
    }

    /// Copy all planes of a frame with the format and size of this buffer.
    pub fn fill(&self, handle: &Handle, frame: &AnyFrame) -> Result<u32, Error> {
        let mut lock = sys::NV_ENC_LOCK_INPUT_BUFFER {
            version: sys::NV_ENC_LOCK_INPUT_BUFFER_VER.of(handle.api),
            inputBuffer: self.raw,
            ..Default::default()
        };
        call!(handle, nvEncLockInputBuffer, &mut lock)?;
        let pitch = lock.pitch as usize;
        let mut target = lock.bufferDataPtr.cast::<u8>();
        let format = frame.format();
        let order = match self.format {
            sys::NV_ENC_BUFFER_FORMAT_YV12 => [0, 2, 1],
            _ => [0, 1, 2],
        };
        for index in order.into_iter().take(format.planes()) {
            let (Some(Plane { data, stride }), Some((bytes, rows))) =
                (frame.plane(index), format.shape(frame.size(), index))
            else {
                break;
            };
            // The driver stores chroma planes of 4:2:0 with half the pitch.
            let pitch = if format == PixelFormat::Yuv420p && index > 0 {
                pitch / 2
            } else {
                pitch
            };
            for row in data.chunks(stride).take(rows) {
                // SAFETY: the locked buffer holds every plane with its pitch
                // and rows, and the driver buffer never overlaps the source.
                unsafe {
                    std::ptr::copy_nonoverlapping(row.as_ptr(), target, bytes);
                    target = target.add(pitch);
                }
            }
        }
        call!(handle, nvEncUnlockInputBuffer, self.raw)?;
        Ok(lock.pitch)
    }

    pub fn destroy(self, handle: &Handle) {
        let _ = call!(handle, nvEncDestroyInputBuffer, self.raw);
    }
}
