//! Offline source-only GTE experiments. No encoder or corpus access.
mod bits;
mod scenes;

use std::io::{self, Write};

const SIZE: usize = 96;
const PIXELS: usize = SIZE * SIZE;

fn main() -> io::Result<()> {
    match std::env::args().nth(1).as_deref() {
        Some("bits") => bits::report(),
        Some("sources") => {
            let mut out = io::stdout().lock();
            for sample in scenes::samples() {
                eprintln!("{:?},{},{}", sample.scene, sample.seed, sample.luma.len());
                for frame in sample.luma {
                    out.write_all(&frame)?;
                }
            }
        }
        _ => return Err(io::Error::other("expected bits or sources")),
    }
    Ok(())
}
