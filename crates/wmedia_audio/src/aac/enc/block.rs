//! Attack detection and window sequences. One frame of lookahead decides
//! whether the current frame has to prepare for short windows.
//!
//! The high-pass filter, energy tracking and grouping follow libxaac
//! `encoder/ixheaace_block_switch.c` and `ixheaace_rom.c`.
use crate::aac::transform::{SHORT, Sequence};

const MIN_ENERGY: f32 = 1e6;

/// Follows the energy of one channel across frames.
#[derive(Clone, Copy, Default)]
pub struct Detector {
    x: f32,
    y: f32,
    average: f32,
    last: f32,
}

/// An attack found in one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Attack {
    /// Index of the short window that contains it.
    pub window: usize,
    /// Its high-pass energy. Decides between channels.
    pub energy: f32,
}

impl Detector {
    /// Inspect the 1024 samples in the second halves of the short windows.
    /// `ratio` is the energy step that counts as an attack.
    pub fn run(&mut self, input: &[f32], ratio: f32) -> Option<Attack> {
        let mut attack: Option<Attack> = None;
        for (window, part) in input.as_chunks::<SHORT>().0.iter().enumerate() {
            let mut energy = 0.;
            for &x in part {
                self.y = 0.7548 * (x - self.x) + 0.5095 * self.y;
                self.x = x;
                energy += self.y * self.y;
            }
            self.average = 0.7 * self.average + 0.3 * self.last;
            self.last = energy;
            if energy > MIN_ENERGY
                && energy > ratio * self.average
                && attack.is_none_or(|a| energy > a.energy)
            {
                attack = Some(Attack { window, energy });
            }
        }
        attack
    }
}

/// The sequence for a frame, given its predecessor and any attacks in it
/// and in the frame after it.
pub fn sequence(previous: Sequence, now: bool, next: bool) -> Sequence {
    let open = matches!(previous, Sequence::Start | Sequence::Short);
    match (now, next) {
        (true, _) => Sequence::Short,
        (false, true) if open => Sequence::Short,
        (false, true) => Sequence::Start,
        (false, false) if open => Sequence::Stop,
        (false, false) => Sequence::Long,
    }
}

/// Sizes of the window groups that share scalefactors. The group with the
/// attack stays short so its noise cannot spread ahead of it.
pub fn groups(attack: Option<usize>) -> &'static [u8] {
    const AT: [&[u8]; 8] = [
        &[1, 3, 3, 1],
        &[1, 1, 3, 3],
        &[2, 1, 3, 2],
        &[3, 1, 3, 1],
        &[3, 1, 1, 3],
        &[3, 2, 1, 2],
        &[3, 3, 1, 1],
        &[3, 3, 1, 1],
    ];
    attack.map_or(&[3, 3, 2], |w| AT[w])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequences_always_connect() {
        use Sequence::*;
        for bits in 0..1u32 << 12 {
            let at = |k: u32| bits >> k & 1 == 1;
            // An attack in the first frame starts from an implicit Start.
            let mut previous = if at(0) { Start } else { Long };
            for k in 0..11 {
                let s = sequence(previous, at(k), at(k + 1));
                let opens = matches!(previous, Start | Short);
                assert_eq!(opens, matches!(s, Short | Stop), "{previous:?} {s:?}");
                assert!(!at(k) || s == Short);
                previous = s;
            }
        }
    }

    #[test]
    fn only_a_sudden_step_is_an_attack() {
        let tone = |n: usize| 3000. * (n as f32 * 0.4).sin();
        let mut d = Detector::default();
        let steady: Vec<f32> = (0..1024).map(tone).collect();
        d.run(&steady, 10.);
        assert_eq!(d.run(&steady, 10.), None);
        let step: Vec<f32> = (0..1024)
            .map(|n| tone(n) * if n < 5 * 128 { 1. } else { 8. })
            .collect();
        assert_eq!(d.run(&step, 10.).unwrap().window, 5);
        assert_eq!(Detector::default().run(&[0.; 1024], 10.), None);
    }

    #[test]
    fn groups_cover_all_windows() {
        for a in (0..8).map(Some).chain([None]) {
            assert_eq!(groups(a).iter().sum::<u8>(), 8);
        }
    }
}
