//! Source-only sharing hypergraphs. Synthetic labels enter only the scorer.
mod model;
mod motion;
mod score;

use crate::{
    PIXELS, SIZE,
    layers::fit::{Velocity as Motion, interior},
};
use model::Graph;
use motion::Local;

type Frames<'a> = [Option<&'a [u8]>];
const SIDE: usize = 8;
const COLS: usize = SIZE / SIDE;
const TILES: usize = COLS * COLS;
const CONTROLS: usize = 6;
const METHODS: usize = CONTROLS + 1;
type Costs = [[f64; METHODS]; TILES];

fn tile(i: usize) -> usize {
    i / SIZE / SIDE * COLS + i % SIZE / SIDE
}

fn shift(i: usize, v: Motion, t: i32) -> Option<usize> {
    let (x, y) = ((i % SIZE) as i32 + t * v.0, (i / SIZE) as i32 + t * v.1);
    let range = 0..SIZE as i32;
    (range.contains(&x) && range.contains(&y)).then(|| y as usize * SIZE + x as usize)
}

fn costs(target: &[u8], simple: &[[f64; CONTROLS]], prediction: &[f64]) -> Costs {
    let mut costs = [[0.; METHODS]; TILES];
    for i in interior() {
        for (k, &x) in simple[i].iter().chain([&prediction[i]]).enumerate() {
            costs[tile(i)][k] += (x - f64::from(target[i])).powi(2);
        }
    }
    costs
}

fn best(row: &[f64]) -> usize {
    (0..row.len())
        .min_by(|&a, &b| row[a].total_cmp(&row[b]))
        .unwrap()
}

struct Experiment {
    graph: Graph,
    single: Graph,
    inside: Costs,
    controls: Vec<[f64; CONTROLS]>,
    prediction: Vec<f64>,
    split: [bool; TILES],
}

fn choose(input: &Frames, t: usize) -> ([bool; TILES], Costs) {
    let mut train = input.to_vec();
    let target = train[t].take().unwrap();
    let local = Local::analyze(&train, t);
    let v = &local.motions;
    let simple = local.controls(&train, t);
    let errors = [false, true].map(|flag| {
        let mask = [flag; TILES];
        let mut g = Graph::build(&train, v, &mask);
        costs(target, &simple, &g.predict(&train, t, v, &mask))
    });
    let split = std::array::from_fn(|j| {
        let single = errors[0][j][CONTROLS];
        local.supported[j] && single > f64::EPSILON && errors[1][j][CONTROLS] <= 0.9 * single
    });
    let mut g = Graph::build(&train, v, &split);
    let inner = costs(target, &simple, &g.predict(&train, t, v, &split));
    (split, inner)
}

fn infer(input: &Frames, t: usize) -> Experiment {
    assert!(input[t].is_none());
    let (split, inside) = choose(input, t - 1);
    let local = Local::analyze(input, t);
    let single = Graph::build(input, &local.motions, &[false; TILES]);
    let mut graph = Graph::build(input, &local.motions, &split);
    let prediction = graph.predict(input, t, &local.motions, &split);
    graph.alternatives = model::aliases(input);
    Experiment {
        graph,
        single,
        inside,
        controls: local.controls(input, t),
        prediction,
        split,
    }
}

fn run(frames: &[Vec<u8>]) -> Experiment {
    let mut input: Vec<_> = frames.iter().map(|v| Some(v.as_slice())).collect();
    let t = frames.len() / 2;
    input[t] = None;
    infer(&input, t)
}

fn report(exp: &Experiment, target: &[u8]) -> String {
    let outer = costs(target, &exp.controls, &exp.prediction);
    let mut sums = [0.; METHODS + 4];
    let (mut chosen, mut worse, mut base_miss, mut miss) = (0, 0, 0, 0);
    for (inside, actual) in exp.inside.iter().zip(outer) {
        let a = best(&inside[..CONTROLS]);
        let b = best(inside);
        let low = actual[best(&actual[..CONTROLS])];
        let oracle = actual[best(&actual)];
        chosen += usize::from(b == CONTROLS);
        worse += usize::from(actual[b] > actual[a]);
        base_miss += usize::from(actual[a] > low);
        miss += usize::from(actual[b] > oracle);
        for (dst, val) in sums.iter_mut().zip(
            actual
                .into_iter()
                .chain([actual[a], actual[b], low, oracle]),
        ) {
            *dst += val;
        }
    }
    let split = exp.split.iter().filter(|&&v| v).count();
    let edges = exp.graph.edges.len();
    let aliases = exp.graph.alternatives.len();
    let mut row = format!("{edges},{aliases},{split},{chosen},{worse},{base_miss},{miss}");
    for s in sums {
        row.push_str(&format!(",{s:.6}"));
    }
    row
}

