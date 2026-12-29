//! Loading Media Foundation at run time. The N editions of Windows lack it,
//! and a program that links to it would not start there.
use super::{Error, failed};
use std::sync::OnceLock;
use windows::{
    Win32::{
        Media::MediaFoundation::{
            IMFActivate, IMFMediaBuffer, IMFMediaType, IMFSample, MF_VERSION, MFSTARTUP_LITE,
            MFT_ENUM_FLAG, MFT_REGISTER_TYPE_INFO,
        },
        System::{
            Com::{CoIncrementMTAUsage, CoTaskMemFree},
            LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
        },
    },
    core::{GUID, HRESULT, PCSTR, s, w},
};

type Startup = unsafe extern "system" fn(u32, u32) -> HRESULT;
type Enumerate = unsafe extern "system" fn(
    GUID,
    MFT_ENUM_FLAG,
    *const MFT_REGISTER_TYPE_INFO,
    *const MFT_REGISTER_TYPE_INFO,
    *mut *mut Option<IMFActivate>,
    *mut u32,
) -> HRESULT;
type Create<T> = unsafe extern "system" fn(*mut Option<T>) -> HRESULT;
type CreateBuffer = unsafe extern "system" fn(u32, *mut Option<IMFMediaBuffer>) -> HRESULT;
type Function = unsafe extern "system" fn() -> isize;

/// Media Foundation, started for the rest of the process.
pub(super) struct Library {
    enumerate: Enumerate,
    media_type: Create<IMFMediaType>,
    sample: Create<IMFSample>,
    buffer: CreateBuffer,
}

/// Load and start it once. Failures are not remembered, because the optional
/// feature can be installed while the application runs.
pub(super) fn library() -> Result<&'static Library, Error> {
    static LOADED: OnceLock<Library> = OnceLock::new();
    if let Some(library) = LOADED.get() {
        return Ok(library);
    }
    // SAFETY: only the copy of Windows in System32 is loaded.
    let module = unsafe { LoadLibraryExW(w!("mfplat.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
        .map_err(|_| Error::Missing)?;
    let find = |name: PCSTR| {
        // SAFETY: the module stays loaded and the name is a terminated literal.
        unsafe { GetProcAddress(module, name) }.ok_or(Error::Missing)
    };
    let startup = find(s!("MFStartup"))?;
    let enumerate = find(s!("MFTEnumEx"))?;
    let media_type = find(s!("MFCreateMediaType"))?;
    let sample = find(s!("MFCreateSample"))?;
    let buffer = find(s!("MFCreateMemoryBuffer"))?;
    // SAFETY: the signatures come from mfapi.h and mftransform.h.
    let (startup, library) = unsafe {
        (
            std::mem::transmute::<Function, Startup>(startup),
            Library {
                enumerate: std::mem::transmute::<Function, Enumerate>(enumerate),
                media_type: std::mem::transmute::<Function, Create<IMFMediaType>>(media_type),
                sample: std::mem::transmute::<Function, Create<IMFSample>>(sample),
                buffer: std::mem::transmute::<Function, CreateBuffer>(buffer),
            },
        )
    };
    // The calling thread need not have initialized COM. This keeps the
    // multithreaded apartment alive, which such threads belong to.
    // SAFETY: a plain call. The cookie is only needed to undo it.
    unsafe { CoIncrementMTAUsage() }.map_err(failed("CoIncrementMTAUsage"))?;
    // SAFETY: the function was just loaded. Some N editions have a library
    // whose functions only fail.
    unsafe { startup(MF_VERSION, MFSTARTUP_LITE) }
        .ok()
        .map_err(|_| Error::Missing)?;
    Ok(LOADED.get_or_init(|| library))
}

fn created<T>(
    call: &'static str,
    create: impl FnOnce(*mut Option<T>) -> HRESULT,
) -> Result<T, Error> {
    let mut object = None;
    create(&mut object).ok().map_err(failed(call))?;
    object.ok_or(Error::Missing)
}

impl Library {
    pub fn media_type(&self) -> Result<IMFMediaType, Error> {
        // SAFETY: the output pointer is valid.
        created("MFCreateMediaType", |out| unsafe { (self.media_type)(out) })
    }

    pub fn sample(&self) -> Result<IMFSample, Error> {
        // SAFETY: the output pointer is valid.
        created("MFCreateSample", |out| unsafe { (self.sample)(out) })
    }

    pub fn buffer(&self, size: usize) -> Result<IMFMediaBuffer, Error> {
        let size = u32::try_from(size).map_err(|_| Error::Invalid {
            setting: "input",
            reason: "larger than 4 GB",
        })?;
        // SAFETY: the output pointer is valid.
        created("MFCreateMemoryBuffer", |out| unsafe {
            (self.buffer)(size, out)
        })
    }

    /// Registered transforms that read `input` and write `output`.
    pub fn transforms(
        &self,
        category: GUID,
        flags: MFT_ENUM_FLAG,
        input: Option<MFT_REGISTER_TYPE_INFO>,
        output: Option<MFT_REGISTER_TYPE_INFO>,
    ) -> Result<Vec<IMFActivate>, Error> {
        let pointer = |info: &Option<MFT_REGISTER_TYPE_INFO>| {
            info.as_ref().map_or(std::ptr::null(), std::ptr::from_ref)
        };
        let (mut list, mut count) = (std::ptr::null_mut(), 0);
        // SAFETY: all pointers are valid during the call.
        unsafe {
            (self.enumerate)(
                category,
                flags,
                pointer(&input),
                pointer(&output),
                &mut list,
                &mut count,
            )
        }
        .ok()
        .map_err(failed("MFTEnumEx"))?;
        if list.is_null() {
            return Ok(Vec::new());
        }
        // SAFETY: the function returned this many objects, which now belong to
        // us, in an array that we have to free.
        let found = unsafe {
            let found = std::slice::from_raw_parts_mut(list, count as usize)
                .iter_mut()
                .filter_map(Option::take)
                .collect();
            CoTaskMemFree(Some(list.cast()));
            found
        };
        Ok(found)
    }
}
