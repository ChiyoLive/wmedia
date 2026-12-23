//! Coding tool sets for H.264 experiments.
use wmedia_h264_enc::{CodingTools, Entropy};

/// Cumulative tool configurations used in the P2.2 probes and soak test.
pub fn coding_tools(name: &str) -> Option<CodingTools> {
    let cabac = CodingTools {
        entropy: Entropy::Cabac,
        ..CodingTools::default()
    };
    let subpel = CodingTools {
        subpixel: true,
        ..cabac
    };
    let modes = CodingTools {
        mode_decision: true,
        ..subpel
    };
    Some(match name {
        "baseline" => CodingTools::default(),
        "cabac" => cabac,
        "subpel" => subpel,
        "modes" => modes,
        "aq" => CodingTools {
            variance_aq: true,
            ..modes
        },
        _ => return None,
    })
}
