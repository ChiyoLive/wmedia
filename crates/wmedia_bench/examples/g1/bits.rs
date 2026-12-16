//! Exhaustive, equiprobable inputs. Each pixel encodes two binary planes.
fn triplet(common: bool) -> [Vec<u8>; 3] {
    let mut frames = std::array::from_fn(|_| Vec::new());
    for n in 0u8..16 {
        let [x, a, b, c] = [n & 1, n >> 1 & 1, n >> 2 & 1, n >> 3 & 1];
        let pairs = if common {
            [(x, a), (x, b), (x, c)]
        } else {
            [(x, a), (b, x), (a, b)]
        };
        for (frame, (high, low)) in frames.iter_mut().zip(pairs) {
            frame.push(85 * (high * 2 + low));
        }
    }
    frames
}

fn entropy(frames: &[Vec<u8>; 3], mask: usize) -> f64 {
    let mut counts = [0; 64];
    for i in 0..frames[0].len() {
        let mut key = 0;
        for (j, frame) in frames.iter().enumerate() {
            if mask & (1 << j) != 0 {
                key = 4 * key + usize::from(frame[i] / 85);
            }
        }
        counts[key] += 1;
    }
    counts
        .into_iter()
        .filter(|&n| n > 0)
        .map(|n| {
            let p = f64::from(n) / frames[0].len() as f64;
            -p * p.log2()
        })
        .sum()
}

// Only exact plane equality under this known four-level representation is tested.
fn measure(frames: &[Vec<u8>; 3]) -> ([f64; 7], [usize; 2]) {
    let h = |mask| entropy(frames, mask);
    let mi = |a, b| h(a) + h(b) - h(a | b);
    let mut sources = std::collections::BTreeMap::new();
    for (i, frame) in frames.iter().enumerate() {
        for bit in 0..2 {
            let plane: Vec<_> = frame.iter().map(|&v| ((v / 85) >> bit) & 1).collect();
            *sources.entry(plane).or_insert(0u8) |= 1 << i;
        }
    }
    let count = |n| sources.values().filter(|v| v.count_ones() == n).count();
    (
        [h(1), h(2), h(4), mi(1, 2), mi(1, 4), mi(2, 4), h(7)],
        [count(3), count(2)],
    )
}

pub fn report() {
    println!("fixture,h_a,h_b,h_c,mi_ab,mi_ac,mi_bc,h_abc,common,pair_only");
    for (name, common) in [("common", true), ("pairs", false)] {
        let ([a, b, c, ab, ac, bc, joint], [all, two]) = measure(&triplet(common));
        println!("{name},{a},{b},{c},{ab},{ac},{bc},{joint},{all},{two}");
    }
}

#[test]
fn equal_pairwise_information_distinct_joint_sources() {
    for (common, joint, expected) in [(true, 4., [1, 0]), (false, 3., [0, 3])] {
        let mut pictures = triplet(common);
        pictures.swap(1, 2);
        let (stats, found) = measure(&pictures);
        assert_eq!(stats, [2., 2., 2., 1., 1., 1., joint]);
        assert_eq!(found, expected);
    }
}
