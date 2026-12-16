//! Only this stage joins source-only predictions to the hidden provenance.
use super::{
    analysis::{METHODS, Track, discover},
    scenes::{self, Labels, Site},
};
use std::collections::HashSet;

struct Truth<'a> {
    frames: &'a [Vec<Labels>],
    visible: Vec<HashSet<Site>>,
}

impl<'a> Truth<'a> {
    fn new(frames: &'a [Vec<Labels>]) -> Self {
        let visible = frames
            .iter()
            .map(|f| f.iter().flatten().flatten().copied().collect())
            .collect();
        Self { frames, visible }
    }
}

#[derive(Default, Debug)]
struct Counts {
    tp: usize,
    fp: usize,
    misses: usize,
    returns: usize,
    recovered: usize,
    eligible: usize,
    exact: usize,
}

impl Counts {
    fn observe(&mut self, truth: &Truth, track: &Track) {
        assert_eq!(track.len(), truth.frames.len());
        let origins = truth.frames[0][track[0].unwrap()];
        let mut present = [true; 2];
        let mut any = false;
        let mut perfect = true;
        for (t, &prediction) in track.iter().enumerate().skip(1) {
            let mut matched = false;
            for (j, site) in origins.iter().enumerate() {
                let Some(site) = site else { continue };
                let here = truth.visible[t].contains(site);
                let hit = !matched
                    && prediction.is_some_and(|p| truth.frames[t][p].contains(&Some(*site)));
                if here && !present[j] {
                    self.returns += 1;
                    self.recovered += usize::from(hit);
                }
                present[j] = here;
                any |= here;
                if hit {
                    matched = true;
                    self.tp += 1;
                } else if here {
                    self.misses += 1;
                    perfect = false;
                }
            }
            if prediction.is_some() && !matched {
                self.fp += 1;
                perfect = false;
            }
        }
        self.eligible += usize::from(any);
        self.exact += usize::from(any && perfect);
    }
}

pub fn synthetic() {
    println!("scene,frames,seed,method,tp,fp,fn,returns,recovered,eligible,exact");
    for s in scenes::samples() {
        let estimates = discover(&s.luma);
        let truth = Truth::new(&s.truth);
        for (j, method) in METHODS.iter().enumerate() {
            let mut c = Counts::default();
            for tracks in &estimates {
                c.observe(&truth, &tracks[j]);
            }
            println!(
                "{:?},{},{},{method},{},{},{},{},{},{},{}",
                s.scene,
                s.luma.len(),
                s.seed,
                c.tp,
                c.fp,
                c.misses,
                c.returns,
                c.recovered,
                c.eligible,
                c.exact
            );
        }
    }
}

#[test]
fn a_wrong_site_costs_a_miss_and_a_false_positive() {
    let sample = scenes::samples().next().unwrap();
    let mut c = Counts::default();
    let mut track = vec![Some(0); sample.luma.len()];
    track[2] = Some(1);
    c.observe(&Truth::new(&sample.truth), &track);
    assert_eq!([c.tp, c.fp, c.misses, c.eligible, c.exact], [6, 1, 1, 1, 0]);
}

#[test]
fn a_single_track_cannot_claim_two_independent_origins() {
    let blend = scenes::samples()
        .find(|s| s.scene == scenes::Scene::Blend)
        .unwrap();
    let mut c = Counts::default();
    let track = (0..8).map(|t| Some(20 - t)).collect();
    c.observe(&Truth::new(&blend.truth), &track);
    assert_eq!([c.tp, c.fp, c.misses, c.eligible, c.exact], [7, 0, 7, 1, 0]);
}
