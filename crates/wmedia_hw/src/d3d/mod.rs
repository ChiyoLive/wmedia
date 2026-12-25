//! Adapters, devices and textures of Direct3D, shared by all codecs.
//!
//! [adapters] lists what Windows offers. [Device] is the application's own
//! device or a new one on a chosen adapter, and [Texture] is a picture on it
//! that moves between decoders, encoders and drawing without a copy.
mod event;
mod frame;

pub(crate) use event::Event;
pub(crate) use frame::Lease;
pub use frame::{Download, Frame};

use std::{ffi::c_void, fmt};
use windows::{
    Win32::{
        Foundation::{HMODULE, LUID},
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0},
            Direct3D11::{
                D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
                D3D11CreateDevice, ID3D11Device, ID3D11Texture2D,
            },
            Direct3D12::{
                D3D12_HEAP_FLAG_NONE, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE, D3D12_RESOURCE_DESC,
                D3D12_RESOURCE_DIMENSION_BUFFER, D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                D3D12_RESOURCE_STATES, D3D12_TEXTURE_LAYOUT_ROW_MAJOR, D3D12CreateDevice,
                ID3D12Device, ID3D12Fence, ID3D12Resource,
            },
            Dxgi::{
                Common::{
                    DXGI_FORMAT, DXGI_FORMAT_AYUV, DXGI_FORMAT_B8G8R8A8_TYPELESS,
                    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB, DXGI_FORMAT_NV12,
                    DXGI_FORMAT_P010, DXGI_FORMAT_R8G8B8A8_TYPELESS, DXGI_FORMAT_R8G8B8A8_UNORM,
                    DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, DXGI_FORMAT_R10G10B10A2_TYPELESS,
                    DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_SAMPLE_DESC,
                },
                CreateDXGIFactory1, DXGI_ERROR_NOT_FOUND, IDXGIAdapter1, IDXGIDevice,
                IDXGIFactory1,
            },
        },
    },
    core::Interface as _,
};
use wmedia_core::PixelFormat;

/// Problems with an adapter or device, independent of the codec.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// No adapter has this LUID.
    NoAdapter,
    /// The GPU was reset, removed or its driver was updated. Create a new device.
    Lost,
    /// The texture belongs to another device.
    OtherDevice,
    /// A Direct3D or Windows call failed.
    Windows {
        /// The failed operation.
        call: &'static str,
        /// HRESULT.
        code: i32,
        /// Description from Windows.
        detail: String,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoAdapter => f.write_str("the graphics adapter does not exist"),
            Self::Lost => f.write_str("the GPU was reset or removed"),
            Self::OtherDevice => f.write_str("the texture belongs to another device"),
            Self::Windows { call, code, detail } => {
                write!(f, "{call} failed with {code:#010x}: {detail}")
            }
        }
    }
}

impl std::error::Error for Error {}

pub(crate) fn failed(call: &'static str) -> impl FnOnce(windows::core::Error) -> Error {
    move |error| Error::Windows {
        call,
        code: error.code().0,
        detail: error.message(),
    }
}

/// Create a buffer in memory that the processor can reach.
pub(crate) fn buffer(
    device: &ID3D12Device,
    heap: D3D12_HEAP_TYPE,
    bytes: u64,
    state: D3D12_RESOURCE_STATES,
) -> Result<ID3D12Resource, Error> {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: heap,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut buffer = None;
    // SAFETY: the descriptions are complete and the output is valid.
    unsafe {
        device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut buffer)
    }
    .map_err(failed("CreateCommittedResource"))?;
    buffer.ok_or(Error::Lost)
}

/// Version of Direct3D.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Interface {
    /// Direct3D 11.
    D3d11,
    /// Direct3D 12.
    D3d12,
}

