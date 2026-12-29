//! Each feature compiles only what its name says, also in the crates below.
//! See the table of features in the README.
use std::{collections::BTreeSet, process::Command};

/// The hardware codecs only exist for this target. Everything else is the same
/// on all of them.
const TARGET: &str = "x86_64-pc-windows-msvc";

/// Code of codecs and containers, as a crate or as a feature of it, and all
/// the features that may compile it.
const CODE: &[(&str, &str, &[&str])] = &[
    ("wmedia_h264_enc", "", &["h264_enc"]),
    ("wmedia_h264_dec", "", &["h264_dec"]),
    ("wmedia_h264", "entropy", &["h264_enc", "h264_dec"]),
    (
        "wmedia_h264",
        "decode",
        &["h264_dec", "h264_dxva", "h264_mf_dec"],
    ),
    ("wmedia_h265", "decode", &["h265_dxva"]),
    ("wmedia_vp9", "decode", &["vp9_dec", "vp9_dxva"]),
    ("wmedia_av1", "decode", &["av1_dxva"]),
    ("wmedia_vpx_dec", "vp8_dec", &["vp8_dec"]),
    ("wmedia_vpx_dec", "vp9_dec", &["vp9_dec"]),
    ("wmedia_audio", "aac_enc", &["aac_enc"]),
    ("wmedia_audio", "aac_dec", &["aac_dec"]),
    ("wmedia_audio", "he_aac_dec", &[]),
    ("wmedia_audio_file", "aac_dec", &[]),
    ("wmedia_audio_file", "flac_dec", &["flac_dec"]),
    ("wmedia_audio_file", "mp3_dec", &["mp3_dec"]),
    ("wmedia_audio_file", "opus_dec", &[]),
    ("wmedia_audio_file", "vorbis_dec", &["vorbis_dec"]),
    ("wmedia_vorbis", "vorbis_dec", &["vorbis_dec"]),
    ("wmedia_opus", "opus_enc", &["opus_enc"]),
    ("wmedia_opus", "opus_dec", &["opus_dec"]),
    ("wmedia_hw", "h264_nvenc", &["h264_nvenc"]),
    ("wmedia_hw", "h264_dxva", &["h264_dxva"]),
    ("wmedia_hw", "h265_dxva", &["h265_dxva"]),
    ("wmedia_hw", "vp9_dxva", &["vp9_dxva"]),
    ("wmedia_hw", "av1_dxva", &["av1_dxva"]),
    ("wmedia_hw", "aac_mf_dec", &["aac_mf_dec"]),
    ("wmedia_hw", "aac_mf_enc", &["aac_mf_enc"]),
    ("wmedia_hw", "h264_mf_dec", &["h264_mf_dec"]),
    ("wmedia_hw", "h264_mf_enc", &["h264_mf_enc"]),
    ("wmedia_format", "flac_demux", &["flac_demux"]),
    ("wmedia_format", "flv_demux", &["flv_demux"]),
    ("wmedia_format", "flv_mux", &["flv_mux"]),
    ("wmedia_format", "mkv_demux", &["mkv_demux"]),
    ("wmedia_format", "mp3_demux", &["mp3_demux"]),
    ("wmedia_format", "mp4_demux", &["mp4_demux"]),
    ("wmedia_format", "mp4_mux", &["mp4_mux"]),
    ("wmedia_format", "mpeg_ts_demux", &["mpeg_ts_demux"]),
    ("wmedia_format", "mpeg_ts_mux", &["mpeg_ts_mux"]),
    ("wmedia_format", "ogg_demux", &["ogg_demux"]),
    ("wmedia_format", "wave_demux", &["wave_demux"]),
    ("wmedia_dsp", "h264", &["h264_enc", "h264_dec"]),
    ("wmedia_dsp", "vp8", &["vp8_dec"]),
    ("wmedia_dsp", "vp9", &["vp9_dec"]),
    ("wmedia_dsp", "opus", &["opus_enc", "opus_dec"]),
    ("wmedia_dsp", "aac_dec", &["aac_dec"]),
    ("wmedia_dsp", "he_aac_dec", &[]),
    ("wmedia_dsp", "aac", &["aac_enc", "aac_dec"]),
    ("wmedia_dsp", "dct4", &["aac_enc", "aac_dec", "vorbis_dec"]),
    ("wmedia_dsp", "flac", &["flac_dec"]),
    ("wmedia_dsp", "mp3", &["mp3_dec"]),
    (
        "wmedia_dsp",
        "pcm",
        &["audio_file", "flac_dec", "mp3_dec", "vorbis_dec"],
    ),
    ("wmedia_dsp", "vorbis", &["vorbis_dec"]),
    ("wmedia_dsp", "pixel", &["scale"]),
];

