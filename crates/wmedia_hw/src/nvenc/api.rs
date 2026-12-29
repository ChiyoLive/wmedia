//! Loading the driver library and choosing the API version.
use super::{Error, Status, sys};
use std::{
    ffi::{CStr, c_void},
    fmt,
    sync::{Mutex, MutexGuard, OnceLock, PoisonError},
};
use windows::{
    Win32::{
        Foundation::HMODULE,
        System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
    },
    core::{PCSTR, PCWSTR, s, w},
};

/// NVENC interface versions this crate can speak. All of them share one set of
/// structures, because later versions only gave meaning to reserved fields.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum ApiVersion {
    /// Video Codec SDK 12.2, Windows driver 551.76 or newer.
    V12_2,
    /// Video Codec SDK 13.0, Windows driver 570.0 or newer.
    V13_0,
    /// Video Codec SDK 13.1, Windows driver 610.0 or newer.
    V13_1,
}

impl ApiVersion {
    /// Every version, oldest first.
    pub const ALL: [Self; 3] = [Self::V12_2, Self::V13_0, Self::V13_1];

    /// Major and minor number.
    pub const fn number(self) -> (u32, u32) {
        match self {
            Self::V12_2 => (12, 2),
            Self::V13_0 => (13, 0),
            Self::V13_1 => (13, 1),
        }
    }

    /// Oldest Windows driver with this version.
    pub const fn windows_driver(self) -> &'static str {
        match self {
            Self::V12_2 => "551.76",
            Self::V13_0 => "570.0",
            Self::V13_1 => "610.0",
        }
    }

    /// The newest version that both this crate and the installed driver know.
    pub fn newest() -> Result<Self, Error> {
        Self::choose(driver_api()?)
    }

    fn choose(driver: (u32, u32)) -> Result<Self, Error> {
        Self::ALL
            .into_iter()
            .rev()
            .find(|v| v.number() <= driver)
            .ok_or(Error::DriverTooOld {
                supports: driver,
                needs: Self::ALL[0],
            })
    }

    pub(crate) const fn word(self) -> u32 {
        let (major, minor) = self.number();
        major | (minor << 24)
    }
}

impl fmt::Display for ApiVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (major, minor) = self.number();
        write!(f, "{major}.{minor}")
    }
}

/// Revision of one structure. The value written into the structure also names
/// the API version, so it is computed per session.
#[derive(Clone, Copy, Debug)]
pub struct StructVersion(u32);

impl StructVersion {
    pub(crate) const fn new(revision: u32, top_bit: bool) -> Self {
        Self((revision << 16) | (7 << 28) | ((top_bit as u32) << 31))
    }

    /// Content of the `version` field when speaking `api`.
    pub const fn of(self, api: ApiVersion) -> u32 {
        self.0 | api.word()
    }
}

struct Library {
    create: unsafe extern "system" fn(*mut sys::NV_ENCODE_API_FUNCTION_LIST) -> sys::NVENCSTATUS,
    newest: unsafe extern "system" fn(*mut u32) -> sys::NVENCSTATUS,
}

#[cfg(target_arch = "aarch64")]
const LIBRARY: PCWSTR = w!("nvEncodeAPI.dll");
#[cfg(not(target_arch = "aarch64"))]
const LIBRARY: PCWSTR = w!("nvEncodeAPI64.dll");

/// Loaded once and kept until the process ends. A missing library is looked
/// up again, since a driver can be installed while the application runs.
fn library() -> Result<&'static Library, Error> {
    static LOADED: OnceLock<Library> = OnceLock::new();
    if let Some(library) = LOADED.get() {
        return Ok(library);
    }
    // SAFETY: only the copy that the display driver puts into System32 is loaded.
    let module = unsafe { LoadLibraryExW(LIBRARY, None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
        .map_err(|_| Error::DriverMissing)?;
    let find = |module: HMODULE, name: PCSTR| {
        // SAFETY: the module stays loaded and the name is a terminated literal.
        unsafe { GetProcAddress(module, name) }.ok_or(Error::DriverMissing)
    };
    let create = find(module, s!("NvEncodeAPICreateInstance"))?;
    let newest = find(module, s!("NvEncodeAPIGetMaxSupportedVersion"))?;
    // SAFETY: both signatures come from nvEncodeAPI.h.
    let library = unsafe {
        Library {
            create: std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                unsafe extern "system" fn(
                    *mut sys::NV_ENCODE_API_FUNCTION_LIST,
                ) -> sys::NVENCSTATUS,
            >(create),
            newest: std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                unsafe extern "system" fn(*mut u32) -> sys::NVENCSTATUS,
            >(newest),
        }
    };
    Ok(LOADED.get_or_init(|| library))
}

/// Highest interface version of the installed driver, as major and minor number.
pub fn driver_api() -> Result<(u32, u32), Error> {
    let mut version = 0;
    // SAFETY: the pointer is valid for one write.
    let status = unsafe { (library()?.newest)(&mut version) };
    Status(status).check("NvEncodeAPIGetMaxSupportedVersion", String::new)?;
    Ok((version >> 4, version & 15))
}

/// The driver's functions for one interface version, for use with [sys].
/// Everything in this module is built on this table. Settings without a safe
/// wrapper are reachable through it.
pub fn functions(api: ApiVersion) -> Result<sys::NV_ENCODE_API_FUNCTION_LIST, Error> {
    let _guard = opening();
    table(api)
}

/// The driver remembers the version of the last function table for the whole
/// process. Opening a session with another version at that moment fails.
static OPENING: Mutex<()> = Mutex::new(());

/// Hold this while anything opens a session.
pub(crate) fn opening() -> MutexGuard<'static, ()> {
    OPENING.lock().unwrap_or_else(PoisonError::into_inner)
}

