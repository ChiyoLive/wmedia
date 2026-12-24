use std::fmt;

/// Why the encoder cannot do what was asked.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// The value is invalid, or it conflicts with another setting.
    Invalid {
        /// Name of the setting. Fields of
        /// [SearchTuning](crate::SearchTuning) appear with their path.
        setting: &'static str,
        /// What is wrong with it.
        reason: &'static str,
    },
    /// This build or platform cannot encode with the setting.
    Unsupported {
        /// Name of the setting.
        setting: &'static str,
    },
    /// The picture has no time where one is needed, does not come after the
    /// previous one, or its time does not fit the packet clock.
    Timestamp,
    /// Even the coarsest quantizer exceeds the available VBV budget.
    BufferExceeded,
    /// The system refused to start a thread.
    Threads,
    /// The encoder reached a state that should be impossible.
    Internal,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid { setting, reason } => write!(f, "invalid {setting}: {reason}"),
            Self::Unsupported { setting } => {
                write!(f, "this build does not support {setting}")
            }
            Self::Timestamp => f.write_str("picture time missing, not increasing or out of range"),
            Self::BufferExceeded => f.write_str("frame exceeds available VBV budget"),
            Self::Threads => f.write_str("the system refused to start a thread"),
            Self::Internal => f.write_str("internal encoder error"),
        }
    }
}

impl std::error::Error for Error {}

// Settings are checked before any header is written.
impl From<wmedia_h264::Error> for Error {
    fn from(_: wmedia_h264::Error) -> Self {
        Self::Internal
    }
}

pub(crate) const fn invalid(setting: &'static str, reason: &'static str) -> Error {
    Error::Invalid { setting, reason }
}
