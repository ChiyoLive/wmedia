//! AAC-LC encoder for 44.1 and 48 kHz, mono and stereo, and a decoder for
//! AAC-LC with up to eight channels. Enable `he_aac_dec` for HE-AAC v1 and v2 decoding.
//!
//! Bitstream syntax and transforms follow ISO/IEC 14496-3. The code was
//! written for wmedia. These parts adapt libxaac at revision 2fbadd57,
//! Copyright (C) 2018, 2023, 2024 The Android Open Source Project,
//! Apache-2.0 (see LICENSE-libxaac):
//!
//! | File | libxaac source | Adapted |
//! |---|---|---|
//! | `tables.rs` | `encoder/ixheaace_rom.c`, `decoder/ixheaacd_aac_rom.c` | Huffman codebooks, band widths, noise shaping limits |
//! | `enc/block.rs` | `encoder/ixheaace_block_switch.c`, `encoder/ixheaace_rom.c` | Attack detection, window groups |
//! | `enc/psy.rs` | `encoder/ixheaace_psy_configuration.c`, `encoder/ixheaace_psy_utils.c` | Masking thresholds, pre-echo limit |
//! | `enc/tns.rs` | `encoder/ixheaace_tns.c`, `encoder/ixheaace_tns_hp.c`, `encoder/ixheaace_tns_init.c` | Spectral weighting, filter decision |
//! | `dec/sbr/tables.rs` | `decoder/ixheaacd_sbr_rom.c`, `common/ixheaac_esbr_rom.c` | Codebooks, filter bank window, noise |
//! | `dec/sbr/bands.rs` | `decoder/ixheaacd_freq_sca.c`, `decoder/ixheaacd_esbr_envcal.c` | Band tables |
//! | `dec/sbr/parse.rs` | `decoder/ixheaacd_env_extr.c`, `decoder/ixheaacd_env_dec.c` | Syntax, delta decoding, stereo coupling |
//! | `dec/sbr/high.rs` | `decoder/ixheaacd_sbrdec_lpfuncs.c`, `decoder/ixheaacd_esbr_envcal.c` | Prediction, envelope adjustment |
//! | `dec/sbr/ps.rs` | `decoder/ixheaacd_ps_bitdec.c`, `decoder/ixheaacd_sbrdec_lpfuncs.c`, `decoder/ixheaacd_ps_dec_flt.c` | Parametric stereo |
//!
//! The encoder pre-echo limiter is in `wmedia_dsp/src/aac/portable/mod.rs`.
//! The SBR prediction and envelope arithmetic and the stereo kernels now
//! live in `wmedia_dsp/src/he_aac/portable/{sbr,ps}.rs`. The codec retains
//! the control flow and history. Both crates carry LICENSE-libxaac.
//!
//! In the encoder, the transforms, scalefactor search, codebook selection,
//! mid/side choice and rate control are independent work. In the decoder,
//! the core decoder and all filter banks are.
#[cfg(feature = "aac_dec")]
mod dec;
#[cfg(feature = "aac_enc")]
mod enc;
// Some tables serve only the encoder or only the decoder.
#[cfg_attr(not(all(feature = "aac_enc", feature = "aac_dec")), allow(dead_code))]
mod tables;
mod transform;

#[cfg(feature = "aac_dec")]
pub use dec::AacDecoder;
#[cfg(feature = "aac_enc")]
pub use enc::{AacEncoder, PRIMING};

use std::fmt;

/// Why a session or an input was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The value is invalid.
    Invalid {
        /// Name of the setting.
        setting: &'static str,
        /// What is wrong with it.
        reason: &'static str,
    },
    /// The encoder or the decoder does not have the setting.
    Unsupported {
        /// Name of the setting.
        setting: &'static str,
    },
    /// The block does not start where the previous one ended. Reset the
    /// session to continue after a gap.
    Discontinuity,
    /// The position does not fit the output clock.
    Timestamp,
    /// The access unit is damaged. The next ones can still be decoded.
    Damaged,
    /// The stream description is not valid.
    Description(wmedia_aac::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid { setting, reason } => write!(f, "invalid {setting}: {reason}"),
            Self::Unsupported { setting } => {
                write!(f, "AAC coding does not support {setting}")
            }
            Self::Discontinuity => f.write_str("audio block does not follow the previous one"),
            Self::Timestamp => f.write_str("audio position out of range"),
            Self::Damaged => f.write_str("damaged AAC access unit"),
            Self::Description(e) => e.fmt(f),
        }
    }
}
impl std::error::Error for Error {}