fn table(api: ApiVersion) -> Result<sys::NV_ENCODE_API_FUNCTION_LIST, Error> {
    let driver = driver_api()?;
    if api.number() > driver {
        return Err(Error::DriverTooOld {
            supports: driver,
            needs: api,
        });
    }
    let mut table = sys::NV_ENCODE_API_FUNCTION_LIST {
        version: sys::NV_ENCODE_API_FUNCTION_LIST_VER.of(api),
        ..Default::default()
    };
    // SAFETY: the table has the size and version that the driver expects.
    let status = unsafe { (library()?.create)(&mut table) };
    Status(status).check("NvEncodeAPICreateInstance", String::new)?;
    Ok(table)
}

/// An open driver session. Closing it frees everything the driver allocated for it.
pub(crate) struct Handle {
    pub api: ApiVersion,
    pub table: sys::NV_ENCODE_API_FUNCTION_LIST,
    pub encoder: *mut c_void,
}

// SAFETY: a session may move between threads. Callers borrow it mutably for
// every call that changes state, so calls never overlap.
unsafe impl Send for Handle {}

impl Handle {
    /// # Safety
    /// `device` must be a live Direct3D 11 or 12 device that outlives the session.
    pub unsafe fn open(api: ApiVersion, device: *mut c_void) -> Result<Self, Error> {
        let _guard = opening();
        let table = table(api)?;
        let mut params = sys::NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS {
            version: sys::NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER.of(api),
            deviceType: sys::NV_ENC_DEVICE_TYPE_DIRECTX,
            device,
            apiVersion: api.word(),
            ..Default::default()
        };
        // A failed call can still return a session, which Drop closes.
        let mut handle = Self {
            api,
            table,
            encoder: std::ptr::null_mut(),
        };
        let open = table.nvEncOpenEncodeSessionEx.ok_or(Error::DriverMissing)?;
        // SAFETY: the caller guarantees the device, the rest are valid local pointers.
        let status = Status(unsafe { open(&mut params, &mut handle.encoder) });
        match status.0 {
            // Drivers report the limit as a wrong client key. No key is sent
            // here, so the status has no other meaning.
            sys::NV_ENC_ERR_OUT_OF_MEMORY | sys::NV_ENC_ERR_INCOMPATIBLE_CLIENT_KEY => {
                Err(Error::SessionLimit)
            }
            sys::NV_ENC_ERR_NO_ENCODE_DEVICE | sys::NV_ENC_ERR_UNSUPPORTED_DEVICE => {
                Err(Error::NoEncoder)
            }
            _ => {
                status.check("NvEncOpenEncodeSessionEx", || handle.detail())?;
                Ok(handle)
            }
        }
    }

    /// What the driver says about the last failure.
    pub fn detail(&self) -> String {
        let Some(last) = self.table.nvEncGetLastErrorString else {
            return String::new();
        };
        if self.encoder.is_null() {
            return String::new();
        }
        // SAFETY: the session is open. The driver returns null or a terminated string.
        unsafe {
            let text = last(self.encoder);
            if text.is_null() {
                String::new()
            } else {
                CStr::from_ptr(text).to_string_lossy().trim().to_owned()
            }
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        if let (Some(destroy), false) = (self.table.nvEncDestroyEncoder, self.encoder.is_null()) {
            // SAFETY: the session is open and never used again.
            unsafe { destroy(self.encoder) };
        }
    }
}

/// Call a driver function on an open session and turn its status into a result.
macro_rules! call {
    ($handle:expr, $name:ident $(, $arg:expr)* $(,)?) => {{
        let handle: &$crate::nvenc::api::Handle = &$handle;
        match handle.table.$name {
            // SAFETY: the session is open and the caller passes initialized,
            // versioned structures that live for the call.
            Some(f) => $crate::nvenc::Status(unsafe { f(handle.encoder $(, $arg)*) })
                .check(stringify!($name), || handle.detail()),
            None => Err($crate::nvenc::Status($crate::nvenc::sys::NV_ENC_ERR_UNIMPLEMENTED)
                .error(stringify!($name), String::new())),
        }
    }};
}
pub(crate) use call;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_common_version_wins() {
        for (driver, expected) in [
            ((12, 2), ApiVersion::V12_2),
            ((13, 0), ApiVersion::V13_0),
            ((13, 1), ApiVersion::V13_1),
            ((13, 2), ApiVersion::V13_1),
            ((14, 0), ApiVersion::V13_1),
        ] {
            assert_eq!(ApiVersion::choose(driver).unwrap(), expected);
        }
        for driver in [(11, 1), (12, 1)] {
            assert!(matches!(
                ApiVersion::choose(driver),
                Err(Error::DriverTooOld { supports, needs: ApiVersion::V12_2 }) if supports == driver
            ));
        }
    }
}
