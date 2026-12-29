//! The codecs of Windows, through Media Foundation.
//!
//! [probe] lists what is installed. The application passes one entry to the
//! codec that it opens. Nothing here chooses or replaces one.
mod library;
mod transform;

#[cfg(feature = "aac_mf_dec")]
mod aac_dec;
#[cfg(feature = "aac_mf_enc")]
mod aac_enc;
#[cfg(feature = "h264_mf_dec")]
mod h264_dec;
#[cfg(feature = "h264_mf_enc")]
mod h264_enc;
#[cfg(all(
    test,
    feature = "aac_mf_dec",
    feature = "aac_mf_enc",
    feature = "h264_mf_dec",
    feature = "h264_mf_enc"
))]
mod tests;

#[cfg(feature = "aac_mf_dec")]
pub use aac_dec::AacDecoder;
#[cfg(feature = "aac_mf_enc")]
pub use aac_enc::{AacEncoder, PRIMING};
#[cfg(feature = "h264_mf_dec")]
pub use h264_dec::{H264Decoder, H264DecoderConfig};
#[cfg(feature = "h264_mf_enc")]
pub use h264_enc::{H264Config, H264Encoder, Profile, RateControl};

use library::library;
use std::fmt;
use windows::{
    Win32::Media::MediaFoundation::{
        IMFActivate, MFAudioFormat_AAC, MFMediaType_Audio, MFMediaType_Video,
        MFT_CATEGORY_AUDIO_DECODER, MFT_CATEGORY_AUDIO_ENCODER, MFT_CATEGORY_VIDEO_DECODER,
        MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER,
        MFT_ENUM_FLAG_SYNCMFT, MFT_FRIENDLY_NAME_Attribute, MFT_REGISTER_TYPE_INFO,
        MFT_TRANSFORM_CLSID_Attribute, MFVideoFormat_H264,
    },
    core::GUID,
};

/// Why a codec of Windows cannot do what was asked. Nothing here is retried
/// or replaced with another codec or setting.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// Windows has no Media Foundation. The N editions need the optional
    /// Media Feature Pack.
    Missing,
    /// The codec is not installed any more.
    NotInstalled,
    /// The codec does not have the setting, or not for this kind of media.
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
    /// The H.264 stream uses a part of the standard that the decoder lacks.
    #[cfg(feature = "h264_mf_dec")]
    Stream(wmedia_h264::Feature),
    /// The stream should start here, but its parameter sets are not known.
    MissingParameterSet,
    /// The description of the stream is not valid.
    InvalidConfiguration,
    /// The packet is damaged. The next ones can still be decoded.
    Damaged,
    /// The position does not fit the output clock.
    Timestamp,
    /// The audio block does not start where the previous one ended. Reset the
    /// session to continue after a gap.
    Discontinuity,
    /// A call into Windows or the codec failed.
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
            Self::Missing => f.write_str(
                "Windows has no Media Foundation, install the Media Feature Pack for N editions",
            ),
            Self::NotInstalled => f.write_str("this codec of Windows is not installed any more"),
            Self::Unsupported { setting } => {
                write!(f, "this codec of Windows does not support {setting}")
            }
            Self::Invalid { setting, reason } => write!(f, "invalid {setting}: {reason}"),
            #[cfg(feature = "h264_mf_dec")]
            Self::Stream(feature) => write!(f, "cannot decode {feature}"),
            Self::MissingParameterSet => f.write_str("parameter sets of the stream are missing"),
            Self::InvalidConfiguration => f.write_str("invalid stream description"),
            Self::Damaged => f.write_str("damaged packet"),
            Self::Timestamp => f.write_str("position out of range"),
            Self::Discontinuity => f.write_str("audio block does not follow the previous one"),
            Self::Windows { call, code, detail } => {
                write!(f, "{call} failed with {code:#010x}: {detail}")
            }
        }
    }
}

impl std::error::Error for Error {}

#[cfg(feature = "h264_mf_dec")]
impl From<wmedia_h264::Error> for Error {
    fn from(error: wmedia_h264::Error) -> Self {
        match error {
            wmedia_h264::Error::Unsupported(feature) => Self::Stream(feature),
            wmedia_h264::Error::MissingParameterSet => Self::MissingParameterSet,
            _ => Self::InvalidConfiguration,
        }
    }
}

fn failed(call: &'static str) -> impl FnOnce(windows::core::Error) -> Error {
    move |error| Error::Windows {
        call,
        code: error.code().0,
        detail: error.message(),
    }
}

/// Format and direction of a codec.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum CodecKind {
    /// Opens as [AacDecoder].
    #[cfg(feature = "aac_mf_dec")]
    AacDecoder,
    /// Opens as [AacEncoder].
    #[cfg(feature = "aac_mf_enc")]
    AacEncoder,
    /// Opens as [H264Decoder].
    #[cfg(feature = "h264_mf_dec")]
    H264Decoder,
    /// Opens as [H264Encoder].
    #[cfg(feature = "h264_mf_enc")]
    H264Encoder,
}

