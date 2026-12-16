//! Offline source-only GTE experiments. No encoder or corpus access.
mod analysis;
mod bits;
mod graph;
mod layers;
mod scenes;
mod score;

use std::io::{self, Read, Write};

const SIZE: usize = 96;
const PIXELS: usize = SIZE * SIZE;

fn main() -> io::Result<()> {
    match std::env::args().nth(1).as_deref() {
        Some("bits") => bits::report(),
        Some("synthetic") => score::synthetic(),
        Some("mixtures") => layers::synthetic(false, 1),
        Some("replicate") => layers::synthetic(false, 4),
        Some("mixture-sources") => layers::synthetic(true, 1),
        Some("replicate-sources") => layers::synthetic(true, 4),
        Some("graph-offset") => graph::offset(false),
        Some("graph-offset-sources") => graph::offset(true),
        Some("graph") => graph::synthetic(1, false),
        Some("graph-repeat") => graph::synthetic(4, false),
        Some("graph-sources") => graph::synthetic(1, true),
        Some("graph-repeat-sources") => graph::synthetic(4, true),
        Some(cmd @ ("tracks" | "separate" | "graph-crop" | "graph-dump")) => {
            let mut bytes = Vec::new();
            io::stdin()
                .take((16 * PIXELS + 1) as u64)
                .read_to_end(&mut bytes)?;
            if bytes.len() != 16 * PIXELS {
                return Err(io::Error::other("expected 16 luma planes of 96x96"));
            }
            let frames: Vec<_> = bytes
                .as_chunks::<PIXELS>()
                .0
                .iter()
                .map(|plane| plane.to_vec())
                .collect();
            if matches!(cmd, "graph-crop" | "graph-dump") {
                return graph::development(&frames, cmd == "graph-dump");
            }
            if cmd == "separate" {
                layers::development(&frames);
                return Ok(());
            }
            let mut out = io::stdout().lock();
            for tracks in analysis::discover(&frames) {
                for (method, track) in analysis::METHODS.iter().zip(tracks) {
                    write!(out, "{method}")?;
                    for pos in track {
                        write!(out, ",")?;
                        if let Some(i) = pos {
                            write!(out, "{i}")?;
                        }
                    }
                    writeln!(out)?;
                }
            }
        }
        Some("sources") => {
            let mut out = io::stdout().lock();
            for sample in scenes::samples() {
                eprintln!("{:?},{},{}", sample.scene, sample.seed, sample.luma.len());
                for frame in sample.luma {
                    out.write_all(&frame)?;
                }
            }
        }
        _ => {
            return Err(io::Error::other(
                "expected bits, synthetic, tracks, sources, mixtures, replicate, mixture-sources, replicate-sources, separate, graph[-repeat|-offset][-sources], graph-crop or graph-dump",
            ));
        }
    }
    Ok(())
}
