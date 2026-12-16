use super::{PIXELS, SIZE, Velocity};
use crate::scenes::{Site, texture};

const PAIRS: [[Velocity; 2]; 3] = [[(-1, 0), (0, 1)], [(0, 0), (2, -1)], [(1, 1), (-1, -1)]];

#[derive(Clone, Copy, Debug)]
pub enum Kind {
    Main,
    Weak,
    Contrast,
    Single,
    Same,
    Noise,
}

#[derive(Clone, Copy)]
pub struct Case {
    pub kind: Kind,
    pub pair: usize,
    pub motion: [Velocity; 2],
    eighths: u8,
}

pub fn cases() -> impl Iterator<Item = Case> {
    use Kind::*;
    let main = PAIRS.into_iter().enumerate().flat_map(|(pair, motion)| {
        [2, 4, 6].map(move |eighths| Case {
            kind: Main,
            pair,
            motion,
            eighths,
        })
    });
    main.chain([Weak, Contrast, Single, Same, Noise].map(|kind| Case {
        kind,
        pair: 0,
        motion: if matches!(kind, Same) {
            [(-1, 0); 2]
        } else {
            PAIRS[0]
        },
        eighths: match kind {
            Weak => 1,
            Single => 8,
            _ => 4,
        },
    }))
}

impl Case {
    pub fn weight(self) -> f64 {
        f64::from(self.eighths) / 8.
    }

    fn values(self, i: usize, t: i32, seed: u32) -> [u16; 2] {
        let [mut a, b] = std::array::from_fn(|k| {
            let (dx, dy) = self.motion[k];
            let p = Site {
                layer: if matches!(self.kind, Kind::Noise) {
                    t as u8
                } else {
                    k as u8
                },
                x: (i % SIZE) as i32 - t * dx,
                y: (i / SIZE) as i32 - t * dy,
            };
            u16::from(texture(seed, p))
        });
        if matches!(self.kind, Kind::Contrast) {
            a = (a + 104) / 2;
        }
        let w = u16::from(self.eighths);
        [a * w, b * (8 - w)]
    }

    pub fn render(self, n: usize, seed: u32) -> Vec<Vec<u8>> {
        (0..n)
            .map(|t| {
                (0..PIXELS)
                    .map(|i| {
                        let [a, b] = self.values(i, t as i32, seed);
                        ((a + b) / 8) as u8
                    })
                    .collect()
            })
            .collect()
    }

    pub fn layers(self, t: i32, seed: u32) -> [Vec<f64>; 2] {
        std::array::from_fn(|k| {
            (0..PIXELS)
                .map(|i| f64::from(self.values(i, t, seed)[k]) / 8.)
                .collect()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scenes::{self, Scene};

    #[test]
    fn original_equal_blends_match() {
        let case = cases().nth(1).unwrap();
        for s in scenes::samples().filter(|s| s.scene == Scene::Blend) {
            assert_eq!(case.render(s.luma.len(), s.seed), s.luma);
        }
    }

    #[test]
    fn contrast_can_hide_a_change_in_opacity() {
        // All intensities remain in [8,248]. The equality holds even
        // before quantization and independently of the two motion fields.
        for a in -20..=20 {
            for b in -20..=20 {
                let equal = 2 * (128 + 3 * a) + 2 * (128 + 3 * b);
                let quarter = (128 + 6 * a) + 3 * (128 + 2 * b);
                assert_eq!(equal, quarter);
            }
        }
    }
}
