//! Coding tool sets for H.264 experiments.
use wmedia_h264_enc::{Profile, Tools};

/// Cumulative tool configurations used in the P2.2 probes and soak test,
/// each with the lowest profile that has them.
pub fn coding_tools(name: &str) -> Option<(Profile, Tools)> {
    let none = Tools::default();
    let subpel = Tools {
        subpixel: true,
        ..none
    };
    let modes = Tools {
        mode_decision: true,
        ..subpel
    };
    Some(match name {
        "baseline" => (Profile::Baseline, none),
        "cabac" => (Profile::Main, none),
        "subpel" => (Profile::Main, subpel),
        "modes" => (Profile::Main, modes),
        "aq" => (
            Profile::Main,
            Tools {
                spatial_aq: true,
                ..modes
            },
        ),
        _ => return None,
    })
}
