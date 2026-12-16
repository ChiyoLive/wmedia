//! GTE-4. Build candidates only from preview links that reach the most
//! recent reference, then observe motion search without modifying its state.
use super::{
    BYTES, COLS, Preview, Recipe, Window, copy_pixels, encode, encoder, geometry, read_frame, size,
};
use crate::picture::seeds::{Panel, Point, Sample};
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::Instant;
use wmedia_core::{FramePool, TimeBase};
use wmedia_h264::Slice;

const FULL: usize = COLS * (1080 / 16);
const POLICIES: [&str; 5] = ["C", "T", "G", "M", "L"];
const MIN_NEIGHBORS: usize = 8;
const MAX_RMS_PIXELS: f64 = 4.0;

fn median(points: &mut [Point]) -> Option<Point> {
    if points.is_empty() {
        return None;
    }
    let k = points.len() / 2;
    Some([0, 1].map(|axis| points.select_nth_unstable_by_key(k, |p| p[axis]).1[axis]))
}

type Observation = ([f64; 2], Point);

// Reduced-rank regression with an unpenalized translation. Fit the centered
// 2x2 slopes, then project their predictions onto the leading output axis.
fn rank_one(rows: &[Observation]) -> Option<Point> {
    if rows.len() < MIN_NEIGHBORS {
        return None;
    }
    let n = rows.len() as f64;
    let mean = [0, 1].map(|k| rows.iter().map(|(p, _)| p[k]).sum::<f64>() / n);
    let shift = [0, 1].map(|k| rows.iter().map(|(_, v)| f64::from(v[k])).sum::<f64>() / n);
    let (mut xx, mut xy, mut yy) = (0., 0., 0.);
    let mut cross = [[0.; 2]; 2];
    for &(p, v) in rows {
        let [x, y] = [0, 1].map(|k| p[k] - mean[k]);
        xx += x * x;
        xy += x * y;
        yy += y * y;
        for k in 0..2 {
            let d = f64::from(v[k]) - shift[k];
            cross[k][0] += d * x;
            cross[k][1] += d * y;
        }
    }
    let det = xx * yy - xy * xy;
    if det <= 1e-9 {
        return None;
    }
    let slope = cross.map(|[a, b]| [(yy * a - xy * b) / det, (xx * b - xy * a) / det]);
    let dot = |a: [f64; 2], b: [f64; 2]| a[0] * b[0] + a[1] * b[1];
    // Fitted scatter is B'X'XB = B'X'Y. Use a deterministic axis on ties.
    let a = dot(slope[0], cross[0]);
    let b = dot(slope[0], cross[1]);
    let d = dot(slope[1], cross[1]);
    let (sin, cos) = (0.5 * (2. * b).atan2(a - d)).sin_cos();
    let axis = [cos, sin];
    let predict = |p: [f64; 2]| {
        let centered = [0, 1].map(|k| p[k] - mean[k]);
        let distance = dot(axis, slope.map(|s| dot(s, centered)));
        [0, 1].map(|k| shift[k] + distance * axis[k])
    };
    let error = rows
        .iter()
        .map(|&(p, v)| {
            let f = predict(p);
            (f[0] - f64::from(v[0])).powi(2) + (f[1] - f64::from(v[1])).powi(2)
        })
        .sum::<f64>();
    (error <= MAX_RMS_PIXELS.powi(2) * n).then(|| predict([0.; 2]).map(|v| v.round() as i32))
}

fn paths(fields: &[&Preview]) -> Vec<Option<Point>> {
    (0..COLS * 1080usize.div_ceil(16))
        .map(|i| {
            let (_, [x, y]) = geometry::origin(fields, i)?;
            // Preview coordinates are quarter macroblocks. Search uses pixels.
            Some([
                (x - 4 * (i % COLS) as i32) * 4,
                (y - 4 * (i / COLS) as i32) * 4,
            ])
        })
        .collect()
}