/// Graphics adapter found by [adapters].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Adapter {
    /// Name reported by Windows.
    pub name: String,
    /// Identifies the adapter for [Device::on_adapter] until the next restart.
    pub luid: i64,
    /// PCI vendor, such as 0x10de for NVIDIA, 0x1002 for AMD and 0x8086 for Intel.
    pub vendor: u32,
    /// Driver version in the numbering of Windows, if there is one.
    pub driver: Option<[u16; 4]>,
}

/// List all adapters in the order of Windows, which puts the one with the
/// primary display first.
pub fn adapters() -> Result<Vec<Adapter>, Error> {
    list()?.iter().map(describe).collect()
}

fn list() -> Result<Vec<IDXGIAdapter1>, Error> {
    // SAFETY: plain factory creation.
    let factory: IDXGIFactory1 =
        unsafe { CreateDXGIFactory1() }.map_err(failed("CreateDXGIFactory1"))?;
    let mut found = Vec::new();
    loop {
        // SAFETY: the factory is a live COM object.
        match unsafe { factory.EnumAdapters1(found.len() as u32) } {
            Ok(adapter) => found.push(adapter),
            Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => return Ok(found),
            Err(e) => return Err(failed("EnumAdapters1")(e)),
        }
    }
}

fn describe(adapter: &IDXGIAdapter1) -> Result<Adapter, Error> {
    // SAFETY: the adapter is a live COM object.
    let desc = unsafe { adapter.GetDesc1() }.map_err(failed("GetDesc1"))?;
    // SAFETY: the adapter is a live COM object.
    let driver = unsafe { adapter.CheckInterfaceSupport(&IDXGIDevice::IID) }.ok();
    let name = desc.Description;
    let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    Ok(Adapter {
        name: String::from_utf16_lossy(&name[..end]),
        luid: join(desc.AdapterLuid),
        vendor: desc.VendorId,
        driver: driver.map(|n| [48, 32, 16, 0].map(|shift| (n >> shift) as u16)),
    })
}

fn join(luid: LUID) -> i64 {
    (i64::from(luid.HighPart) << 32) | i64::from(luid.LowPart)
}

/// A Direct3D device. Cloning it refers to the same device.
#[derive(Clone, Debug)]
pub enum Device {
    /// Direct3D 11. Codecs switch its multithread protection on, because
    /// they also use the immediate context.
    D3d11(ID3D11Device),
    /// Direct3D 12.
    D3d12(ID3D12Device),
}

impl Device {
    /// Create a device on an adapter from [adapters].
    pub fn on_adapter(luid: i64, interface: Interface) -> Result<Self, Error> {
        for adapter in list()? {
            // SAFETY: the adapter is a live COM object.
            let desc = unsafe { adapter.GetDesc1() }.map_err(failed("GetDesc1"))?;
            if join(desc.AdapterLuid) == luid {
                return match interface {
                    Interface::D3d11 => create11(&adapter),
                    Interface::D3d12 => create12(&adapter),
                };
            }
        }
        Err(Error::NoAdapter)
    }

    /// Version of Direct3D.
    pub fn interface(&self) -> Interface {
        match self {
            Self::D3d11(_) => Interface::D3d11,
            Self::D3d12(_) => Interface::D3d12,
        }
    }

    pub(crate) fn raw(&self) -> *mut c_void {
        match self {
            Self::D3d11(device) => device.as_raw(),
            Self::D3d12(device) => device.as_raw(),
        }
    }

    /// Whether the GPU disappeared. Create a new device then. The call only
    /// reads a stored state.
    pub fn lost(&self) -> bool {
        // SAFETY: the device is a live COM object.
        unsafe {
            match self {
                Self::D3d11(device) => device.GetDeviceRemovedReason(),
                Self::D3d12(device) => device.GetDeviceRemovedReason(),
            }
        }
        .is_err()
    }
}

fn create11(adapter: &IDXGIAdapter1) -> Result<Device, Error> {
    let mut device = None;
    // SAFETY: the adapter is live and the output pointer is valid for one write.
    unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
    }
    .map_err(failed("D3D11CreateDevice"))?;
    device.map(Device::D3d11).ok_or(Error::Lost)
}

