//! The order of the coefficients and what the contexts of their tokens
//! depend on.
use super::tables::*;

/// A position in raster order and the two before it that its context depends
/// on.
#[derive(Clone, Copy)]
pub(super) struct Step {
    pub at: u16,
    pub near: [u16; 2],
}

/// Which neighbors count where a coefficient has both.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Near {
    Both,
    Above,
    Left,
}

const fn steps<const N: usize>(order: &[u16; N], near: Near) -> [Step; N] {
    let width = N.isqrt() as u16;
    let mut steps = [Step {
        at: 0,
        near: [0; 2],
    }; N];
    let mut i = 1;
    while i < N {
        let at = order[i];
        let (row, column) = (at / width, at % width);
        let above = at.saturating_sub(width);
        let left = at - 1;
        let near = match near {
            _ if column == 0 => [above; 2],
            _ if row == 0 => [left; 2],
            Near::Both => [above, left],
            Near::Above => [above; 2],
            Near::Left => [left; 2],
        };
        steps[i] = Step { at, near };
        i += 1;
    }
    steps
}

/// By the size of the transform and its kind, which is 1 with sines in the
/// columns, 2 with sines in the rows and 3 with both.
pub(super) fn scan(size: usize, kind: usize) -> &'static [Step] {
    macro_rules! all {
        ($default:ident, $row:ident, $column:ident) => {{
            static DEFAULT: [Step; $default.len()] = steps(&$default, Near::Both);
            static ROW: [Step; $row.len()] = steps(&$row, Near::Left);
            static COLUMN: [Step; $column.len()] = steps(&$column, Near::Above);
            match kind {
                1 => &ROW,
                2 => &COLUMN,
                _ => &DEFAULT,
            }
        }};
    }
    static LARGEST: [Step; 1024] = steps(&DEFAULT_32, Near::Both);
    match size {
        0 => all!(DEFAULT_4, ROW_4, COLUMN_4),
        1 => all!(DEFAULT_8, ROW_8, COLUMN_8),
        2 => all!(DEFAULT_16, ROW_16, COLUMN_16),
        _ => &LARGEST,
    }
}

#[test]
fn neighbors_come_first() {
    for size in 0..4 {
        for kind in 0..4 {
            let steps = scan(size, kind);
            let mut seen = vec![false; steps.len()];
            seen[0] = true;
            for step in &steps[1..] {
                assert!(step.near.iter().all(|&n| seen[usize::from(n)]));
                assert!(!std::mem::replace(&mut seen[usize::from(step.at)], true));
            }
        }
    }
}
