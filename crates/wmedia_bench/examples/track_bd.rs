//! Integrate track sweeps or the three-way input from tools/quality_delta.py.
#![forbid(unsafe_code)]
use std::{collections::BTreeMap, env, fs};
use wmedia_bench::{Point, bd_quality, bd_rate, shared_bd_rates};

type Curves = [[Vec<Point>; 3]; 3];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut candidate_label = None;
    let mut clips = BTreeMap::<String, Curves>::new();
    let mut args = env::args_os().skip(1).peekable();
    let mut full_precision = false;
    let mut quality_delta = false;
    let mut shared_quality = false;
    while let Some(arg) = args.next_if(|arg| {
        arg == "--full-precision" || arg == "--quality-delta" || arg == "--shared-quality"
    }) {
        if arg == "--full-precision" {
            full_precision = true;
        } else if arg == "--shared-quality" {
            shared_quality = true;
        } else {
            quality_delta = true;
        }
    }
    if shared_quality && quality_delta {
        return Err("choose either shared quality or a quality delta".into());
    }
    for path in args {
        for row in fs::read_to_string(path)?.lines().skip(1) {
            let fields: Vec<_> = row.split(',').collect();
            if fields.len() != 18 || fields[4] != "0" {
                return Err("expected a quality CSV".into());
            }
            let key = format!("{},{}", fields[0], fields[1]);
            let side = match fields[3] {
                "reference" => 0,
                "previous" if shared_quality => 2,
                label @ ("wmedia" | "x264-ip" | "x264-flat") => {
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
    if shared_quality {
        println!(
            "mode,clip,metric,quality_low,quality_high,reference_coverage_percent,old_vs_reference_percent,new_vs_reference_percent,new_vs_old_percent"
        );
    } else if quality_delta {
        println!("mode,clip,psnr_delta_db,ssim_delta_db,vmaf_delta");
    } else {
        println!("mode,clip,psnr_percent,ssim_percent,vmaf_percent");
    }
    for (key, [reference, candidate, previous]) in clips {
        if shared_quality {
            for (i, metric) in ["psnr_db", "ssim_db", "vmaf"].iter().enumerate() {
                print!("{key},{metric}");
                if let Some(r) = shared_bd_rates(&reference[i], &previous[i], &candidate[i]) {
                    for v in r
                        .interval
                        .into_iter()
                        .chain([r.coverage_percent])
                        .chain(r.changes)
                    {
                        emit(Some(v));
                    }
                } else {
                    print!(",n/a,n/a,n/a,n/a,n/a,n/a");
                }
                println!();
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
