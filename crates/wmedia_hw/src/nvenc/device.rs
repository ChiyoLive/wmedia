//! Adapters, devices and driver sessions before encoding starts.
use super::{
    ApiVersion, Error, H264Config, Preset, Profile, Tuning, api::Handle, api::call,
    config::raw_format, error::windows_error, sys,
};
use std::ffi::c_void;
use windows::{
    Win32::{
        Foundation::{HMODULE, LUID},
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0},
            Direct3D11::{
                D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice,
                ID3D11Device, ID3D11Multithread,
            },
            Direct3D12::ID3D12Device,
            Dxgi::{
                CreateDXGIFactory1, DXGI_ERROR_NOT_FOUND, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1,
            },
        },
    },
    core::Interface,
};
use wmedia_core::PixelFormat;

const NVIDIA: u32 = 0x10de;

/// The Direct3D device whose textures are encoded.
#[derive(Clone, Debug)]
pub enum Device {
    /// Accepts CPU images and textures of this device. Multithread protection
    /// is switched on, because the driver also uses the immediate context.
    D3d11(ID3D11Device),
    /// Accepts textures of this device together with a fence.
    D3d12(ID3D12Device),
}

impl Device {
    /// Create a Direct3D 11 device on an adapter from [probe], for CPU images.
    pub fn on_adapter(luid: i64) -> Result<Self, Error> {
        for adapter in adapters()? {
            // SAFETY: the adapter is a live COM object.
            let desc = unsafe { adapter.GetDesc1() }.map_err(windows_error("GetDesc1"))?;
            if join(desc.AdapterLuid) == luid {
                return create(&adapter);
            }
        }
        Err(Error::NoEncoder)
    }

    pub(crate) fn raw(&self) -> *mut c_void {
        match self {
            Self::D3d11(device) => device.as_raw(),
            Self::D3d12(device) => device.as_raw(),
        }
    }

