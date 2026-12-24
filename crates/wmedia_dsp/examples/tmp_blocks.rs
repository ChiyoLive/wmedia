#![allow(unsafe_code)]
use std::hint::black_box;
use wmedia_dsp::h264::BlockFns;
fn cycles(mut f: impl FnMut()) -> u64 {
    let mut best = u64::MAX;
    for _ in 0..200 {
        let s = unsafe { core::arch::x86_64::_rdtsc() };
        for _ in 0..100 {
            f();
        }
        best = best.min(unsafe { core::arch::x86_64::_rdtsc() } - s);
    }
    best / 100
}
fn main() {
    let k = BlockFns::detect();
    let src: Vec<u8> = (0..64 * 64).map(|i| (i * 7 % 251) as u8).collect();
    let mut dst = vec![0u8; 64 * 64];
    for w in [16usize, 8, 4] {
        print!("luma {w}: ");
        for (dx, dy) in [
            (0, 0),
            (1, 0),
            (2, 0),
            (0, 1),
            (0, 2),
            (1, 1),
            (2, 1),
            (1, 2),
            (2, 2),
        ] {
            print!(
                "{dx}{dy}={} ",
                cycles(|| k.luma(
                    black_box(&mut dst),
                    64,
                    black_box(&src),
                    64,
                    [w, w],
                    black_box([dx, dy])
                ))
            );
        }
        println!();
    }
    for w in [8usize, 4, 2] {
        print!(
            "chroma {w}: {} full {}  ",
            cycles(|| k.chroma(
                black_box(&mut dst),
                64,
                black_box(&src),
                64,
                [w, w],
                black_box([3, 5])
            )),
            cycles(|| k.chroma(
                black_box(&mut dst),
                64,
                black_box(&src),
                64,
                [w, w],
                black_box([0, 0])
            ))
        );
    }
    println!();
    println!(
        "average16 {} combine16 {} scale16 {}",
        cycles(|| k.average(black_box(&mut dst), 64, black_box(&src), 64, [16, 16])),
        cycles(|| k.combine(
            black_box(&mut dst),
            64,
            black_box(&src),
            64,
            [16, 16],
            [20, 44],
            0,
            6
        )),
        cycles(|| k.scale(black_box(&mut dst), 64, [16, 16], 20, 3, 5))
    );
    let b4 = [5i16; 16];
    let b8 = [5i16; 64];
    println!(
        "add4 {} add8 {} flat4 {} flat8 {}",
        cycles(|| k.add_4x4(black_box(&mut dst), 64, black_box(&b4))),
        cycles(|| k.add_8x8(black_box(&mut dst), 64, black_box(&b8))),
        cycles(|| k.add_flat(black_box(&mut dst), 64, 4, black_box(99))),
        cycles(|| k.add_flat(black_box(&mut dst), 64, 8, black_box(99)))
    );
}