fn neighbors(field: &[Option<Point>], i: usize, rows: &mut Vec<Observation>) {
    rows.clear();
    for dy in -2isize..=2 {
        for dx in -2isize..=2 {
            if dx == 0 && dy == 0 {
                continue;
            }
            let Some(x) = (i % COLS).checked_add_signed(dx) else {
                continue;
            };
            let Some(y) = (i / COLS).checked_add_signed(dy) else {
                continue;
            };
            if x < COLS
                && let Some(&Some(v)) = field.get(y * COLS + x)
            {
                rows.push(([dx as f64, dy as f64], v));
            }
        }
    }
}

fn panel(blocks: &[usize], fields: &[&Preview], pts: usize, times: &mut impl Write) -> Panel {
    let remaining: Vec<_> = (0..FULL).filter(|i| !blocks.contains(i)).collect();
    let mut selected = geometry::spaced(&remaining, 128);
    selected.extend_from_slice(blocks);
    selected.sort_unstable();
    let start = Instant::now();
    let field = paths(fields);
    let path_ns = start.elapsed().as_nanos();
    let start = Instant::now();
    let mut valid: Vec<_> = field.iter().flatten().copied().collect();
    let global = median(&mut valid);
    let global_ns = start.elapsed().as_nanos();
    let (mut neighbor_ns, mut median_ns, mut fit_ns) = (0, 0, 0);
    let mut rows = Vec::with_capacity(24);
    let mut points = Vec::with_capacity(24);
    let samples = selected
        .into_iter()
        .map(|block| {
            let start = Instant::now();
            neighbors(&field, block, &mut rows);
            neighbor_ns += start.elapsed().as_nanos();
            let start = Instant::now();
            points.clear();
            points.extend(rows.iter().map(|r| r.1));
            let local = if points.len() >= MIN_NEIGHBORS {
                median(&mut points)
            } else {
                None
            };
            median_ns += start.elapsed().as_nanos();
            let start = Instant::now();
            let fit = rank_one(&rows);
            fit_ns += start.elapsed().as_nanos();
            Sample {
                block,
                seeds: [field[block], global, local, fit],
                result: Default::default(),
            }
        })
        .collect();
    let bytes = field.capacity() * size_of::<Option<Point>>()
        + valid.capacity() * size_of::<Point>()
        + rows.capacity() * size_of::<Observation>()
        + points.capacity() * size_of::<Point>();
    writeln!(
        times,
        "{pts},{},{path_ns},{global_ns},{neighbor_ns},{median_ns},{fit_ns},{bytes}",
        valid.len()
    )
    .unwrap();
    Panel(samples)
}

