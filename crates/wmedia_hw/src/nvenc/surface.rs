//! Driver resources: completion events, output buffers and registered textures.
use super::{Device, Error, api::Handle, api::call, config::raw_format, error::windows_error, sys};
use std::{
    ffi::c_void,
    sync::{Arc, Mutex, PoisonError},
    task::Waker,
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0},
        Graphics::{
            Direct3D11::{D3D11_TEXTURE2D_DESC, ID3D11Texture2D},
            Direct3D12::{
                D3D12_CPU_PAGE_PROPERTY_UNKNOWN, D3D12_FENCE_FLAG_NONE, D3D12_HEAP_FLAG_NONE,
                D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_READBACK, D3D12_MEMORY_POOL_UNKNOWN,
                D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_BUFFER,
                D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_NONE,
                D3D12_RESOURCE_STATE_COPY_DEST, D3D12_TEXTURE_LAYOUT_ROW_MAJOR, ID3D12Device,
                ID3D12Fence, ID3D12Resource,
            },
            Dxgi::Common::{
                DXGI_FORMAT, DXGI_FORMAT_AYUV, DXGI_FORMAT_B8G8R8A8_TYPELESS,
                DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB, DXGI_FORMAT_NV12,
                DXGI_FORMAT_P010, DXGI_FORMAT_R8G8B8A8_TYPELESS, DXGI_FORMAT_R8G8B8A8_UNORM,
                DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, DXGI_FORMAT_R10G10B10A2_TYPELESS,
                DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_UNKNOWN, DXGI_SAMPLE_DESC,
            },
        },
        System::Threading::{
            CreateEventW, INFINITE, RegisterWaitForSingleObject, ResetEvent, UnregisterWaitEx,
            WT_EXECUTEONLYONCE, WaitForSingleObject,
        },
    },
    core::{IUnknown, Interface},
};
use wmedia_core::{AnyFrame, PixelFormat, Plane};

/// Texture formats that hold this layout.
fn textures(format: PixelFormat) -> &'static [DXGI_FORMAT] {
    match format {
        PixelFormat::Nv12 => &[DXGI_FORMAT_NV12],
        PixelFormat::P010 => &[DXGI_FORMAT_P010],
        PixelFormat::Ayuv => &[DXGI_FORMAT_AYUV],
        PixelFormat::Bgra => &[
            DXGI_FORMAT_B8G8R8A8_UNORM,
            DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
            DXGI_FORMAT_B8G8R8A8_TYPELESS,
        ],
        PixelFormat::Rgba => &[
            DXGI_FORMAT_R8G8B8A8_UNORM,
            DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
            DXGI_FORMAT_R8G8B8A8_TYPELESS,
        ],
        PixelFormat::Rgb10A2 => &[
            DXGI_FORMAT_R10G10B10A2_UNORM,
            DXGI_FORMAT_R10G10B10A2_TYPELESS,
        ],
        _ => &[],
    }
}

/// Listener shared with callbacks on the Windows thread pool.
#[derive(Default)]
pub(crate) struct Listener(Mutex<Option<Waker>>);

