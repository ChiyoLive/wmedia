//! Integrate track sweeps or comparisons assembled by tools/bench.py video enc h264 delta.
#![forbid(unsafe_code)]
use clap::Parser;
use std::{collections::BTreeMap, fs, path::PathBuf};
use wmedia_bench::{Point, SharedRates, bd_quality, bd_rate, shared_bd_rates, tool_effect};

type Curves = [[Vec<Point>; 3]; 4];

/// Integrate the curves of quality CSV files. The default is the BD-rate
#[derive(Parser)]
struct Args {
    /// Print all digits
    #[arg(long)]
    full_precision: bool,
    /// Mean quality change at the same bitrate
    #[arg(long, group = "comparison")]
    quality_delta: bool,
    /// Compare old, new and reference over a shared quality range
    #[arg(long, group = "comparison")]
    shared_quality: bool,
    /// Compare what a tool gains in both encoders
    #[arg(long, group = "comparison")]
    tool_effect: bool,
    #[arg(required = true)]
    files: Vec<PathBuf>,
}

fn emit_comparison<const N: usize>(result: Option<SharedRates<N>>, emit: impl Fn(Option<f64>)) {
    for index in 0..2 {
        emit(result.map(|r| r.interval[index]));
    }
    emit(result.map(|r| r.coverage_percent));
    for index in 0..N {
        emit(result.map(|r| r.changes[index]));
    }
    println!();
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut candidate_label = None;
    let mut clips = BTreeMap::<String, Curves>::new();
    let Args {
        full_precision,
        quality_delta,
        shared_quality,
        tool_effect: effect,
        files,
    } = Args::parse();
    for path in files {
        let data = fs::read_to_string(path)?;
        let mut rows = data.lines();
        let audited = rows
            .next()
            .is_some_and(|header| header.ends_with(",execution,sha256"));
        for row in rows {
            let fields: Vec<_> = row.split(',').collect();
            if fields.len() != 18 + usize::from(audited) || fields[4] != "0" {
                return Err("expected a quality CSV".into());
            }
            let key = format!("{},{}", fields[0], fields[1]);
            let side = match fields[3] {
                "reference" => 0,
                "reference_variant" if effect => 2,
                "wmedia_variant" if effect => 3,
                "previous" if shared_quality => 2,
                label @ ("wmedia" | "x264-ip" | "x264-flat") if !effect || label == "wmedia" => {
                    if candidate_label
                        .replace(label.to_owned())
                        .is_some_and(|prior| prior != label)
                    {
                        return Err("cannot mix candidate labels".into());
                    }
                    1
                }
                _ => return Err("unknown side".into()),
            };
            let curves = &mut clips.entry(key).or_default()[side];
            let rate = fields[5].parse()?;
            for (i, curve) in curves.iter_mut().enumerate() {
                let value = fields[14 + i].parse::<f64>()?;
                let quality = if i == 1 {
                    -10. * (1. - value).log10()
                } else {
                    value
                };
                curve.push(Point { rate, quality });
            }
        }
    }
    let emit = |value: Option<f64>| match value {
        Some(v) if full_precision => print!(",{v}"),
        Some(v) => print!(",{v:.3}"),
        None => print!(",n/a"),
    };
    if effect {
        println!(
            "mode,clip,metric,quality_low,quality_high,reference_coverage_percent,reference_change_percent,wmedia_change_percent,original_gap_percent,variant_gap_percent"
        );
    } else if shared_quality {
        println!(
            "mode,clip,metric,quality_low,quality_high,reference_coverage_percent,old_vs_reference_percent,new_vs_reference_percent,new_vs_old_percent"
        );
    } else if quality_delta {
        println!("mode,clip,psnr_delta_db,ssim_delta_db,vmaf_delta");
    } else {
        println!("mode,clip,psnr_percent,ssim_percent,vmaf_percent");
    }
    for (key, [reference, candidate, third, fourth]) in clips {
        if shared_quality || effect {
            for (i, metric) in ["psnr_db", "ssim_db", "vmaf"].iter().enumerate() {
                print!("{key},{metric}");
                if effect {
                    emit_comparison(
                        tool_effect(&reference[i], &candidate[i], &third[i], &fourth[i]),
                        emit,
                    );
                } else {
                    emit_comparison(
                        shared_bd_rates(&reference[i], &third[i], &candidate[i]),
                        emit,
                    );
                }
            }
            continue;
        }
        print!("{key}");
        for (a, b) in reference.iter().zip(candidate) {
            let delta = if quality_delta {
                bd_quality(a, &b)
            } else {
                bd_rate(a, &b)
            };
            emit(delta);
        }
        println!();
    }
    Ok(())
}
