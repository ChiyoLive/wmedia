//! Inverse transforms in one dimension. The same code transforms single
//! coefficients and vectors of them.
#![allow(clippy::too_many_arguments)]

/// One coefficient from each of several transforms.
pub trait Lane: Copy {
    fn zero() -> Self;
    fn plus(self, other: Self) -> Self;
    fn minus(self, other: Self) -> Self;
    /// `self * a`, divided by 2¹⁴ and rounded.
    fn scale(self, a: i32) -> Self;
    /// `self * a + other * b`, divided by 2¹⁴ and rounded.
    fn mix(self, a: i32, other: Self, b: i32) -> Self;
    /// `x * a + y * b + z * c + w * d`, divided by 2¹⁴ and rounded, and the
    /// same with the last two subtracted.
    fn mix_two(x: Self, a: i32, y: Self, b: i32, z: Self, c: i32, w: Self, d: i32) -> [Self; 2];
}

// Only invalid streams have larger numbers. The vectors handle them like this.
#[inline(always)]
fn narrow(v: i32) -> i16 {
    let v = v.wrapping_add(1 << 13) >> 14;
    v.clamp(i16::MIN.into(), i16::MAX.into()) as i16
}

impl Lane for i16 {
    #[inline(always)]
    fn zero() -> Self {
        0
    }
    #[inline(always)]
    fn plus(self, other: Self) -> Self {
        self.wrapping_add(other)
    }
    #[inline(always)]
    fn minus(self, other: Self) -> Self {
        self.wrapping_sub(other)
    }
    #[inline(always)]
    fn scale(self, a: i32) -> Self {
        self.mix(a, 0, 0)
    }
    #[inline(always)]
    fn mix(self, a: i32, other: Self, b: i32) -> Self {
        narrow(i32::from(self) * a + i32::from(other) * b)
    }
    #[inline(always)]
    fn mix_two(x: Self, a: i32, y: Self, b: i32, z: Self, c: i32, w: Self, d: i32) -> [Self; 2] {
        let first = i32::from(x) * a + i32::from(y) * b;
        let second = i32::from(z) * c + i32::from(w) * d;
        [first.wrapping_add(second), first.wrapping_sub(second)].map(narrow)
    }
}

/// For samples of more than eight bits.
impl Lane for i32 {
    #[inline(always)]
    fn zero() -> Self {
        0
    }
    #[inline(always)]
    fn plus(self, other: Self) -> Self {
        self.wrapping_add(other)
    }
    #[inline(always)]
    fn minus(self, other: Self) -> Self {
        self.wrapping_sub(other)
    }
    #[inline(always)]
    fn scale(self, a: i32) -> Self {
        self.mix(a, 0, 0)
    }
    #[inline(always)]
    fn mix(self, a: i32, other: Self, b: i32) -> Self {
        let sum = i64::from(self) * i64::from(a) + i64::from(other) * i64::from(b);
        ((sum + (1 << 13)) >> 14) as i32
    }
    #[inline(always)]
    fn mix_two(x: Self, a: i32, y: Self, b: i32, z: Self, c: i32, w: Self, d: i32) -> [Self; 2] {
        let first = i64::from(x) * i64::from(a) + i64::from(y) * i64::from(b);
        let second = i64::from(z) * i64::from(c) + i64::from(w) * i64::from(d);
        [first + second, first - second].map(|v| ((v + (1 << 13)) >> 14) as i32)
    }
}

// 2¹⁴ · cos(i · π / 64)
pub(crate) const C: [i32; 32] = [
    16384, 16364, 16305, 16207, 16069, 15893, 15679, 15426, 15137, 14811, 14449, 14053, 13623,
    13160, 12665, 12140, 11585, 11003, 10394, 9760, 9102, 8423, 7723, 7005, 6270, 5520, 4756, 3981,
    3196, 2404, 1606, 804,
];

// `a * c - b * s` and `a * s + b * c`. With `HALF` the second input is zero.
#[inline(always)]
fn turn<L: Lane, const HALF: bool>(a: L, b: L, angle: usize) -> [L; 2] {
    let (c, s) = (C[32 - angle], C[angle]);
    match HALF {
        true => [a.scale(c), a.scale(s)],
        false => [a.mix(c, b, -s), a.mix(s, b, c)],
    }
}

// The same, but with `HALF` the first input is zero.
#[inline(always)]
fn turn_late<L: Lane, const HALF: bool>(a: L, b: L, angle: usize) -> [L; 2] {
    let (c, s) = (C[32 - angle], C[angle]);
    match HALF {
        true => [b.scale(-s), b.scale(c)],
        false => [a.mix(c, b, -s), a.mix(s, b, c)],
    }
}

// The same with the first input negated.
#[inline(always)]
fn turn_back<L: Lane>(a: L, b: L, angle: usize) -> [L; 2] {
    let (c, s) = (C[32 - angle], C[angle]);
    [a.mix(-c, b, -s), a.mix(-s, b, c)]
}

