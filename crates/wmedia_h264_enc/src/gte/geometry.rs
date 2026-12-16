//! Sample before measuring the intervention. Coordinates are quarter-MB
//! units, matching the low-resolution search grid.
use super::{COLS, Preview};
use std::time::Instant;

type Point = [i32; 2];

fn distance([x, y]: Point, [u, v]: Point) -> f64 {
    f64::from(x - u).hypot(f64::from(y - v)) / 4.0
}

fn half_perimeter(points: &mut [Point], chain: &mut Vec<Point>) -> f64 {
    points.sort_unstable();
    let mut length = 0.;
    for reverse in [false, true] {
        chain.clear();
        for i in 0..points.len() {
            let c = points[if reverse { points.len() - 1 - i } else { i }];
            while chain.len() >= 2 {
                let a = chain[chain.len() - 2];
                let b = chain[chain.len() - 1];
                if (b[0] - a[0]) * (c[1] - a[1]) > (b[1] - a[1]) * (c[0] - a[0]) {
                    break;
                }
                chain.pop();
            }
            chain.push(c);
        }
        length += chain.windows(2).map(|p| distance(p[0], p[1])).sum::<f64>();
    }
    length / 2.
}

fn median<T: Ord + Copy + Default>(values: &mut [T]) -> T {
    if values.is_empty() {
        return T::default();
    }
    let index = values.len() / 2;
    *values.select_nth_unstable(index).1
}

pub(super) fn spaced(values: &[usize], count: usize) -> Vec<usize> {
    let n = count.min(values.len());
    (0..n)
        .map(|i| values[(2 * i + 1) * values.len() / (2 * n)])
        .collect()
}

fn magnitude(mv: Option<[i8; 2]>) -> i32 {
    mv.unwrap_or_default()
        .map(|d| i32::from(d).pow(2))
        .into_iter()
        .sum()
}

pub(super) fn sample(anchor: &Preview, targets: &[u8]) -> Vec<usize> {
    let full = COLS * (1080 / 16);
    let valid: Vec<_> = (0..full).filter(|&i| targets[i] > 0).collect();
    let score = |i: usize| anchor.benefit.get(i).copied().unwrap_or(0);
    let motion = |i: usize| magnitude(anchor.motion.get(i).copied().flatten());
    let mid_score = median(&mut valid.iter().copied().map(score).collect::<Vec<_>>());
    let mid_mv = median(&mut valid.iter().copied().map(motion).collect::<Vec<_>>());
    let mut groups: [Vec<usize>; 4] = Default::default();
    for &i in &valid {
        groups[2 * usize::from(score(i) > mid_score) + usize::from(motion(i) > mid_mv)].push(i);
    }
    let mut chosen: Vec<_> = groups.iter().flat_map(|g| spaced(g, 4)).collect();
    for i in valid {
        if chosen.len() == 16 {
            break;
        }
        if !chosen.contains(&i) {
            chosen.push(i);
        }
    }
    assert_eq!(chosen.len(), 16);
    chosen.sort_unstable();
    chosen
}

#[derive(Default)]
pub(super) struct Features {
    pub count: usize,
    pub duration: usize,
    pub max_distance: f64,
    pub hull: f64,
}

// Attribute each valid future preview block to one anchor block. Keep
// fractional displacement through the path and round only for link lookup.
pub(super) fn origin(fields: &[&Preview], index: usize) -> Option<(usize, Point)> {
    let (mut x, mut y) = ((index % COLS) as i32 * 4, (index / COLS) as i32 * 4);
    let pos = |x: i32, y: i32| {
        let col = usize::try_from((x + 2) >> 2).ok()?;
        let row = usize::try_from((y + 2) >> 2).ok()?;
        (col < COLS && row < 1080_usize.div_ceil(16)).then_some(row * COLS + col)
    };
    for f in fields.iter().rev() {
        let [dx, dy] = f.motion.get(pos(x, y)?)?.as_ref()?;
        x += i32::from(*dx);
        y += i32::from(*dy);
    }
    Some((pos(x, y)?, [x, y]))
}

pub(super) struct Stats {
    pub trace_ns: u128,
    pub hull_ns: u128,
    pub point_bytes: usize,
    pub scratch_bytes: usize,
}

pub(super) fn features(fields: &[&Preview], selected: &[usize]) -> (Vec<Features>, Stats) {
    let start = Instant::now();
    let mut points = vec![vec![[0; 2]]; selected.len()];
    let mut result: Vec<_> = selected.iter().map(|_| Features::default()).collect();
    let mut shift = [0; 2];
    let mut axis = Vec::new();
    for (t, field) in fields.iter().enumerate() {
        if field.motion.is_empty() {
            break;
        }
        for k in 0..2 {
            axis.clear();
            axis.extend(field.motion.iter().flatten().map(|v| v[k]));
            shift[k] += i32::from(median(&mut axis));
        }
        for i in 0..field.motion.len() {
            let Some((j, _)) = origin(&fields[..=t], i) else {
                continue;
            };
            let Ok(slot) = selected.binary_search(&j) else {
                continue;
            };
            let p = [
                4 * ((i % COLS) as i32 - (j % COLS) as i32) + shift[0],
                4 * ((i / COLS) as i32 - (j / COLS) as i32) + shift[1],
            ];
            let f = &mut result[slot];
            f.count += 1;
            f.duration = t + 1;
            f.max_distance = f.max_distance.max(distance(p, [0; 2]));
            points[slot].push(p);
        }
    }
    let trace_ns = start.elapsed().as_nanos();
    let start = Instant::now();
    let mut scratch = Vec::new();
    for (f, p) in result.iter_mut().zip(&mut points) {
        f.hull = half_perimeter(p, &mut scratch);
    }
    let hull_ns = start.elapsed().as_nanos();
    let point_bytes = points.capacity() * size_of::<Vec<Point>>()
        + points
            .iter()
            .map(|p| p.capacity() * size_of::<Point>())
            .sum::<usize>();
    (
        result,
        Stats {
            trace_ns,
            hull_ns,
            point_bytes,
            scratch_bytes: scratch.capacity() * size_of::<Point>(),
        },
    )
}

#[test]
fn hull_degeneracies_and_compensated_motion() {
    let mut chain = Vec::new();
    for (mut points, expected) in [
        (vec![[0, 0]], 0.),
        (vec![[0, 0], [4, 0], [8, 0], [8, 0]], 2.),
        (vec![[0, 0], [4, 0], [4, 4], [0, 4], [2, 2]], 2.),
    ] {
        assert_eq!(half_perimeter(&mut points, &mut chain), expected);
    }
    let field = Preview {
        benefit: vec![],
        motion: vec![Some([-4, 0]); COLS],
    };
    let (f, _) = features(&[&field, &field], &[0]);
    assert_eq!((f[0].count, f[0].duration, f[0].hull), (2, 2, 0.));
    let gap = Preview {
        benefit: vec![],
        motion: vec![],
    };
    let (f, _) = features(&[&field, &gap, &field], &[0]);
    assert_eq!(f[0].count, 1);
}
