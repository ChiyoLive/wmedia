//! Provenance is the layer and its texture coordinate before projection.
//! Each visible sample has one source, or two with equal weights.
use super::{PIXELS, SIZE};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scene {
    Static,
    Pan,
    Hud,
    Reveal,
    Ramp,
    ZoomTurn,
    Repeat,
    Noise,
    Blend,
}

use Scene::*;

pub const SCENES: [Scene; 9] = [
    Static, Pan, Hud, Reveal, Ramp, ZoomTurn, Repeat, Noise, Blend,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Site {
    pub(super) layer: u8,
    pub(super) x: i32,
    pub(super) y: i32,
}

pub type Labels = [Option<Site>; 2];

pub struct Sample {
    pub scene: Scene,
    pub seed: u32,
    pub luma: Vec<Vec<u8>>,
    pub truth: Vec<Vec<Labels>>,
}

pub fn samples() -> impl Iterator<Item = Sample> {
    SCENES.into_iter().flat_map(|scene| {
        [8, 16]
            .into_iter()
            .flat_map(move |length| (1..=3).map(move |seed| render(scene, seed, length)))
    })
}

// Deterministic integer texture with headroom for the brightness ramp.
pub(super) fn texture(seed: u32, p: Site) -> u8 {
    let mut v = seed
        ^ (p.x as u32).wrapping_mul(0x9e3779b1)
        ^ (p.y as u32).wrapping_mul(0x85ebca77)
        ^ u32::from(p.layer).wrapping_mul(0xc2b2ae3d);
    v ^= v >> 16;
    v = v.wrapping_mul(0x7feb352d);
    v ^= v >> 15;
    v = v.wrapping_mul(0x846ca68b);
    32 + ((v ^ (v >> 16)) % 144) as u8
}

fn sources(scene: Scene, x: i32, y: i32, t: i32, length: i32) -> Labels {
    let fixed = Site { layer: 0, x, y };
    let pan = Site { x: x + t, ..fixed };
    let other = Site {
        layer: 1,
        x,
        y: y - t,
    };
    let primary = match scene {
        Static => fixed,
        Pan | Repeat | Ramp => pan,
        Hud if (12..68).contains(&x) && (12..32).contains(&y) => Site { layer: 1, ..fixed },
        Hud => pan,
        // A panel moves completely across the background, entering and leaving off-screen.
        Reveal => {
            let left = (SIZE as i32 + 24) * t / (length - 1) - 24;
            if (left..left + 24).contains(&x) {
                Site {
                    layer: 1,
                    x: x - left,
                    y,
                }
            } else {
                fixed
            }
        }
        ZoomTurn => {
            // Inverse similarity transform around the image center, nearest sample.
            let c = SIZE as i32 / 2;
            let round = |z: i32| (z + 64).div_euclid(128) + c;
            Site {
                x: round((128 - t) * (x - c) + t * (y - c)),
                y: round((128 - t) * (y - c) - t * (x - c)),
                ..fixed
            }
        }
        Noise => Site {
            layer: t as u8,
            ..fixed
        },
        Blend => return [Some(pan), Some(other)],
    };
    [Some(primary), None]
}

pub(super) fn render(scene: Scene, seed: u32, length: usize) -> Sample {
    let mut sample = Sample {
        scene,
        seed,
        luma: Vec::new(),
        truth: Vec::new(),
    };
    for t in 0..length {
        let mut pixels = Vec::with_capacity(PIXELS);
        let mut labels = Vec::with_capacity(PIXELS);
        for i in 0..PIXELS {
            let pair = sources(
                scene,
                (i % SIZE) as i32,
                (i / SIZE) as i32,
                t as i32,
                length as i32,
            );
            let mut p = pair[0].unwrap();
            // Appearance repeats every eight columns. Physical labels stay distinct.
            if scene == Repeat {
                p.x %= 8;
            }
            let mut value = texture(seed, p);
            if let Some(q) = pair[1] {
                value = value.midpoint(texture(seed, q));
            }
            if scene == Noise && value > 169 {
                value = 245;
            }
            if scene == Ramp {
                value += 4 * t as u8;
            }
            pixels.push(value);
            labels.push(pair);
        }
        sample.luma.push(pixels);
        sample.truth.push(labels);
    }
    sample
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_follow_texture_through_motion_and_occlusion() {
        let k = 48 * SIZE + 48;
        let pan = render(Pan, 1, 8);
        assert_eq!(pan.luma[0][k], pan.luma[7][k - 7]);
        assert_eq!(pan.truth[0][k], pan.truth[7][k - 7]);
        let reveal = render(Reveal, 1, 8);
        assert_ne!(reveal.truth[0][k], reveal.truth[4][k]);
        assert_eq!(reveal.truth[0][k], reveal.truth[7][k]);
        assert_eq!(reveal.luma[0][k], reveal.luma[7][k]);
    }

    #[test]
    fn equivalent_appearance_and_blends_preserve_physical_origins() {
        let repeat = render(Repeat, 2, 8);
        assert_eq!(repeat.luma[0][11], repeat.luma[0][19]);
        assert_ne!(repeat.truth[0][11], repeat.truth[0][19]);
        let blend = render(Blend, 2, 8);
        assert_eq!(blend.truth[0][9][0], blend.truth[6][3][0]);
        assert_eq!(blend.truth[0][9][1], blend.truth[6][9 + 6 * SIZE][1]);
        assert_eq!(blend.luma, render(Blend, 2, 8).luma);
    }
}