// Sum and difference.
#[inline(always)]
fn cross<L: Lane>(a: L, b: L) -> [L; 2] {
    [a.plus(b), a.minus(b)]
}

// Sum and difference, divided by √2.
#[inline(always)]
fn halve<L: Lane>(a: L, b: L) -> [L; 2] {
    [a.mix(C[16], b, C[16]), a.mix(C[16], b, -C[16])]
}

// The last step. The odd part is in reverse order.
#[inline(always)]
fn join<L: Lane, const H: usize, const N: usize>(even: [L; H], odd: [L; H]) -> [L; N] {
    let mut out = [L::zero(); N];
    let mut i = 0;
    while i < H {
        out[i] = even[i].plus(odd[H - 1 - i]);
        out[N - 1 - i] = even[i].minus(odd[H - 1 - i]);
        i += 1;
    }
    out
}

/// With `HALF`, the second half of the input is zero.
#[inline(always)]
pub(crate) fn dct4<L: Lane, const HALF: bool>(x: [L; 4]) -> [L; 4] {
    let [a, b] = match HALF {
        true => [x[0].scale(C[16]); 2],
        false => halve(x[0], x[2]),
    };
    let odd = turn::<L, HALF>(x[1], x[3], 8);
    join([a, b], odd)
}

#[inline(always)]
pub(crate) fn dct8<L: Lane, const HALF: bool>(x: [L; 8]) -> [L; 8] {
    let even = dct4::<L, HALF>([x[0], x[2], x[4], x[6]]);
    let [a, d] = turn::<L, HALF>(x[1], x[7], 4);
    let [b, c] = turn_late::<L, HALF>(x[5], x[3], 20);
    let [a, b] = cross(a, b);
    let [d, c] = cross(d, c);
    let [c, b] = halve(c, b);
    join(even, [a, b, c, d])
}

#[inline(always)]
pub(crate) fn dct16<L: Lane, const HALF: bool>(x: [L; 16]) -> [L; 16] {
    let even = dct8::<L, HALF>(std::array::from_fn(|i| x[2 * i]));
    let [a, h] = turn::<L, HALF>(x[1], x[15], 2);
    let [b, g] = turn_late::<L, HALF>(x[9], x[7], 18);
    let [c, f] = turn::<L, HALF>(x[5], x[11], 10);
    let [d, e] = turn_late::<L, HALF>(x[13], x[3], 26);

    let [a, b] = cross(a, b);
    let [d, c] = cross(d, c);
    let [e, f] = cross(e, f);
    let [h, g] = cross(h, g);

    let [b, g] = turn::<L, false>(g, b, 8);
    let [c, f] = turn_back(c, f, 8);

    let [a, d] = cross(a, d);
    let [b, c] = cross(b, c);
    let [h, e] = cross(h, e);
    let [g, f] = cross(g, f);

    let [f, c] = halve(f, c);
    let [e, d] = halve(e, d);
    join(even, [a, b, c, d, e, f, g, h])
}

#[inline(always)]
pub(crate) fn dct32<L: Lane, const HALF: bool>(x: [L; 32]) -> [L; 32] {
    let even = dct16::<L, HALF>(std::array::from_fn(|i| x[2 * i]));
    let mut o = [L::zero(); 16];
    // Each value and the one opposite to it.
    macro_rules! pairs {
        ($($i:literal => $f:expr),*) => {
            $([o[$i], o[15 - $i]] = $f;)*
        };
    }
    pairs!(
        0 => turn::<L, HALF>(x[1], x[31], 1),
        1 => turn_late::<L, HALF>(x[17], x[15], 17),
        2 => turn::<L, HALF>(x[9], x[23], 9),
        3 => turn_late::<L, HALF>(x[25], x[7], 25),
        4 => turn::<L, HALF>(x[5], x[27], 5),
        5 => turn_late::<L, HALF>(x[21], x[11], 21),
        6 => turn::<L, HALF>(x[13], x[19], 13),
        7 => turn_late::<L, HALF>(x[29], x[3], 29)
    );
    macro_rules! crosses {
        ($($a:literal $b:literal),*) => {
            $([o[$a], o[$b]] = cross(o[$a], o[$b]);)*
        };
    }
    crosses!(0 1, 3 2, 4 5, 7 6, 8 9, 11 10, 12 13, 15 14);
    pairs!(
        1 => turn::<L, false>(o[14], o[1], 4),
        2 => turn_back(o[2], o[13], 4),
        5 => turn::<L, false>(o[10], o[5], 20),
        6 => turn_back(o[6], o[9], 20)
    );
    crosses!(0 3, 1 2, 7 4, 6 5, 8 11, 9 10, 15 12, 14 13);
    pairs!(
        2 => turn::<L, false>(o[13], o[2], 8),
        3 => turn::<L, false>(o[12], o[3], 8),
        4 => turn_back(o[4], o[11], 8),
        5 => turn_back(o[5], o[10], 8)
    );
    crosses!(0 7, 1 6, 2 5, 3 4, 15 8, 14 9, 13 10, 12 11);
    for i in 4..8 {
        [o[15 - i], o[i]] = halve(o[15 - i], o[i]);
    }
    join(even, o)
}

