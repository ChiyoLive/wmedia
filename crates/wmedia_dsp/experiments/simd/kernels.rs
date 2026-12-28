//! Interleaved trials in one executable, deterministic differential checks first.
use std::{hint::black_box as hide, time::Instant};
use wmedia_dsp::experiment::Backend;

fn signals(n: usize) -> Vec<f32> {
    let mut x = 0x6359abcd_u32;
    (0..n)
        .map(|i| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            match i % 23 {
                0 => 0.,
                1 => -0.,
                _ => x as i32 as f32 / 2147483648.,
            }
        })
        .collect()
}

fn verify(backends: &[Backend]) {
    let data = signals(8192);
    let bytes: Vec<_> = data.iter().map(|x| (x * 127.) as i8 as u8).collect();
    for n in (0..=130).chain([640, 960, 961, 1920]) {
        let a = &bytes[3..3 + n];
        let b = &bytes[211..211 + n];
        let mut expected = vec![0x42; 2 * n + 9];
        assert!(Backend::scalar().pack(a, b, &mut expected[1..2 * n + 1]));
        for &backend in backends {
            let mut uv = vec![0x42; 2 * n + 9];
            assert!(backend.pack(a, b, &mut uv[1..2 * n + 1]));
            assert_eq!(uv, expected);
            assert!(!backend.pack(a, b, &mut uv[..2 * n + 1]));
            assert_eq!(uv, expected);
            let mut u = vec![77; n + 4];
            let mut v = vec![88; n + 5];
            assert!(backend.split(&uv[1..1 + 2 * n], &mut u[1..1 + n], &mut v[2..2 + n]));
            assert_eq!(&u[1..1 + n], a);
            assert_eq!(&v[2..2 + n], b);
            u[1..1 + n].fill(77);
            v[2..2 + n].fill(88);
            assert_eq!(u, vec![77; n + 4]);
            assert_eq!(v, vec![88; n + 5]);
        }
    }
    for n in (8..=512).step_by(8) {
        let x = &data[1..1 + 2 * n];
        let w = data[1111..1111 + 2 * n].as_chunks::<2>().0;
        let run = |b: Backend| {
            let mut r = vec![17.; n + 2];
            let mut j = r.clone();
            let mut out = vec![19.; 2 * n + 2];
            b.pre(x, w, &mut r[1..1 + n], &mut j[1..1 + n]);
            b.post(&r[1..1 + n], &j[1..1 + n], w, &mut out[1..1 + 2 * n]);
            r.into_iter()
                .chain(j)
                .chain(out)
                .map(f32::to_bits)
                .collect::<Vec<_>>()
        };
        let expected = run(Backend::scalar());
        for &b in backends {
            assert_eq!(run(b), expected, "DCT {n}");
        }
    }
    for n in [0usize, 1, 7, 40, 80, 120, 240, 332, 988, 1000] {
        for k in (0..=67).chain([155, 244]) {
            let run = |b: Backend| {
                let mut out = vec![17.; k + 2];
                b.corr(
                    &data[1..n + 1],
                    &data[3..3 + (n + k).saturating_sub(1)],
                    &mut out[1..1 + k],
                );
                out.into_iter().map(f32::to_bits).collect::<Vec<_>>()
            };
            let expected = run(Backend::scalar());
            for &b in backends {
                assert_eq!(run(b), expected, "pitch {n}x{k}");
            }
        }
    }
}

fn trial(name: &str, mut call: impl FnMut(Backend)) {
    let choices = [
        ("scalar", Backend::scalar()),
        ("hand", Backend::hand()),
        ("library", Backend::library()),
        ("direct", Backend::direct()),
    ];
    let mut measure = |b, count| {
        let start = Instant::now();
        for _ in 0..count {
            call(hide(b));
        }
        start.elapsed().as_nanos() as f64 / count as f64
    };
    let counts = choices.map(|(_, b)| {
        measure(b, 100);
        let ns = measure(b, 1000);
        (5_000_000. / ns).clamp(100., 2_000_000.) as usize
    });
    // Balanced positions and all directed adjacencies once per four rounds.
    for r in 0..20 {
        for i in [0, 1, 3, 2] {
            let k = (r + i) % 4;
            let (label, b) = choices[k];
            println!("{name},{r},{label},{}", measure(b, counts[k]));
        }
    }
}

fn main() {
    verify(&[Backend::hand(), Backend::library(), Backend::direct()]);
    eprintln!("Kernel checks passed on {}", std::env::consts::ARCH);
    let data = signals(8192);
    for n in [32, 640, 960, 961] {
        let bytes: Vec<_> = (0..n * 2 + 4).map(|i| (i * 79) as u8).collect();
        let shift = usize::from(n % 2 == 1);
        let src = &bytes[shift..shift + n * 2];
        let (a, b) = src.split_at(n);
        let mut dst = vec![0; 2 * n + shift];
        trial(&format!("pack{n}"), |k| {
            assert!(k.pack(hide(a), hide(b), hide(&mut dst[shift..])))
        });
        let (u, v) = dst[shift..].split_at_mut(n);
        trial(&format!("split{n}"), |k| {
            assert!(k.split(hide(src), hide(u), hide(v)))
        });
    }
    for n in [64, 512] {
        let mut x = data[..2 * n].to_vec();
        let w = data[1024..1024 + 2 * n].as_chunks::<2>().0;
        let mut r = vec![0.; n];
        let mut j = r.clone();
        trial(&format!("pre{n}"), |k| {
            k.pre(hide(&x), hide(w), hide(&mut r), hide(&mut j))
        });
        trial(&format!("post{n}"), |k| {
            k.post(hide(&r), hide(&j), hide(w), hide(&mut x))
        });
    }
    for (n, lags) in [
        (40, 65),
        (80, 22),
        (120, 244),
        (240, 244),
        (988, 5),
        (332, 155),
        (1000, 25),
    ] {
        let mut out = vec![0.; lags];
        let y = &data[..n + lags - 1];
        let x = &y[lags - 1..];
        trial(&format!("pitch{n}x{lags}"), |k| {
            k.corr(hide(x), hide(y), hide(&mut out))
        });
    }
}