/// Features that compile none of it alone.
const SHARED: &[&str] = &[
    "aac",
    "audio",
    "av1",
    "dsp",
    "format",
    "h264",
    "h265",
    "he_aac_dec",
    "hw",
    "opus",
    "rayon",
    "vp9",
];

fn cargo(args: &[&str], features: &str) -> Command {
    let mut command = Command::new(env!("CARGO"));
    command
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(args)
        .args(["--package", "wmedia", "--locked", "--target", TARGET])
        .args(["--no-default-features", "--features", features]);
    command
}

/// All features of this crate but the default one.
fn features() -> BTreeSet<&'static str> {
    let manifest = include_str!("../Cargo.toml");
    let (_, rest) = manifest.split_once("[features]").unwrap();
    let (list, _) = rest.split_once("[dependencies]").unwrap();
    list.lines()
        .filter_map(|line| line.split_once(" = [").map(|(name, _)| name))
        .filter(|&name| name != "default")
        .collect()
}

/// Entries of [CODE] in a build with these features.
fn compiled(features: &str) -> Vec<(&'static str, &'static str)> {
    let args = ["tree", "--edges", "normal", "--prefix", "none"];
    let output = cargo(&args, features)
        .args(["--format", "{p}|{f}"])
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{features}: {error}");
    let tree = String::from_utf8(output.stdout).unwrap();
    let on = |name: &str, feature: &str| {
        tree.lines()
            .filter_map(|line| line.split_once('|'))
            .filter(|(package, _)| package.split(' ').next() == Some(name))
            .any(|(_, list)| {
                let list = list.trim_end_matches(" (*)");
                feature.is_empty() || list.split(',').any(|f| f == feature)
            })
    };
    CODE.iter()
        .filter(|(name, feature, _)| on(name, feature))
        .map(|&(name, feature, _)| (name, feature))
        .collect()
}

#[test]
fn every_feature_is_known() {
    let known = CODE.iter().flat_map(|(_, _, by)| by.iter());
    assert_eq!(features(), known.chain(SHARED).copied().collect());
}

#[test]
fn features_compile_only_their_own_code() {
    assert_eq!(compiled(""), []);
    for feature in features() {
        let expected: Vec<_> = CODE
            .iter()
            .filter(|(_, _, by)| by.contains(&feature))
            .map(|&(name, feature, _)| (name, feature))
            .collect();
        assert_eq!(compiled(feature), expected, "{feature}");
    }
}

#[test]
fn he_aac_needs_the_aac_decoder() {
    let he = ("wmedia_audio", "he_aac_dec");
    let core = ("wmedia_dsp", "aac_dec");
    let extension = ("wmedia_dsp", "he_aac_dec");
    let both = compiled("aac_dec,he_aac_dec");
    assert!(both.contains(&core) && both.contains(&extension));
    assert!(!compiled("aac_dec").contains(&extension));
    assert!(!compiled("audio,aac_enc,he_aac_dec").contains(&core));
    assert!(!compiled("audio_file,he_aac_dec").contains(&extension));
    assert!(!compiled("audio,aac_enc,he_aac_dec").contains(&("wmedia_audio", "aac_dec")));
    assert!(!compiled("audio_file,he_aac_dec").contains(&he));
    assert!(compiled("aac_dec,he_aac_dec").contains(&he));
}

#[test]
#[ignore = "builds the workspace once for each feature"]
fn features_build_alone() {
    let pairs = [
        "aac_dec,he_aac_dec",
        "audio,aac_enc,he_aac_dec",
        "audio_file,aac_dec",
        "audio_file,opus_dec",
        "audio_file,he_aac_dec",
        "audio_file,aac_mf_dec",
    ];
    let mut failed = Vec::new();
    for features in [""].into_iter().chain(features()).chain(pairs) {
        // Not the directory that the outer Cargo may have locked.
        let status = cargo(&["check", "--quiet"], features)
            .args([
                "--target-dir",
                concat!(env!("CARGO_TARGET_TMPDIR"), "/features"),
            ])
            .env("RUSTFLAGS", "-D warnings")
            .status()
            .unwrap();
        if !status.success() {
            failed.push(features);
        }
    }
    assert!(failed.is_empty(), "{failed:?}");
}
