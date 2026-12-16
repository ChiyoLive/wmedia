//! Provenance scoring is independent from the blind graph builder.
use super::{Graph, HEADER, PIXELS, SIZE, report, run};
use crate::scenes::{self, Labels, Site, texture};
use std::collections::HashSet;

fn panels(n: usize, seed: u32, offset: usize) -> (Vec<Vec<u8>>, Vec<Vec<Labels>>) {
    (0..n as i32)
        .map(|t| {
            (0..PIXELS)
                .map(|i| {
                    let (x, y) = ((i % SIZE) as i32, (i / SIZE) as i32);
                    let right = i % SIZE >= SIZE / 2 - offset;
                    let bottom = i / SIZE >= SIZE / 2 + offset;
                    let layer = u8::from(right) + 2 * u8::from(bottom);
                    let a = Site {
                        layer,
                        x: if right { x + t } else { x },
                        y: if layer == 2 { y - t } else { y },
                    };
                    let b = Site {
                        layer: 4,
                        x,
                        y: y - t,
                    };
                    let p = texture(seed, a);
                    if layer == 3 {
                        (p.midpoint(texture(seed, b)), [Some(a), Some(b)])
                    } else {
                        (p, [Some(a), None])
                    }
                })
                .unzip()
        })
        .unzip()
}

fn probes() -> impl Iterator<Item = usize> {
    (2..SIZE)
        .step_by(4)
        .flat_map(|y| (2..SIZE).step_by(4).map(move |x| y * SIZE + x))
}

fn measure(g: &Graph, truth: &[Vec<Labels>], visible: &[HashSet<Site>]) -> [usize; 5] {
    let mut incidence = vec![Vec::new(); PIXELS];
    for e in &g.edges {
        let first = e.members[0];
        if first < PIXELS {
            incidence[first].push(&e.members);
        }
    }
    let mut counts = [0; 5];
    let [tp, fp, miss, returns, found] = &mut counts;
    for i in probes() {
        let mut active = [true; 2];
        for t in 1..truth.len() {
            if t == truth.len() / 2 {
                continue;
            }
            let mut hits = [false; 2];
            for edge in &incidence[i] {
                let Some(&site) = edge.iter().find(|&&k| k / PIXELS == t) else {
                    continue;
                };
                let matched = truth[0][i].iter().enumerate().position(|(j, x)| {
                    !hits[j] && x.is_some() && truth[t][site % PIXELS].contains(x)
                });
                if let Some(j) = matched {
                    hits[j] = true;
                    *tp += 1;
                } else {
                    *fp += 1;
                }
            }
            for (j, origin) in truth[0][i].iter().enumerate() {
                let Some(origin) = origin else {
                    continue;
                };
                let here = visible[t].contains(origin);
                if here && !active[j] {
                    *returns += 1;
                    *found += usize::from(hits[j]);
                }
                *miss += usize::from(here && !hits[j]);
                active[j] = here;
            }
        }
    }
    counts
}

// The Repeat generator has horizontal period eight. Check that at least one
// different physical copy can be retrieved for each nonflat initial probe.
fn substitutes(g: &Graph, image: &[u8]) -> (usize, usize) {
    let mut recovered = HashSet::new();
    for group in &g.alternatives {
        if group[0] >= PIXELS {
            continue;
        }
        for &i in group {
            if group
                .iter()
                .any(|&j| i != j && i / SIZE == j / SIZE && i.abs_diff(j) % 8 == 0)
            {
                recovered.insert(i);
            }
        }
    }
    let mut eligible = 0;
    let mut found = 0;
    for i in probes() {
        if (0..3).any(|k| (0..3).any(|j| image[i - SIZE - 1 + k * SIZE + j] != image[i])) {
            eligible += 1;
            found += usize::from(recovered.contains(&i));
        }
    }
    (eligible, found)
}

pub fn synthetic(first: u32, dump: bool) {
    let regular = scenes::SCENES
        .into_iter()
        .map(|s| (Some(s), 0))
        .chain([(None, 0)]);
    panel(regular, first, dump);
}

pub fn offset(dump: bool) {
    panel([(None, 0), (None, 4)], 7, dump);
}

fn panel(scenes: impl IntoIterator<Item = (Option<scenes::Scene>, usize)>, first: u32, dump: bool) {
    use std::io::Write;
    if !dump {
        println!(
            "scene,frames,seed,tp,fp,fn,returns,recovered,single_tp,single_fp,single_fn,eligible,substitutes,{HEADER}"
        );
    }
    for (scene, offset) in scenes {
        for n in [8, 16] {
            for seed in first..first + 3 {
                let (name, luma, truth) = if let Some(scene) = scene {
                    let sample = scenes::render(scene, seed, n);
                    (format!("{scene:?}"), sample.luma, sample.truth)
                } else {
                    let (frames, truth) = panels(n, seed, offset);
                    (
                        String::from(if offset == 0 { "Panels" } else { "Offset" }),
                        frames,
                        truth,
                    )
                };
                if dump {
                    for f in luma {
                        std::io::stdout().write_all(&f).unwrap();
                    }
                    continue;
                }
                let exp = run(&luma);
                let visible: Vec<_> = truth
                    .iter()
                    .map(|f| f.iter().flatten().flatten().copied().collect())
                    .collect();
                let [tp, fp, miss, returns, found] = measure(&exp.graph, &truth, &visible);
                let [a, b, c, ..] = measure(&exp.single, &truth, &visible);
                let (eligible, aliases) = if scene == Some(scenes::Scene::Repeat) {
                    substitutes(&exp.graph, &luma[0])
                } else {
                    (0, 0)
                };
                let data = report(&exp, &luma[n / 2]);
                println!(
                    "{name},{n},{seed},{tp},{fp},{miss},{returns},{found},{a},{b},{c},{eligible},{aliases},{data}"
                );
            }
        }
    }
}