pub(super) fn run(
    frames: &[Recipe],
    windows: &[Window],
    input: &mut File,
    tb: TimeBase,
    out: &Path,
) {
    let mut display: Vec<_> = frames.iter().collect();
    display.sort_by_key(|r| r.pts);
    let mut control = File::open(out.join("control.yuv")).unwrap();
    let mut pixels = vec![0; BYTES];
    let mut check = vec![0; BYTES];
    let mut pool = FramePool::new(size(), 2).unwrap();
    let mut times = File::create(out.join("timings.csv")).unwrap();
    writeln!(
        times,
        "pts,paths,path_ns,global_ns,neighbor_ns,median_ns,fit_ns,field_bytes"
    )
    .unwrap();
    let mut table = BufWriter::new(File::create(out.join("seeds.csv")).unwrap());
    write!(
        table,
        "pts,reference,block,target,early,difficult,legal,oracle,search_ns,exhaustive_ns"
    )
    .unwrap();
    for p in POLICIES {
        write!(
            table,
            ",{p}_seed,{p}_offered,{p}_visits,{p}_x,{p}_y,{p}_cost"
        )
        .unwrap();
    }
    writeln!(table).unwrap();
    for w in windows {
        let anchor = &frames[w.anchor];
        let pts = anchor.pts;
        let reference = frames[w.start..w.anchor]
            .iter()
            .rev()
            .find(|f| matches!(f.kind, Slice::Idr(_) | Slice::Predicted(_)))
            .unwrap()
            .pts;
        assert!((1..=4).contains(&(pts - reference)));
        let fields: Vec<_> = display[reference + 1..=pts]
            .iter()
            .map(|f| &f.preview)
            .collect();
        let mut enc = encoder(tb);
        for (i, f) in frames[w.start..=w.anchor].iter().enumerate() {
            if w.start + i == w.anchor {
                enc.replay.seeds = Some(panel(&w.blocks, &fields, pts, &mut times));
            }
            let offset = (f.pts * BYTES) as u64;
            input.seek(SeekFrom::Start(offset)).unwrap();
            let frame = read_frame(input, &mut pool, tb, f.pts);
            let packet = encode(&mut enc, &frame, f, None);
            assert!(packet == f.packet);
            copy_pixels(&enc, &mut pixels);
            control.seek(SeekFrom::Start(offset)).unwrap();
            control.read_exact(&mut check).unwrap();
            assert!(pixels == check);
        }
        let skips: Vec<_> = enc
            .bands
            .iter()
            .flat_map(|b| b.displayed().skips())
            .collect();
        for s in enc.replay.seeds.take().unwrap().0 {
            let block = s.block;
            let target = anchor.targets[block];
            write!(table, "{pts},{reference},{block},{target}").unwrap();
            if let Some(r) = s.result.into_inner() {
                write!(
                    table,
                    ",0,{},{},{},{},{}",
                    u8::from(r.difficult),
                    r.legal,
                    r.oracle,
                    r.search_ns,
                    r.exhaustive_ns
                )
                .unwrap();
                for (seed, arm) in std::iter::once(None).chain(s.seeds).zip(r.arms) {
                    let value = seed.map(|[x, y]| format!("{x} {y}")).unwrap_or_default();
                    write!(
                        table,
                        ",{value},{},{},{},{},{}",
                        u8::from(arm.offered),
                        arm.visits,
                        arm.best[0],
                        arm.best[1],
                        arm.cost
                    )
                    .unwrap();
                }
                writeln!(table).unwrap();
            } else {
                assert!(skips[block]);
                // No search timings, oracle or per-policy observations.
                writeln!(table, ",1,,,,,{}", ",,,,,,".repeat(POLICIES.len())).unwrap();
            }
        }
        eprintln!(
            "verified seeds {pts} reference={reference} prefix={}",
            w.anchor + 1 - w.start
        );
    }
    table.flush().unwrap();
}

#[test]
fn affine_recovers_center_and_rejects_missing_or_inconsistent_neighbors() {
    let mut rows = Vec::new();
    for y in 0..=2 {
        for x in -2..=2 {
            if (x, y) != (0, 0) {
                rows.push((
                    [f64::from(x), f64::from(y)],
                    [4 + x + 2 * y, 8 - 2 * x - 4 * y],
                ));
            }
        }
    }
    assert_eq!(rank_one(&rows), Some([4, 8]));
    assert_eq!(rank_one(&rows[..7]), None);
    assert_eq!(rank_one(&[([1., 0.], [0, 0]); 8]), None);
    rows[0].1 = [48, 48];
    assert_eq!(rank_one(&rows), None);
}

#[test]
fn seed_paths_compose_across_reordering_and_stop_at_missing_links() {
    let mut field = Preview {
        benefit: vec![],
        motion: vec![None; COLS],
    };
    field.motion[1] = Some([1, 0]);
    field.motion[2] = Some([-4, 0]);
    assert_eq!(paths(&[&field, &field])[2], Some([-12, 0]));
    assert_eq!(paths(&[&field, &field])[0], None);
    let mut rows = Vec::new();
    neighbors(&[Some([0, 0]); COLS * 3], 0, &mut rows);
    assert_eq!(rows.len(), 8);
}