fn create12(adapter: &IDXGIAdapter1) -> Result<Device, Error> {
    let mut device = None;
    // SAFETY: the adapter is live and the output pointer is valid for one write.
    unsafe { D3D12CreateDevice(adapter, D3D_FEATURE_LEVEL_11_0, &mut device) }
        .map_err(failed("D3D12CreateDevice"))?;
    device.map(Device::D3d12).ok_or(Error::Lost)
}

/// A picture in GPU memory. Cloning it refers to the same memory.
///
/// Codecs read textures in place, so the content must stay until the codec
/// reports that it no longer uses the texture.
#[derive(Clone, Debug)]
pub enum Texture {
    /// Direct3D 11.
    D3d11 {
        /// Texture with the size of the picture.
        texture: ID3D11Texture2D,
        /// Subresource index for texture arrays.
        subresource: u32,
    },
    /// Direct3D 12. The texture must be in the common state when the fence
    /// reaches the value.
    D3d12 {
        /// Texture with the size of the picture.
        texture: ID3D12Resource,
        /// Fence signalled by the queue that writes the texture.
        fence: ID3D12Fence,
        /// The content is ready once the fence reaches this value. Readers
        /// wait for it on the GPU.
        value: u64,
    },
}

/// Memory that a [Texture] refers to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct TextureId(*mut c_void, u32);

// SAFETY: the pointer is only compared.
unsafe impl Send for TextureId {}

impl TextureId {
    /// The COM object, valid as long as the texture is kept.
    pub fn object(self) -> *mut c_void {
        self.0
    }

    pub fn subresource(self) -> u32 {
        self.1
    }
}

impl Texture {
    pub(crate) fn id(&self) -> TextureId {
        match self {
            Self::D3d11 {
                texture,
                subresource,
            } => TextureId(texture.as_raw(), *subresource),
            Self::D3d12 { texture, .. } => TextureId(texture.as_raw(), 0),
        }
    }

    /// Width and height, if the texture belongs to the device and holds one
    /// picture with this format.
    pub(crate) fn size(&self, device: &Device, format: PixelFormat) -> Option<(u32, u32)> {
        match (self, device) {
            (
                Self::D3d11 {
                    texture,
                    subresource,
                },
                Device::D3d11(device),
            ) => {
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                // SAFETY: the texture is a live COM object and the output is valid.
                let owner = unsafe {
                    texture.GetDesc(&mut desc);
                    texture.GetDevice()
                };
                let levels = desc.MipLevels.max(1);
                let fits = owner.is_ok_and(|owner| owner.as_raw() == device.as_raw())
                    && formats(format).contains(&desc.Format)
                    && subresource % levels == 0
                    && subresource / levels < desc.ArraySize
                    && desc.SampleDesc.Count == 1;
                fits.then_some((desc.Width, desc.Height))
            }
            (Self::D3d12 { texture, fence, .. }, Device::D3d12(device)) => {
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
                let fits = mine
                    && desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
                    && formats(format).contains(&desc.Format)
                    && desc.SampleDesc.Count == 1;
                fits.then_some((desc.Width as u32, desc.Height))
            }
            _ => None,
        }
    }
}

/// Texture formats that hold this layout.
fn formats(format: PixelFormat) -> &'static [DXGI_FORMAT] {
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

#[test]
fn every_adapter_opens_in_both_interfaces_or_says_why() {
    assert_eq!(
        Device::on_adapter(-1, Interface::D3d12).err(),
        Some(Error::NoAdapter)
    );
    for adapter in adapters().unwrap() {
        for interface in [Interface::D3d11, Interface::D3d12] {
            match Device::on_adapter(adapter.luid, interface) {
                Ok(device) => {
                    assert_eq!(device.interface(), interface);
                    assert!(!device.lost());
                }
                Err(error) => assert!(matches!(error, Error::Windows { .. }), "{error}"),
            }
        }
    }
}
