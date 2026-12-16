//! Fixed-budget integer search on the live, pre-decision P block state.
//! All five arms read the same predictors. None writes to the encoder.
use super::{Mv, Picture, Plane, Plane8, Sampling, vector_cost};
use std::sync::OnceLock;
use std::time::Instant;

const BUDGET: usize = 24;
const RANGE: i32 = 48;
pub(crate) type Point = [i32; 2];

pub(crate) struct Sample {
    pub block: usize,
    pub seeds: [Option<Point>; 4],
    pub result: OnceLock<Measurement>,
}

pub(crate) struct Panel(pub Vec<Sample>);

pub(crate) struct Measurement {
    pub oracle: u32,
    pub legal: usize,
    pub difficult: bool,
    pub arms: [Outcome; 5],
    pub search_ns: u128,
    pub exhaustive_ns: u128,
}

pub(crate) struct Outcome {
    pub offered: bool,
    pub cost: u32,
    pub best: Point,
    pub visits: usize,
}

struct Problem<F> {
    // All coordinates are integer pixels, including the inclusive bounds.
    min: Point,
    max: Point,
    score: F,
    predictor: Point,
    collocated: Option<Point>,
    strip: Point,
    neighbors: [Option<Point>; 5],
    price: u32,
}

fn integer(mv: Mv) -> Point {
    [mv.0, mv.1].map(|v| (v + 2) >> 2)
}

impl<F: Fn(Point) -> u32> Problem<F> {
    fn search(&self, seed: Option<Point>) -> (bool, Outcome) {
        let mut seen = [[0; 2]; BUDGET];
        let mut result = Outcome {
            offered: false,
            cost: u32::MAX,
            best: [0, 0],
            visits: 0,
        };
        let mut visit = |p: Point, r: &mut Outcome| {
            if r.visits == BUDGET
                || (0..2).any(|i| p[i] < self.min[i] || p[i] > self.max[i])
                || seen[..r.visits].contains(&p)
            {
                return false;
            }
            seen[r.visits] = p;
            r.visits += 1;
            let cost = (self.score)(p);
            if cost < r.cost {
                r.cost = cost;
                r.best = p;
            }
            true
        };
        visit(self.predictor, &mut result);
        visit([0; 2], &mut result);
        if result.cost > self.price * 48
            && let Some(p) = self.collocated
        {
            visit(p, &mut result);
        }
        visit(self.strip, &mut result);
        let difficult = result.cost > self.price * 64;
        if difficult {
            if let Some(p) = seed {
                result.offered = visit(p, &mut result);
            }
            for &p in self.neighbors.iter().flatten() {
                visit(p, &mut result);
            }
        }
        for step in [4, 2, 1] {
            for _ in 0..4 {
                let [x, y] = result.best;
                for p in [[x - step, y], [x + step, y], [x, y - step], [x, y + step]] {
                    visit(p, &mut result);
                }
                if result.visits == BUDGET || [x, y] == result.best {
                    break;
                }
            }
        }
        // Fixed center for the fill. Even at a corner a 5x5 quadrant
        // contains enough legal points for a full budget.
        let [x, y] = result.best;
        'rings: for radius in 1i32..=4 {
            for dy in -radius..=radius {
                for dx in -radius..=radius {
                    if result.visits == BUDGET {
                        break 'rings;
                    }
                    if dx.abs().max(dy.abs()) == radius {
                        visit([x + dx, y + dy], &mut result);
                    }
                }
            }
        }
        assert_eq!(result.visits, BUDGET);
        (difficult, result)
    }

    fn measure(&self, seeds: [Option<Point>; 4]) -> Measurement {
        let start = Instant::now();
        let (difficult, base) = self.search(None);
        let arms = seeds.map(|seed| {
            let (gate, arm) = self.search(seed);
            assert_eq!(gate, difficult);
            if !arm.offered {
                assert_eq!((arm.best, arm.cost), (base.best, base.cost));
            }
            arm
        });
        let search_ns = start.elapsed().as_nanos();
        let start = Instant::now();
        let mut oracle = u32::MAX;
        let mut legal = 0;
        for y in self.min[1]..=self.max[1] {
            for x in self.min[0]..=self.max[0] {
                oracle = oracle.min((self.score)([x, y]));
                legal += 1;
            }
        }
        let exhaustive_ns = start.elapsed().as_nanos();
        let [t, g, m, l] = arms;
        let arms = [base, t, g, m, l];
        assert!(arms.iter().all(|r| r.cost >= oracle));
        Measurement {
            oracle,
            legal,
            difficult,
            arms,
            search_ns,
            exhaustive_ns,
        }
    }
}