impl CodecKind {
    /// Every kind that is compiled in.
    pub const ALL: &[Self] = &[
        #[cfg(feature = "aac_mf_dec")]
        Self::AacDecoder,
        #[cfg(feature = "aac_mf_enc")]
        Self::AacEncoder,
        #[cfg(feature = "h264_mf_dec")]
        Self::H264Decoder,
        #[cfg(feature = "h264_mf_enc")]
        Self::H264Encoder,
    ];

    fn category(self) -> GUID {
        match self {
            #[cfg(feature = "aac_mf_dec")]
            Self::AacDecoder => MFT_CATEGORY_AUDIO_DECODER,
            #[cfg(feature = "aac_mf_enc")]
            Self::AacEncoder => MFT_CATEGORY_AUDIO_ENCODER,
            #[cfg(feature = "h264_mf_dec")]
            Self::H264Decoder => MFT_CATEGORY_VIDEO_DECODER,
            #[cfg(feature = "h264_mf_enc")]
            Self::H264Encoder => MFT_CATEGORY_VIDEO_ENCODER,
        }
    }

    // Only encoders are used through the interface of hardware codecs.
    // Decoding on a GPU is the task of the `dxva` module.
    fn has_hardware(self) -> bool {
        match self {
            #[cfg(feature = "h264_mf_enc")]
            Self::H264Encoder => true,
            #[cfg(any(
                feature = "aac_mf_dec",
                feature = "aac_mf_enc",
                feature = "h264_mf_dec"
            ))]
            _ => false,
        }
    }

    fn list(self, hardware: bool) -> Result<Vec<(CodecInfo, IMFActivate)>, Error> {
        let category = self.category();
        let video = [MFT_CATEGORY_VIDEO_DECODER, MFT_CATEGORY_VIDEO_ENCODER].contains(&category);
        let decodes = [MFT_CATEGORY_VIDEO_DECODER, MFT_CATEGORY_AUDIO_DECODER].contains(&category);
        let (major, sub) = if video {
            (MFMediaType_Video, MFVideoFormat_H264)
        } else {
            (MFMediaType_Audio, MFAudioFormat_AAC)
        };
        let coded = Some(MFT_REGISTER_TYPE_INFO {
            guidMajorType: major,
            guidSubtype: sub,
        });
        let (input, output) = if decodes {
            (coded, None)
        } else {
            (None, coded)
        };
        let flags = if hardware {
            MFT_ENUM_FLAG_HARDWARE
        } else {
            MFT_ENUM_FLAG_SYNCMFT
        } | MFT_ENUM_FLAG_SORTANDFILTER;
        let found = library()?.transforms(category, flags, input, output)?;
        let mut list: Vec<(CodecInfo, IMFActivate)> = Vec::new();
        for activate in found {
            // SAFETY: the object is live.
            let class = unsafe { activate.GetGUID(&MFT_TRANSFORM_CLSID_Attribute) }
                .map_or(0, |id| id.to_u128());
            let name = transform::text(&activate, &MFT_FRIENDLY_NAME_Attribute).unwrap_or_default();
            let twins = list
                .iter()
                .filter(|(other, _)| (other.class, &other.name) == (class, &name))
                .count();
            let info = CodecInfo {
                kind: self,
                name,
                hardware,
                class,
                twin: twins,
            };
            list.push((info, activate));
        }
        Ok(list)
    }
}

/// A codec that is installed in Windows.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub struct CodecInfo {
    /// Format and direction.
    pub kind: CodecKind,
    /// Name from its vendor.
    pub name: String,
    /// It runs on a GPU or another device. Otherwise it runs on the
    /// processor.
    pub hardware: bool,
    class: u128,
    // Several GPUs of one vendor register the same class.
    twin: usize,
}

impl CodecInfo {
    fn activate(&self) -> Result<IMFActivate, Error> {
        let list = self.kind.list(self.hardware)?;
        let found = list.into_iter().find(|(info, _)| info == self);
        found.map(|(_, a)| a).ok_or(Error::NotInstalled)
    }
}

/// List the installed codecs of the kinds that are compiled in. Those of one
/// kind follow each other, software first, in the order that Windows prefers.
///
/// An entry only tells that the codec is registered. Opening it can still
/// fail, for example because the GPU has no free session.
pub fn probe() -> Result<Vec<CodecInfo>, Error> {
    let mut found = Vec::new();
    for kind in CodecKind::ALL {
        for hardware in [false, true] {
            if !hardware || kind.has_hardware() {
                found.extend(kind.list(hardware)?.into_iter().map(|(info, _)| info));
            }
        }
    }
    Ok(found)
}
