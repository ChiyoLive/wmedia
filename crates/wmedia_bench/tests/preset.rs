//! The benchmark preset file and the library defaults must not drift apart.
use std::process::Command;
use wmedia_h264_enc::{EncodingMode, Profile, SearchTuning};

// The file is flat enough to read line by line without a JSON dependency.
fn entries(mode: &str) -> Vec<(String, String)> {
    let text = include_str!("../presets/video/enc/h264/mac-dev4.json");
    let start = text.find(&format!("\"{mode}\": {{")).unwrap();
    text[start..]
        .lines()
        .skip(1)
        .take_while(|l| *l != "  }" && *l != "  },")
        .filter_map(|l| {
            let (key, value) = l.trim().trim_end_matches(',').split_once(": ")?;
            let value = value.strip_prefix('"')?.strip_suffix('"')?;
            Some((key.trim_matches('"').into(), value.into()))
        })
        .collect()
}

#[test]
fn preset_file_matches_the_library_defaults() {
    let dir = std::env::temp_dir().join(format!("wmedia-preset-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("in.yuv"), vec![128; 64 * 64 * 3 / 2]).unwrap();
    for (name, track, mode, profile, point, pyramid, depth) in [
        (
            "zero",
            "zero",
            EncodingMode::ZeroLatency,
            Profile::High,
            "1000000",
            false,
            0,
        ),
        (
            "zero_baseline",
            "zero",
            EncodingMode::ZeroLatency,
            Profile::Baseline,
            "1000000",
            false,
            0,
        ),
        (
            "live",
            "live",
            EncodingMode::Live,
            Profile::High,
            "1000000",
            true,
            5,
        ),
        (
            "recording",
            "recording",
            EncodingMode::Recording,
            Profile::High,
            "27",
            true,
            12,
        ),
    ] {
        let mut options = entries(name);
        assert!(options.len() > 10);
        let tools = options.iter().position(|(k, _)| k == "tools").unwrap();
        let (_, tools) = options.remove(tools);
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_wmedia_bench"));
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("WMEDIA_BENCH_") {
                cmd.env_remove(key);
            }
        }
        for (key, value) in options {
            cmd.env(format!("WMEDIA_BENCH_{key}"), value);
        }
        // The settings are printed before encoding, which needs `rayon`.
        let out = cmd
            .current_dir(&dir)
            .args([
                "enc", "h264", "track", track, &tools, point, "64x64@30", "1", "in.yuv",
            ])
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&out.stderr);
        let expected = format!(
            "track tuning={:?} pyramid={pyramid} frame_depth={depth} ",
            SearchTuning::preset_with_profile(mode, profile).unwrap()
        );
        assert!(log.contains(&expected), "{name}\n{expected}\n{log}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