impl Listener {
    pub fn set(&self, waker: &Waker) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(waker.clone());
    }

    pub fn is_set(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }

    fn wake(&self) {
        let waker = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

unsafe extern "system" fn completed(context: *mut c_void, _: bool) {
    // SAFETY: Event keeps the listener alive until its wait is unregistered,
    // which waits for running callbacks.
    unsafe { &*context.cast::<Listener>() }.wake();
}

/// Manual-reset event with an optional pending notification.
pub(crate) struct Event {
    handle: HANDLE,
    wait: Option<(HANDLE, Arc<Listener>)>,
}

// SAFETY: event and wait handles may be used from any thread.
unsafe impl Send for Event {}

impl Event {
    pub fn new() -> Result<Self, Error> {
        // SAFETY: creates an unnamed event with default security.
        let handle = unsafe { CreateEventW(None, true, false, None) }
            .map_err(windows_error("CreateEventW"))?;
        Ok(Self { handle, wait: None })
    }

    pub fn raw(&self) -> HANDLE {
        self.handle
    }

    /// Returns false when the time is over first.
    pub fn wait(&self, limit: Duration) -> bool {
        let limit = u32::try_from(limit.as_millis()).map_or(INFINITE - 1, |n| n.min(INFINITE - 1));
        // SAFETY: the handle is open.
        unsafe { WaitForSingleObject(self.handle, limit) == WAIT_OBJECT_0 }
    }

    /// Wake the listener once when the event is or becomes signalled.
    pub fn notify(&mut self, listener: &Arc<Listener>) -> Result<(), Error> {
        if self.wait.is_some() {
            return Ok(());
        }
        let mut wait = HANDLE::default();
        // SAFETY: the context stays valid because self.wait holds the listener
        // until UnregisterWaitEx returns.
        unsafe {
            RegisterWaitForSingleObject(
                &mut wait,
                self.handle,
                Some(completed),
                Some(Arc::as_ptr(listener).cast()),
                INFINITE,
                WT_EXECUTEONLYONCE,
            )
        }
        .map_err(windows_error("RegisterWaitForSingleObject"))?;
        self.wait = Some((wait, Arc::clone(listener)));
        Ok(())
    }

    fn silence(&mut self) {
        if let Some((wait, _listener)) = self.wait.take() {
            // SAFETY: the wait is registered. INVALID_HANDLE_VALUE makes the
            // call return only after a running callback has finished.
            let _ = unsafe { UnregisterWaitEx(wait, Some(INVALID_HANDLE_VALUE)) };
        }
    }

    pub fn reset(&mut self) -> Result<(), Error> {
        self.silence();
        // SAFETY: the handle is open.
        unsafe { ResetEvent(self.handle) }.map_err(windows_error("ResetEvent"))
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        self.silence();
        // SAFETY: the handle is open and not used again.
        let _ = unsafe { CloseHandle(self.handle) };
    }
}

/// Resource registered with the driver.
struct Registered {
    object: IUnknown,
    subresource: u32,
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

/// Identifies a texture in use.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TextureKey(*mut c_void, u32);

// SAFETY: the pointer is only compared.
unsafe impl Send for TextureKey {}

impl Textures {
    /// Map a texture for one more picture and return the driver's pointer.
    pub fn acquire(
        &mut self,
        handle: &Handle,
        object: IUnknown,
        subresource: u32,
        size: (u32, u32),
        format: PixelFormat,
        keep: usize,
    ) -> Result<(TextureKey, sys::NV_ENC_INPUT_PTR), Error> {
        let key = TextureKey(object.as_raw(), subresource);
        let index = match self.find(key) {
            Some(index) => index,
            None => {
                self.trim(handle, keep);
                let resource = register(
                    handle,
                    key.0,
                    subresource,
                    size,
                    raw_format(format),
                    sys::NV_ENC_INPUT_IMAGE,
                )?;
                self.0.push(Registered {
                    object,
                    subresource,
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

    fn find(&self, key: TextureKey) -> Option<usize> {
        self.0
            .iter()
            .position(|t| t.object.as_raw() == key.0 && t.subresource == key.1)
    }

    pub fn release(&mut self, handle: &Handle, key: TextureKey) {
        if let Some(index) = self.find(key) {
            let entry = &mut self.0[index];
            entry.uses -= 1;
            if entry.uses == 0 {
                let _ = call!(handle, nvEncUnmapInputResource, entry.mapped);
            }
        }
    }

    pub fn uses(&self, object: *mut c_void) -> bool {
        self.0
            .iter()
            .any(|t| t.object.as_raw() == object && t.uses > 0)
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

fn register(
    handle: &Handle,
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

/// Check that a texture belongs to the session and matches its settings.
pub(crate) fn check_d3d11(
    device: &Device,
    texture: &ID3D11Texture2D,
    subresource: u32,
    size: (u32, u32),
    format: PixelFormat,
) -> bool {
    let Device::D3d11(device) = device else {
        return false;
    };
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: the texture is a live COM object and the output is valid.
    let owner = unsafe {
        texture.GetDesc(&mut desc);
        texture.GetDevice()
    };
    let level = subresource % desc.MipLevels.max(1);
    owner.is_ok_and(|owner| owner.as_raw() == device.as_raw())
        && textures(format).contains(&desc.Format)
        && level == 0
        && subresource < desc.MipLevels.max(1) * desc.ArraySize
        && desc.SampleDesc.Count == 1
        && (desc.Width, desc.Height) == size
}

/// Same as [check_d3d11] for Direct3D 12.
pub(crate) fn check_d3d12(
    device: &Device,
    texture: &ID3D12Resource,
    fence: &ID3D12Fence,
    size: (u32, u32),
    format: PixelFormat,
) -> bool {
    let Device::D3d12(device) = device else {
        return false;
    };
    let same = |owner: windows::core::Result<Option<ID3D12Device>>| {
        owner.is_ok_and(|o| o.is_some_and(|o| o.as_raw() == device.as_raw()))
    };
    // SAFETY: all three are live COM objects.
    let (desc, mine) = unsafe {
        let (mut a, mut b) = (None, None);
        let a = texture.GetDevice(&mut a).map(|()| a);
        let b = fence.GetDevice(&mut b).map(|()| b);
        (texture.GetDesc(), same(a) && same(b))
    };
    mine && desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && textures(format).contains(&desc.Format)
        && desc.SampleDesc.Count == 1
        && (desc.Width, desc.Height) == (u64::from(size.0), size.1)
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
                let buffer = readback(device, bytes as u64)?;
                let resource = register(
                    handle,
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

fn readback(device: &ID3D12Device, bytes: u64) -> Result<ID3D12Resource, Error> {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_READBACK,
        CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
        MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
        CreationNodeMask: 1,
        VisibleNodeMask: 1,
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Alignment: 0,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_NONE,
    };
    let mut buffer = None;
    // SAFETY: the device is live and all pointers refer to locals.
    unsafe {
        device.CreateCommittedResource(
            &heap,
            D3D12_HEAP_FLAG_NONE,
            &desc,
            D3D12_RESOURCE_STATE_COPY_DEST,
            None,
            &mut buffer,
        )
    }
    .map_err(windows_error("CreateCommittedResource"))?;
    buffer.ok_or(Error::DeviceLost)
}

/// Fence that the encoder signals after each packet.
pub(crate) fn fence(device: &Device) -> Result<Option<ID3D12Fence>, Error> {
    match device {
        Device::D3d11(_) => Ok(None),
        // SAFETY: the device is a live COM object.
        Device::D3d12(device) => unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }
            .map(Some)
            .map_err(windows_error("CreateFence")),
    }
}

/// Input buffer of the driver for CPU images.
pub(crate) struct HostBuffer {
    pub raw: sys::NV_ENC_INPUT_PTR,
    pub size: (u32, u32),
}

// SAFETY: the pointer is only used with the encoder that owns it.
unsafe impl Send for HostBuffer {}

impl HostBuffer {
    pub fn new(handle: &Handle, size: (u32, u32), format: PixelFormat) -> Result<Self, Error> {
        let mut raw = sys::NV_ENC_CREATE_INPUT_BUFFER {
            version: sys::NV_ENC_CREATE_INPUT_BUFFER_VER.of(handle.api),
            width: size.0,
            height: size.1,
            bufferFmt: raw_format(format),
            ..Default::default()
        };
        call!(handle, nvEncCreateInputBuffer, &mut raw)?;
        Ok(Self {
            raw: raw.inputBuffer,
            size,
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
        for index in 0..format.planes() {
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