const HEADER: &str = "edges,aliases,split,chosen,worse,base_miss,miss,copy,pair,short,aligned,cancel,global,graph,base,extended,base_best,best";

pub fn development(frames: &[Vec<u8>], dump: bool) -> std::io::Result<()> {
    let exp = run(frames);
    if dump {
        use std::io::Write;
        let mut out = std::io::BufWriter::new(std::io::stdout().lock());
        exp.graph.dump(&mut out)?;
        return out.flush();
    }
    println!("{HEADER}");
    println!("{}", report(&exp, &frames[frames.len() / 2]));
    Ok(())
}

pub use score::{offset, synthetic};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scenes::{Scene, render};

    #[test]
    fn no_wrap_or_hidden_data_in_graph_or_decisions() {
        assert_eq!(shift(SIZE - 1, (1, 0), 1), None);
        assert_eq!(shift(SIZE, (-1, 0), 1), None);
        let mut scene = render(Scene::Hud, 7, 8);
        let a = run(&scene.luma);
        scene.luma[4].fill(255);
        let b = run(&scene.luma);
        assert_eq!(a.prediction, b.prediction);
        assert_eq!(a.controls, b.controls);
        assert_eq!(a.inside, b.inside);
        assert_eq!(a.split, b.split);
        let mut x = Vec::new();
        let mut y = Vec::new();
        a.graph.dump(&mut x).unwrap();
        b.graph.dump(&mut y).unwrap();
        assert_eq!(x, y);
        for e in &a.graph.edges {
            assert!(e.members.len() >= 2);
            assert!(e.members.iter().all(|&k| k / PIXELS != 4));
            assert!(e.members.windows(2).all(|w| w[0] / PIXELS < w[1] / PIXELS));
        }
    }

    #[test]
    fn aliases_do_not_merge_sources_and_flat_fields_have_no_aliases() {
        let flat = vec![10; PIXELS];
        assert!(model::aliases(&[Some(&flat), None]).is_empty());
        let scene = render(Scene::Repeat, 7, 8);
        let exp = run(&scene.luma);
        let i = 42 * SIZE + 42;
        assert!(
            exp.graph
                .alternatives
                .iter()
                .any(|g| g.contains(&i) && g.contains(&(i + 8)))
        );
        let e = exp
            .graph
            .edges
            .iter()
            .find(|e| e.members.contains(&i))
            .unwrap();
        assert!(!e.members.contains(&(i + 8)));
        assert!(e.members.contains(&(i - 1 + PIXELS)));
    }

    #[test]
    fn overlapping_incidence_and_noise_rejection() {
        let blend = run(&render(Scene::Blend, 7, 8).luma);
        let mut degree = vec![0; PIXELS * 8];
        for e in blend.graph.edges {
            for i in e.members {
                degree[i] += 1;
            }
        }
        assert_eq!(degree.iter().max(), Some(&2));
        assert!(degree.iter().filter(|&&d| d == 2).count() > 6 * PIXELS);
        let noise = run(&render(Scene::Noise, 7, 8).luma);
        assert!(noise.split.iter().all(|x| !*x));
    }

    #[test]
    fn gaps_in_support_survive_without_connecting_the_occluder() {
        let sample = render(Scene::Reveal, 8, 8);
        let graph = run(&sample.luma).graph;
        let origin = 42 * SIZE + 30;
        let edge = graph.edges.iter().find(|e| e.members[0] == origin).unwrap();
        assert!(edge.members.contains(&(origin + 7 * PIXELS)));
        assert!(!edge.members.contains(&(origin + 3 * PIXELS)));
    }
}
