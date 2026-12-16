//! A vertex is an observed (time, row, column), packed in raster order.
//! Only physical edges enter the additive fit. Alias edges are alternatives.
use super::{Frames, Motion, PIXELS, SIZE, tile};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Source {
    velocity: Motion,
    x: i32,
    y: i32,
}

impl Source {
    fn new(t: usize, i: usize, velocity: Motion) -> Self {
        Self {
            velocity,
            x: (i % SIZE) as i32 - t as i32 * velocity.0,
            y: (i / SIZE) as i32 - t as i32 * velocity.1,
        }
    }
}

pub struct Edge {
    source: Source,
    pub members: Vec<usize>,
    contribution: f64,
}

#[derive(Default)]
pub struct Graph {
    pub edges: Vec<Edge>,
    index: HashMap<Source, usize>,
    pub alternatives: Vec<Vec<usize>>,
}

fn patch(image: &[u8], i: usize) -> [u8; 9] {
    let (x, y) = (i % SIZE, i / SIZE);
    std::array::from_fn(|k| {
        let col = (x + k % 3).saturating_sub(1).min(SIZE - 1);
        let row = (y + k / 3).saturating_sub(1).min(SIZE - 1);
        image[row * SIZE + col]
    })
}

fn matches(a: [u8; 9], b: [u8; 9]) -> bool {
    a.into_iter()
        .zip(b)
        .map(|(x, y)| u32::from(x.abs_diff(y)))
        .sum::<u32>()
        <= 9 * 12
}

pub fn aliases(input: &Frames) -> Vec<Vec<usize>> {
    let mut result: Vec<Vec<usize>> = Vec::new();
    for (t, image) in input.iter().enumerate() {
        let Some(image) = image else { continue };
        let mut groups = HashMap::new();
        for i in 0..PIXELS {
            if [0, SIZE - 1].contains(&(i % SIZE)) || [0, SIZE - 1].contains(&(i / SIZE)) {
                continue;
            }
            let p = patch(image, i);
            if p.iter().all(|&x| x == p[0]) {
                continue;
            }
            let id = t * PIXELS + i;
            let (first, group) = groups.entry(p).or_insert((id, None));
            if *first == id {
                continue;
            }
            let slot = group.get_or_insert_with(|| {
                result.push(vec![*first]);
                result.len() - 1
            });
            result[*slot].push(id);
        }
    }
    result
}

impl Graph {
    pub fn build(input: &Frames, motions: &[[Motion; 2]], split: &[bool]) -> Self {
        let mut graph = Graph::default();
        for (t, frame) in input.iter().enumerate() {
            if frame.is_none() {
                continue;
            }
            for i in 0..PIXELS {
                let j = tile(i);
                for &v in &motions[j][..1 + usize::from(split[j])] {
                    let source = Source::new(t, i, v);
                    let idx = *graph.index.entry(source).or_insert_with(|| {
                        graph.edges.push(Edge {
                            source,
                            members: Vec::new(),
                            contribution: 0.,
                        });
                        graph.edges.len() - 1
                    });
                    graph.edges[idx].members.push(t * PIXELS + i);
                }
            }
        }
        // Single-source appearances must agree with at least one other
        // observation. A mixture need not resemble an individual component.
        let sample = |k: usize| patch(input[k / PIXELS].unwrap(), k % PIXELS);
        for edge in &mut graph.edges {
            let mut keep = 0u32;
            for (j, &k) in edge.members.iter().enumerate() {
                if split[tile(k % PIXELS)]
                    || edge
                        .members
                        .iter()
                        .any(|&m| m != k && matches(sample(k), sample(m)))
                {
                    keep |= 1 << j;
                }
            }
            let mut pos = 0;
            edge.members.retain(|_| {
                pos += 1;
                keep & (1 << (pos - 1)) != 0
            });
        }
        graph.edges.retain(|e| e.members.len() >= 2);
        graph.index.clear();
        for (j, e) in graph.edges.iter().enumerate() {
            graph.index.insert(e.source, j);
        }
        graph
    }

    // Sparse coordinate descent on sum_i (Y_i - dc - sum_{e contains i} z_e)^2.
    // Values for unsupported query sites remain at the copy baseline.
    pub fn predict(
        &mut self,
        input: &Frames,
        t: usize,
        motions: &[[Motion; 2]],
        split: &[bool],
    ) -> Vec<f64> {
        let previous = input[t - 1].unwrap();
        let mut residual = vec![0.; input.len() * PIXELS];
        let dc = input
            .iter()
            .flatten()
            .flat_map(|f| f.iter())
            .map(|&x| u64::from(x))
            .sum::<u64>() as f64
            / (input.iter().flatten().count() * PIXELS) as f64;
        for (j, f) in input.iter().enumerate() {
            if let Some(f) = f {
                for (i, &x) in f.iter().enumerate() {
                    residual[j * PIXELS + i] = f64::from(x) - dc;
                }
            }
        }
        for e in &mut self.edges {
            e.contribution = 0.;
        }
        let sweeps = if split.contains(&true) { 32 } else { 1 };
        for _ in 0..sweeps {
            for edge in &mut self.edges {
                let delta = edge.members.iter().map(|&id| residual[id]).sum::<f64>()
                    / edge.members.len() as f64;
                edge.contribution += delta;
                for &id in &edge.members {
                    residual[id] -= delta;
                }
            }
        }
        (0..PIXELS)
            .map(|i| {
                let j = tile(i);
                let mut value = dc;
                for &v in &motions[j][..1 + usize::from(split[j])] {
                    let Some(&idx) = self.index.get(&Source::new(t, i, v)) else {
                        return f64::from(previous[i]);
                    };
                    value += self.edges[idx].contribution;
                }
                value.clamp(0., 255.)
            })
            .collect()
    }

    pub fn dump(&self, mut out: impl std::io::Write) -> std::io::Result<()> {
        writeln!(out, "kind,edge,dx,dy,frame,x,y")?;
        for (j, e) in self.edges.iter().enumerate() {
            let (dx, dy) = e.source.velocity;
            for &k in &e.members {
                writeln!(
                    out,
                    "source,{j},{dx},{dy},{},{},{}",
                    k / PIXELS,
                    k % SIZE,
                    k % PIXELS / SIZE
                )?;
            }
        }
        for (j, e) in self.alternatives.iter().enumerate() {
            for &k in e {
                writeln!(
                    out,
                    "alias,{j},,,{},{},{}",
                    k / PIXELS,
                    k % SIZE,
                    k % PIXELS / SIZE
                )?;
            }
        }
        Ok(())
    }
}
