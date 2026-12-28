"""Create a disposable workspace with the encoder table translated to fearless_simd."""
from pathlib import Path
import re
import shutil
import sys

HERE = Path(__file__).resolve().parent


def prepare(base, dest):
    dest.mkdir(parents=True)
    for name in ("Cargo.toml", "Cargo.lock", "rust-toolchain.toml"):
        shutil.copyfile(base / name, dest / name)
    for name in ("crates", "tests/external_codec"):
        shutil.copytree(base / name, dest / name, ignore=shutil.ignore_patterns("target", ".runs"))
    dsp = dest / "crates/wmedia_dsp/src/h264"
    motion = dsp / "motion.rs"
    code = motion.read_text()
    start = code.index('    pub fn detect()')
    end = code.index('\n    }', start)
    motion.write_text(code[:start] + """    pub fn detect() -> &'static Self {
        &trial::TABLE""" + code[end:] + """
#[allow(unsafe_code, unused_unsafe, dead_code)]
mod trial;
""")
    # Keep the original AVX2 source as the single description of the lane
    # schedule. No fallback to native intrinsics inside the trial.
    src = (dsp / "motion/avx2.rs").read_text()
    src = src.replace("use std::arch::x86_64::*;", "mod ops;\nuse ops::*;")
    src = src.replace('#[target_feature(enable = "avx2")]\n', '')
    src = re.sub(r'    if !std::(?:arch::)?is_x86_feature_detected!\("avx2"\) \{\n        return;\n    \}', '', src)
    src = re.sub(r'(_mm(?:256)?_setr_epi\d+)\(', r'\1!(', src)
    # Preserve ARM's search availability, including its two single-block phases.
    src = src.replace("    ..super::SCALAR", """    #[cfg(target_arch="aarch64")]
    sparse_search: Some(sparse),
    ..super::SCALAR""")
    src = src.replace("    // An adjacent phase", """    #[cfg(target_arch="aarch64")]
    if matches!((r.dx,r.dy), (2,0) | (0,2)) {return false;}
    // An adjacent phase""")
    src = src.replace("AVX2", "fixed-ISA")
    if "std::arch" in src or "is_x86" in src or "target_feature" in src:
        raise ValueError("unexpected native dependency")
    (dsp / "motion/trial.rs").write_text(src)
    ops = dsp / "motion/trial"
    ops.mkdir()
    shutil.copyfile(HERE / "ops.rs", ops / "ops.rs")


if __name__ == "__main__":
    prepare(Path(sys.argv[1]), Path(sys.argv[2]))