impl Panel {
    pub(crate) fn observe(
        &self,
        current: &Picture,
        reference: &Picture,
        plane: Plane<'_>,
        first: usize,
        idx: usize,
        qp: u8,
    ) {
        let Ok(i) = self.0.binary_search_by_key(&(first + idx), |s| s.block) else {
            return;
        };
        let sample = &self.0[i];
        let r = &reference.y;
        assert!(current.high && reference.range() == RANGE && reference.vertical_range() == RANGE);
        let cols = r.stride / 16;
        let (x, y) = (idx % cols * 16, idx / cols * 16);
        let src = Plane8::new(
            Plane {
                data: &plane.data[y * plane.stride + x..],
                stride: plane.stride,
            },
            16,
            16,
        )
        .unwrap();
        let coded = r.coded();
        let (predictor, _) = current.predictors(idx);
        let policy = current.search_policy;
        let price = super::super::decision::lambda(qp).clamp(1, u32::from(policy.vector_price_cap));
        let right = idx % cols + 1 < cols;
        let at = |pic: &Picture, j: usize, part: usize| {
            pic.motion
                .get(j)
                .copied()
                .flatten()
                .map(|v| integer(v[part]))
        };
        let origin = [x as i32, (y + r.origin) as i32];
        let problem = Problem {
            min: origin.map(|x| (-x).max(-RANGE)),
            max: [
                (r.stride - 16) as i32 - origin[0],
                (r.rows - 16) as i32 - origin[1],
            ]
            .map(|d| d.min(RANGE)),
            predictor: integer(predictor),
            collocated: at(reference, idx, 0),
            strip: integer(current.hints[x / super::STRIP]),
            neighbors: [
                right.then(|| at(reference, idx + 1, 0)).flatten(),
                at(reference, idx + cols, 0),
                (x != 0).then(|| at(current, idx - 1, 1)).flatten(),
                (y != 0).then(|| at(current, idx - cols, 2)).flatten(),
                (y != 0 && right)
                    .then(|| at(current, idx - cols + 1, 2))
                    .flatten(),
            ],
            price,
            score: |[dx, dy]: Point| {
                let pos = [(origin[0] + dx) as usize * 4, (origin[1] + dy) as usize * 4];
                let bias = vector_cost(
                    Mv(dx * 4, dy * 4),
                    predictor,
                    price,
                    policy.zero_penalty,
                    false,
                );
                bias + r
                    .dsp
                    .luma_sad(src, coded, pos, Sampling::Full, u32::MAX)
                    .unwrap()
            },
        };
        assert!(sample.result.set(problem.measure(sample.seeds)).is_ok());
    }
}

#[test]
fn budget_counts_unique_legal_positions_and_preserves_ties() {
    let calls = std::cell::Cell::new(0);
    let p = Problem {
        min: [0; 2],
        max: [48; 2],
        price: 1,
        predictor: [0; 2],
        collocated: Some([0; 2]),
        strip: [0; 2],
        neighbors: [None; 5],
        score: |v| {
            calls.set(calls.get() + 1);
            if v == [30, 30] { 0 } else { 100 }
        },
    };
    let r = p.measure([None, Some([-1, 0]), Some([0, 0]), Some([30, 30])]);
    assert_eq!(calls.get(), 5 * BUDGET + 49 * 49);
    assert_eq!(r.oracle, 0);
    for arm in &r.arms[..4] {
        assert!(!arm.offered);
        assert_eq!(arm.best, [0; 2]);
    }
    assert!(r.arms[4].offered);
    assert_eq!(r.arms[4].cost, 0);
}