    /// Whether the GPU disappeared. Both calls only read a stored state.
    pub(crate) fn lost(&self) -> bool {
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

fn join(luid: LUID) -> i64 {
    (i64::from(luid.HighPart) << 32) | i64::from(luid.LowPart)
}

fn adapters() -> Result<Vec<IDXGIAdapter1>, Error> {
    // SAFETY: plain factory creation.
    let factory: IDXGIFactory1 =
        unsafe { CreateDXGIFactory1() }.map_err(windows_error("CreateDXGIFactory1"))?;
    let mut found = Vec::new();
    loop {
        // SAFETY: the factory is a live COM object.
        match unsafe { factory.EnumAdapters1(found.len() as u32) } {
            Ok(adapter) => found.push(adapter),
            Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => return Ok(found),
            Err(e) => return Err(windows_error("EnumAdapters1")(e)),
        }
    }
}

fn create(adapter: &IDXGIAdapter1) -> Result<Device, Error> {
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
    .map_err(windows_error("D3D11CreateDevice"))?;
    device.map(Device::D3d11).ok_or(Error::NoEncoder)
}

/// An NVIDIA adapter found by [probe].
#[derive(Clone, Debug)]
pub struct Gpu {
    /// Name reported by Windows.
    pub name: String,
    /// Identifies the adapter for [Device::on_adapter] until the next restart.
    pub luid: i64,
    /// Driver version in NVIDIA's numbering, such as 610.88.
    pub driver: Option<String>,
    /// H.264 abilities, or why no session could be opened.
    pub h264: Result<Capabilities, Error>,
}

/// List the NVIDIA adapters with the interface version and H.264 abilities.
/// Each entry briefly opens a session, so entries can report [Error::SessionLimit].
pub fn probe() -> Result<Vec<Gpu>, Error> {
    let api = ApiVersion::newest()?;
    let mut found = Vec::new();
    for adapter in adapters()? {
        // SAFETY: the adapter is a live COM object.
        let desc = unsafe { adapter.GetDesc1() }.map_err(windows_error("GetDesc1"))?;
        if desc.VendorId != NVIDIA {
            continue;
        }
        let name = desc.Description;
        let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        // SAFETY: the adapter is a live COM object.
        let version = unsafe { adapter.CheckInterfaceSupport(&IDXGIDevice::IID) }.ok();
        found.push(Gpu {
            name: String::from_utf16_lossy(&name[..end]),
            luid: join(desc.AdapterLuid),
            driver: version.map(nvidia_version),
            h264: create(&adapter)
                .and_then(|device| Nvenc::open_with(device, api))
                .map(|session| session.capabilities),
        });
    }
    if found.is_empty() {
        return Err(Error::NoEncoder);
    }
    Ok(found)
}

/// Windows shows 32.0.16.1088 for driver 610.88. The last five digits count.
fn nvidia_version(version: i64) -> String {
    let (build, revision) = ((version >> 16) & 0xffff, version & 0xffff);
    let digits = build % 10 * 10000 + revision;
    format!("{}.{:02}", digits / 100, digits % 100)
}

/// An open driver session that is not encoding yet.
pub struct Nvenc {
    pub(crate) handle: Handle,
    pub(crate) device: Device,
    pub(crate) capabilities: Capabilities,
}

impl Nvenc {
    /// Open a session with the newest interface version that the driver and
    /// this crate share.
    pub fn open(device: Device) -> Result<Self, Error> {
        Self::open_with(device, ApiVersion::newest()?)
    }

    /// Open a session with a chosen interface version.
    pub fn open_with(device: Device, api: ApiVersion) -> Result<Self, Error> {
        if let Device::D3d11(d3d) = &device {
            let guard: ID3D11Multithread =
                d3d.cast().map_err(windows_error("ID3D11Multithread"))?;
            // SAFETY: the device is a live COM object.
            let _ = unsafe { guard.SetMultithreadProtected(true) };
        }
        // SAFETY: the device is a live COM object, and the session is stored
        // next to a reference to it and closed first.
        let handle = unsafe { Handle::open(api, device.raw()) }?;
        let mut count = 0;
        call!(handle, nvEncGetEncodeGUIDCount, &mut count)?;
        let mut codecs = vec![sys::GUID::default(); count as usize];
        call!(
            handle,
            nvEncGetEncodeGUIDs,
            codecs.as_mut_ptr(),
            count,
            &mut count
        )?;
        codecs.truncate(count as usize);
        if !codecs.contains(&sys::NV_ENC_CODEC_H264_GUID) {
            return Err(Error::Unsupported { setting: "H.264" });
        }
        let capabilities = Capabilities::read(&handle)?;
        Ok(Self {
            handle,
            device,
            capabilities,
        })
    }

    /// Interface version of this session.
    pub fn api(&self) -> ApiVersion {
        self.handle.api
    }

    /// H.264 abilities of the GPU.
    pub fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    /// The driver's settings for a preset. Edit them before [Self::encoder].
    pub fn preset(
        &self,
        preset: Preset,
        tuning: Tuning,
        input: PixelFormat,
    ) -> Result<H264Config, Error> {
        let api = self.handle.api;
        let mut raw = Box::new(sys::NV_ENC_PRESET_CONFIG {
            version: sys::NV_ENC_PRESET_CONFIG_VER.of(api),
            ..Default::default()
        });
        raw.presetCfg.version = sys::NV_ENC_CONFIG_VER.of(api);
        call!(
            self.handle,
            nvEncGetEncodePresetConfigEx,
            sys::NV_ENC_CODEC_H264_GUID,
            preset.guid(),
            tuning.raw(),
            &mut *raw,
        )?;
        let mut config = H264Config::read(preset, tuning, Box::new(raw.presetCfg))?;
        config.set_input(input);
        Ok(config)
    }
}

/// Values of one capability query.
trait Value {
    fn from_raw(raw: i32) -> Self;
}
impl Value for bool {
    fn from_raw(raw: i32) -> Self {
        raw != 0
    }
}
impl Value for u32 {
    fn from_raw(raw: i32) -> Self {
        raw.max(0) as u32
    }
}

macro_rules! capabilities {
    ($($(#[$doc:meta])* $name:ident: $kind:ty = $cap:ident $(since $since:ident)?,)+) => {
        /// What the GPU can do with H.264. A field is off or zero when the
        /// session's interface version cannot ask for it.
        #[derive(Clone, Debug, PartialEq)]
        #[non_exhaustive]
        pub struct Capabilities {
            /// Interface version of the session that was asked.
            pub api: ApiVersion,
            /// Input formats for H.264.
            pub formats: Vec<PixelFormat>,
            /// Selectable profiles.
            pub profiles: Vec<Profile>,
            $($(#[$doc])* pub $name: $kind,)+
        }

        impl Capabilities {
            fn read(handle: &Handle) -> Result<Self, Error> {
                Ok(Self {
                    api: handle.api,
                    formats: formats(handle)?,
                    profiles: profiles(handle)?,
                    $($name: {
                        let asked = [$(ApiVersion::$since)?].into_iter().all(|v: ApiVersion| handle.api >= v);
                        <$kind>::from_raw(if asked { capability(handle, sys::$cap)? } else { 0 })
                    },)+
                })
            }
        }
    };
}

capabilities! {
    /// Encoder engines on the GPU.
    engines: u32 = NV_ENC_CAPS_NUM_ENCODER_ENGINES,
    /// Smallest width.
    min_width: u32 = NV_ENC_CAPS_WIDTH_MIN,
    /// Smallest height.
    min_height: u32 = NV_ENC_CAPS_HEIGHT_MIN,
    /// Largest width.
    max_width: u32 = NV_ENC_CAPS_WIDTH_MAX,
    /// Largest height.
    max_height: u32 = NV_ENC_CAPS_HEIGHT_MAX,
    /// Largest number of 16×16 blocks in a picture.
    max_blocks: u32 = NV_ENC_CAPS_MB_NUM_MAX,
    /// Largest number of 16×16 blocks per second over all sessions.
    max_blocks_per_second: u32 = NV_ENC_CAPS_MB_PER_SEC_MAX,
    /// Lowest level_idc.
    min_level: u32 = NV_ENC_CAPS_LEVEL_MIN,
    /// Highest level_idc.
    max_level: u32 = NV_ENC_CAPS_LEVEL_MAX,
    /// Bit mask of rate control modes. Bit 0 is VBR and bit 1 is CBR. Constant QP always works.
    rate_modes: u32 = NV_ENC_CAPS_SUPPORTED_RATECONTROL_MODES,
    /// Choice of VBV size.
    custom_vbv: bool = NV_ENC_CAPS_SUPPORT_CUSTOM_VBV_BUF_SIZE,
    /// Lookahead.
    lookahead: bool = NV_ENC_CAPS_SUPPORT_LOOKAHEAD,
    /// Highest lookahead level.
    max_lookahead_level: u32 = NV_ENC_CAPS_SUPPORT_LOOKAHEAD_LEVEL,
    /// Temporal adaptive quantization.
    temporal_aq: bool = NV_ENC_CAPS_SUPPORT_TEMPORAL_AQ,
    /// Emphasis maps.
    emphasis_map: bool = NV_ENC_CAPS_SUPPORT_EMPHASIS_LEVEL_MAP,
    /// Largest number of consecutive B pictures.
    max_b_frames: u32 = NV_ENC_CAPS_NUM_MAX_BFRAMES,
    /// Bit mask of B reference modes. 1 is each, 2 is middle, 4 is hierarchical.
    b_reference: u32 = NV_ENC_CAPS_SUPPORT_BFRAME_REF_MODE,
    /// B pictures that refer only to the past.
    unidirectional_b: bool = NV_ENC_CAPS_SUPPORT_UNIDIRECTIONAL_B,
    /// Choice of the number of references per list.
    multiple_references: bool = NV_ENC_CAPS_SUPPORT_MULTIPLE_REF_FRAMES,
    /// Largest number of long-term references.
    max_long_term: u32 = NV_ENC_CAPS_NUM_MAX_LTR_FRAMES,
    /// Dropping lost pictures from the references.
    reference_invalidation: bool = NV_ENC_CAPS_SUPPORT_REF_PIC_INVALIDATION,
    /// Weighted prediction.
    weighted_prediction: bool = NV_ENC_CAPS_SUPPORT_WEIGHTED_PREDICTION,
    /// Largest number of temporal layers.
    max_temporal_layers: u32 = NV_ENC_CAPS_NUM_MAX_TEMPORAL_LAYERS,
    /// Temporal scalability syntax.
    temporal_svc: bool = NV_ENC_CAPS_SUPPORT_TEMPORAL_SVC,
    /// Hierarchical P pictures.
    hierarchical_p: bool = NV_ENC_CAPS_SUPPORT_HIERARCHICAL_PFRAMES,
    /// Hierarchical B pictures.
    hierarchical_b: bool = NV_ENC_CAPS_SUPPORT_HIERARCHICAL_BFRAMES,
    /// Gradual intra refresh.
    intra_refresh: bool = NV_ENC_CAPS_SUPPORT_INTRA_REFRESH,
    /// Intra refresh without additional slices.
    single_slice_intra_refresh: bool = NV_ENC_CAPS_SINGLE_SLICE_INTRA_REFRESH,
    /// Temporal noise filter.
    temporal_filter: bool = NV_ENC_CAPS_SUPPORT_TEMPORAL_FILTER,
    /// CABAC entropy coding.
    cabac: bool = NV_ENC_CAPS_SUPPORT_CABAC,
    /// Adaptive 8×8 transform.
    adaptive_transform: bool = NV_ENC_CAPS_SUPPORT_ADAPTIVE_TRANSFORM,
    /// Direct prediction modes in B pictures.
    direct_modes: bool = NV_ENC_CAPS_SUPPORT_BDIRECT_MODE,
    /// Flexible macroblock ordering.
    fmo: bool = NV_ENC_CAPS_SUPPORT_FMO,
    /// Quarter-pixel motion.
    quarter_pixel: bool = NV_ENC_CAPS_SUPPORT_QPELMV,
    /// Changing the size of slices with each picture.
    dynamic_slices: bool = NV_ENC_CAPS_SUPPORT_DYNAMIC_SLICE_MODE,
    /// Pictures with independent slices.
    constrained_encoding: bool = NV_ENC_CAPS_SUPPORT_CONSTRAINED_ENCODING,
    /// Grey pictures.
    monochrome: bool = NV_ENC_CAPS_SUPPORT_MONOCHROME,
    /// Lossless coding.
    lossless: bool = NV_ENC_CAPS_SUPPORT_LOSSLESS_ENCODE,
    /// Ten-bit coding.
    ten_bit: bool = NV_ENC_CAPS_SUPPORT_10BIT_ENCODE,
    /// 4:2:2 chroma.
    yuv422: bool = NV_ENC_CAPS_SUPPORT_YUV422_ENCODE since V13_0,
    /// 4:4:4 chroma.
    yuv444: bool = NV_ENC_CAPS_SUPPORT_YUV444_ENCODE,
    /// Statistics for each 16×16 block.
    block_statistics: bool = NV_ENC_CAPS_OUTPUT_BLOCK_STATS,
    /// Statistics for each row of blocks.
    row_statistics: bool = NV_ENC_CAPS_OUTPUT_ROW_STATS,
    /// Changing the picture size while encoding.
    change_size: bool = NV_ENC_CAPS_SUPPORT_DYN_RES_CHANGE,
    /// Changing the bitrate while encoding.
    change_bitrate: bool = NV_ENC_CAPS_SUPPORT_DYN_BITRATE_CHANGE,
    /// Changing the rate control mode while encoding.
    change_rate_mode: bool = NV_ENC_CAPS_SUPPORT_DYN_RCMODE_CHANGE,
    /// Changing to constant QP while encoding.
    change_to_constant_qp: bool = NV_ENC_CAPS_SUPPORT_DYN_FORCE_CONSTQP,
    /// Completion events.
    events: bool = NV_ENC_CAPS_ASYNC_ENCODE_SUPPORT,
    /// Field coding, not offered by the safe interface. 1 is fields, 2 adds interlaced frames.
    interlaced: u32 = NV_ENC_CAPS_SUPPORT_FIELD_ENCODING,
    /// Stereo multiview coding, not offered by the safe interface.
    stereo_mvc: bool = NV_ENC_CAPS_SUPPORT_STEREO_MVC,
    /// Separately coded colour planes, not offered by the safe interface.
    separate_planes: bool = NV_ENC_CAPS_SEPARATE_COLOUR_PLANE,
    /// Output of single slices, not offered by the safe interface.
    slice_output: bool = NV_ENC_CAPS_SUPPORT_SUBFRAME_READBACK,
    /// Motion estimation alone, not offered by the safe interface. 1 is I and P, 2 adds B.
    motion_only: u32 = NV_ENC_CAPS_SUPPORT_MEONLY_MODE,
    /// Encoding a picture repeatedly from a saved state, not offered by the safe interface.
    saved_states: bool = NV_ENC_CAPS_DISABLE_ENC_STATE_ADVANCE,
    /// Output of reconstructed pictures, not offered by the safe interface.
    reconstruction: bool = NV_ENC_CAPS_OUTPUT_RECON_SURFACE,
}

fn capability(handle: &Handle, cap: sys::NV_ENC_CAPS) -> Result<i32, Error> {
    let mut query = sys::NV_ENC_CAPS_PARAM {
        version: sys::NV_ENC_CAPS_PARAM_VER.of(handle.api),
        capsToQuery: cap,
        ..Default::default()
    };
    let mut value = 0;
    call!(
        handle,
        nvEncGetEncodeCaps,
        sys::NV_ENC_CODEC_H264_GUID,
        &mut query,
        &mut value
    )?;
    Ok(value)
}

fn formats(handle: &Handle) -> Result<Vec<PixelFormat>, Error> {
    let codec = sys::NV_ENC_CODEC_H264_GUID;
    let mut count = 0;
    call!(handle, nvEncGetInputFormatCount, codec, &mut count)?;
    let mut raw = vec![0; count as usize];
    call!(
        handle,
        nvEncGetInputFormats,
        codec,
        raw.as_mut_ptr(),
        count,
        &mut count
    )?;
    raw.truncate(count as usize);
    // Formats without a safe name are left out.
    Ok(PixelFormat::ALL
        .into_iter()
        .filter(|&f| raw.contains(&raw_format(f)))
        .collect())
}

fn profiles(handle: &Handle) -> Result<Vec<Profile>, Error> {
    let codec = sys::NV_ENC_CODEC_H264_GUID;
    let mut count = 0;
    call!(handle, nvEncGetEncodeProfileGUIDCount, codec, &mut count)?;
    let mut raw = vec![sys::GUID::default(); count as usize];
    call!(
        handle,
        nvEncGetEncodeProfileGUIDs,
        codec,
        raw.as_mut_ptr(),
        count,
        &mut count
    )?;
    raw.truncate(count as usize);
    Ok(raw.into_iter().filter_map(Profile::from_guid).collect())
}

#[test]
fn windows_and_nvidia_driver_numbers() {
    let parts = |a: i64, b: i64, c: i64, d: i64| (a << 48) | (b << 32) | (c << 16) | d;
    assert_eq!(nvidia_version(parts(32, 0, 16, 1088)), "610.88");
    assert_eq!(nvidia_version(parts(31, 0, 15, 5176)), "551.76");
    assert_eq!(nvidia_version(parts(32, 0, 15, 7000)), "570.00");
}