#[inline(always)]
pub(crate) fn sine4<L: Lane>([a, b, c, d]: [L; 4]) -> [L; 4] {
    // 2¹⁴ · 2√2 / 3 · sin(i · π / 9)
    const S: [i32; 5] = [0, 5283, 9929, 13377, 15212];
    let [first, _] = L::mix_two(a, S[1], c, S[4], d, S[2], b, S[3]);
    let [second, _] = L::mix_two(a, S[2], c, -S[1], d, -S[4], b, S[3]);
    let [last, _] = L::mix_two(a, S[4], c, S[4] - S[1], d, S[2] - S[4], b, -S[3]);
    [first, second, a.minus(c).plus(d).scale(S[3]), last]
}

#[inline(always)]
fn negate<L: Lane>(x: L) -> L {
    L::zero().minus(x)
}

#[inline(always)]
pub(crate) fn sine8<L: Lane>(x: [L; 8]) -> [L; 8] {
    let [a, b, c, d, e, f, g, h] = [x[7], x[0], x[5], x[2], x[3], x[4], x[1], x[6]];
    let two = L::mix_two;
    let ([a, e], [b, f]) = (
        two(a, C[2], b, C[30], e, C[18], f, C[14]),
        two(a, C[30], b, -C[2], e, C[14], f, -C[18]),
    );
    let ([c, g], [d, h]) = (
        two(c, C[10], d, C[22], g, C[26], h, C[6]),
        two(c, C[22], d, -C[10], g, C[6], h, -C[26]),
    );
    let ([a, c], [b, d]) = (cross(a, c), cross(b, d));
    let ([e, g], [f, h]) = (
        two(e, C[8], f, C[24], g, -C[24], h, C[8]),
        two(e, C[24], f, -C[8], g, C[8], h, C[24]),
    );
    let ([c, d], [g, h]) = (halve(c, d), halve(g, h));
    [a, negate(e), g, negate(c), d, negate(h), f, negate(b)]
}

#[inline(always)]
pub(crate) fn sine16<L: Lane>(x: [L; 16]) -> [L; 16] {
    let two = L::mix_two;
    let mut v = [L::zero(); 16];
    for i in 0..4 {
        let [a, b] = [x[15 - 2 * i], x[2 * i]];
        let [c, d] = [x[7 - 2 * i], x[8 + 2 * i]];
        // The angles of both pairs differ by a quarter.
        let (p, q) = (1 + 4 * i, 17 + 4 * i);
        [v[2 * i], v[2 * i + 8]] = two(a, C[p], b, C[32 - p], c, C[q], d, C[32 - q]);
        [v[2 * i + 1], v[2 * i + 9]] = two(a, C[32 - p], b, -C[p], c, C[32 - q], d, -C[q]);
    }
    let [a, b, c, d, e, f, g, h, i, j, k, l, m, n, o, p] = v;

    let ([a, e], [b, f]) = (cross(a, e), cross(b, f));
    let ([c, g], [d, h]) = (cross(c, g), cross(d, h));
    let ([i, m], [j, n]) = (
        two(i, C[4], j, C[28], m, -C[28], n, C[4]),
        two(i, C[28], j, -C[4], m, C[4], n, C[28]),
    );
    let ([k, o], [l, p]) = (
        two(k, C[20], l, C[12], o, -C[12], p, C[20]),
        two(k, C[12], l, -C[20], o, C[20], p, C[12]),
    );

    let ([a, c], [b, d]) = (cross(a, c), cross(b, d));
    let ([e, g], [f, h]) = (
        two(e, C[8], f, C[24], g, -C[24], h, C[8]),
        two(e, C[24], f, -C[8], g, C[8], h, C[24]),
    );
    let ([i, k], [j, l]) = (cross(i, k), cross(j, l));
    let ([m, o], [n, p]) = (
        two(m, C[8], n, C[24], o, -C[24], p, C[8]),
        two(m, C[24], n, -C[8], o, C[8], p, C[24]),
    );

    let q = C[16];
    let [c, d] = [c.mix(-q, d, -q), c.mix(q, d, -q)];
    let [g, h] = [g.mix(q, h, q), g.mix(-q, h, q)];
    let [k, l] = [k.mix(q, l, q), k.mix(-q, l, q)];
    let [o, p] = [o.mix(-q, p, -q), o.mix(q, p, -q)];
    [
        a,
        negate(i),
        m,
        negate(e),
        g,
        o,
        k,
        c,
        d,
        l,
        p,
        h,
        f,
        negate(n),
        j,
        negate(b),
    ]
}
