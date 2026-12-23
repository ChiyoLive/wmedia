use super::{ApiVersion, sys};
use std::fmt;

/// Why NVENC cannot do what was asked. Nothing here is retried or replaced
/// with another encoder or setting. The application decides what to do next.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// No NVIDIA driver with NVENC is installed.
    DriverMissing,
    /// The installed driver does not know the required interface version.
    DriverTooOld {
        /// Highest version the driver knows, as major and minor number.
        supports: (u32, u32),
        /// Version that is needed.
        needs: ApiVersion,
    },
    /// The computer has no NVIDIA adapter, or the chosen one has no encoder.
    NoEncoder,
    /// All encoder sessions the driver allows are in use, or it ran out of memory.
    SessionLimit,
    /// The setting exists only in a later interface version than the session uses.
    NeedsNewerApi {
        /// Name of the setting.
        setting: &'static str,
        /// First version with it.
        needs: ApiVersion,
        /// Version of this session.
        using: ApiVersion,
    },
    /// This GPU cannot encode with the setting.
    Unsupported {
        /// Name of the setting.
        setting: &'static str,
    },
    /// The value is invalid, or it conflicts with another setting.
    Invalid {
        /// Name of the setting.
        setting: &'static str,
        /// What is wrong with it.
        reason: &'static str,
    },
    /// The GPU was reset, removed or its driver was updated. Create a new device.
    DeviceLost,
    /// A Direct3D or Windows call failed.
    Windows {
        /// The failed operation.
        call: &'static str,
        /// HRESULT.
        code: i32,
        /// Description from Windows.
        detail: String,
    },
    /// The driver rejected a call.
    Driver {
        /// Function in the NVENC interface.
        call: &'static str,
        /// Status code.
        status: Status,
        /// Description from the driver, possibly empty.
        detail: String,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DriverMissing => f.write_str("no NVIDIA driver with NVENC is installed"),
            Self::DriverTooOld { supports, needs } => write!(
                f,
                "the NVIDIA driver supports NVENC {}.{} but {needs} is needed, install driver {} or newer",
                supports.0,
                supports.1,
                needs.windows_driver()
            ),
            Self::NoEncoder => f.write_str("no NVIDIA adapter with a hardware encoder"),
            Self::SessionLimit => {
                f.write_str("the driver allows no further encoder session or is out of memory")
            }
            Self::NeedsNewerApi {
                setting,
                needs,
                using,
            } => write!(
                f,
                "{setting} needs NVENC {needs} but the session uses {using}, install driver {} or newer",
                needs.windows_driver()
            ),
            Self::Unsupported { setting } => write!(f, "this GPU does not support {setting}"),
            Self::Invalid { setting, reason } => write!(f, "invalid {setting}: {reason}"),
            Self::DeviceLost => f.write_str("the GPU was reset or removed"),
            Self::Windows { call, code, detail } => {
                write!(f, "{call} failed with {code:#010x}: {detail}")
            }
            Self::Driver {
                call,
                status,
                detail,
            } => {
                write!(f, "{call} failed with {status}")?;
                if !detail.is_empty() {
                    write!(f, ": {detail}")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for Error {}

/// Status code of the NVENC interface.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Status(pub sys::NVENCSTATUS);

impl Status {
    pub(crate) fn check(
        self,
        call: &'static str,
        detail: impl FnOnce() -> String,
    ) -> Result<(), Error> {
        if self.0 == sys::NV_ENC_SUCCESS {
            Ok(())
        } else {
            Err(self.error(call, detail()))
        }
    }

    pub(crate) fn error(self, call: &'static str, detail: String) -> Error {
        Error::Driver {
            call,
            status: self,
            detail,
        }
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Indexed by the status codes of nvEncodeAPI.h.
        const NAMES: [&str; 27] = [
            "success",
            "no encode device",
            "unsupported device",
            "invalid encoder device",
            "invalid device",
            "device does not exist",
            "invalid pointer",
            "invalid event",
            "invalid parameter",
            "invalid call",
            "out of memory",
            "encoder not initialized",
            "unsupported parameter",
            "lock busy",
            "not enough buffer",
            "invalid version",
            "map failed",
            "need more input",
            "encoder busy",
            "event not registered",
            "generic error",
            "incompatible client key",
            "unimplemented",
            "resource register failed",
            "resource not registered",
            "resource not mapped",
            "need more output",
        ];
        let name = NAMES.get(self.0 as usize).unwrap_or(&"unknown status");
        write!(f, "{name} ({})", self.0)
    }
}

pub(crate) fn windows_error(call: &'static str) -> impl FnOnce(windows::core::Error) -> Error {
    move |error| Error::Windows {
        call,
        code: error.code().0,
        detail: error.message(),
    }
}
