//! Operations for the encoder's existing lane schedule. Names match call
//! sites in motion/avx2.rs so the experiment reuses the algorithm verbatim.
//! No architecture intrinsics here. Both executable builds target their host.
#![allow(non_camel_case_types, clippy::too_many_arguments)]
use fearless_simd::{prelude::*, *};

#[cfg(target_arch = "x86_64")]
type Cpu = fearless_simd::x86::Avx2;
#[cfg(target_arch = "aarch64")]
type Cpu = fearless_simd::aarch64::Neon;

type V = u8x16<Cpu>;
type W = u8x32<Cpu>;
pub(super) type __m128i = V;
pub(super) type __m256i = W;

#[inline(always)]
fn cpu() -> Cpu {
    const TOKEN: Cpu = match Level::baseline() {
        #[cfg(target_arch = "x86_64")]
        Level::Avx2(t) => t,
        #[cfg(target_arch = "aarch64")]
        Level::Neon(t) => t,
        _ => panic!("compile both executables with x86-64-v3 or NEON"),
    };
    TOKEN
}

// Keep the original unaligned load/store contracts. Every byte pattern is
// valid and the library guarantees the layout of the corresponding array.
#[inline(always)]
pub(super) unsafe fn _mm_loadu_si128(p: *const V) -> V {
    // SAFETY: Caller provides 16 readable bytes.
    unsafe { p.read_unaligned() }
}
#[inline(always)]
pub(super) unsafe fn _mm256_loadu_si256(p: *const W) -> W {
    // SAFETY: Caller provides 32 readable bytes.
    unsafe { p.read_unaligned() }
}
#[inline(always)]
pub(super) unsafe fn _mm_loadl_epi64(p: *const V) -> V {
    // SAFETY: Caller provides eight readable bytes.
    _mm_cvtsi64_si128(unsafe { p.cast::<i64>().read_unaligned() })
}
#[inline(always)]
pub(super) unsafe fn _mm_storel_epi64(p: *mut V, a: V) {
    // SAFETY: Caller provides eight writable bytes.
    unsafe { p.cast::<i64>().write_unaligned(_mm_cvtsi128_si64(a)) }
}
#[inline(always)]
pub(super) unsafe fn _mm_storeu_si128(p: *mut V, a: V) {
    // SAFETY: Caller provides 16 writable bytes.
    unsafe { p.write_unaligned(a) }
}

macro_rules! ops {
    ($($name:ident $(<$n:ident>)? ($($arg:ident:$ty:ty),*) -> $out:ty { $($body:tt)* })*) => {
        $(#[inline(always)]
        pub(super) fn $name $(<const $n:usize>)? ($($arg:$ty),*) -> $out { $($body)* })*
    }
}

macro_rules! common {
    ($v:ty,$i8:ident,$i16:ident,$i32:ident,$i64:ident,$u16:ident,$u32:ident;
    $zero:ident,$set8:ident,$set16:ident,$set32:ident,
    $and:ident,$xor:ident,$abs:ident,$add16:ident,$add32:ident,$add64:ident,
    $sub16:ident,$max:ident,$min:ident,$mul:ident,$dot:ident,$gt:ident,
    $avg8:ident,$avg16:ident,$blend:ident,$shl16:ident,$shl32:ident,
    $shr16:ident,$shr32:ident,$sar16:ident,$shuffle:ident) => {
        ops! {
            $zero()->$v { <$v>::splat(cpu(),0) }
            $set8(a:i8)->$v { $i8::splat(cpu(),a).to_bytes() }
            $set16(a:i16)->$v { $i16::splat(cpu(),a).to_bytes() }
            $set32(a:i32)->$v { $i32::splat(cpu(),a).to_bytes() }
            $and(a:$v,b:$v)->$v {a & b}
            $xor(a:$v,b:$v)->$v {a ^ b}
            $abs(a:$v)->$v { $i16::from_bytes(a).abs().to_bytes() }
            $add16(a:$v,b:$v)->$v { ($i16::from_bytes(a)+$i16::from_bytes(b)).to_bytes() }
            $add32(a:$v,b:$v)->$v { ($i32::from_bytes(a)+$i32::from_bytes(b)).to_bytes() }
            $add64(a:$v,b:$v)->$v { ($i64::from_bytes(a)+$i64::from_bytes(b)).to_bytes() }
            $sub16(a:$v,b:$v)->$v { ($i16::from_bytes(a)-$i16::from_bytes(b)).to_bytes() }
            $max(a:$v,b:$v)->$v { $i16::from_bytes(a).max($i16::from_bytes(b)).to_bytes() }
            $min(a:$v,b:$v)->$v { $i16::from_bytes(a).min($i16::from_bytes(b)).to_bytes() }
            $mul(a:$v,b:$v)->$v { ($i16::from_bytes(a)*$i16::from_bytes(b)).to_bytes() }
            $dot(a:$v,b:$v)->$v { $i16::from_bytes(a).pairwise_dot_product($i16::from_bytes(b)).to_bytes() }
            $gt(a:$v,b:$v)->$v { $i16::from_bytes(a).simd_gt($i16::from_bytes(b)).select($i16::splat(cpu(),-1),$i16::splat(cpu(),0)).to_bytes() }
            $avg8(a:$v,b:$v)->$v { (a|b)-((a^b)>>1u32) }
            $avg16(a:$v,b:$v)->$v { ($u16::from_bytes(a|b)-($u16::from_bytes(a^b)>>1u32)).to_bytes() }
            $blend(a:$v,b:$v,m:$v)->$v { m.simd_ge(128).select(b,a) }
            $shl16<N>(a:$v)->$v { ($i16::from_bytes(a)<<(N as u32)).to_bytes() }
            $shl32<N>(a:$v)->$v { ($i32::from_bytes(a)<<(N as u32)).to_bytes() }
            $shr16<N>(a:$v)->$v { ($u16::from_bytes(a)>>(N as u32)).to_bytes() }
            $shr32<N>(a:$v)->$v { ($u32::from_bytes(a)>>(N as u32)).to_bytes() }
            $sar16<N>(a:$v)->$v { ($i16::from_bytes(a)>>(N as u32)).to_bytes() }
            $shuffle(a:$v,b:$v)->$v {a.swizzle_dyn_within_blocks(b & 0x8f)}
        }
    }
}
common!(V,i8x16,i16x8,i32x4,i64x2,u16x8,u32x4;
    _mm_setzero_si128,_mm_set1_epi8,_mm_set1_epi16,_mm_set1_epi32,
    _mm_and_si128,_mm_xor_si128,_mm_abs_epi16,_mm_add_epi16,_mm_add_epi32,_mm_add_epi64,
    _mm_sub_epi16,_mm_max_epi16,_mm_min_epi16,_mm_mullo_epi16,_mm_madd_epi16,_mm_cmpgt_epi16,
    _mm_avg_epu8,_mm_avg_epu16,_mm_blendv_epi8,_mm_slli_epi16,_mm_slli_epi32,
    _mm_srli_epi16,_mm_srli_epi32,_mm_srai_epi16,_mm_shuffle_epi8);
common!(W,i8x32,i16x16,i32x8,i64x4,u16x16,u32x8;
    _mm256_setzero_si256,_mm256_set1_epi8,_mm256_set1_epi16,_mm256_set1_epi32,
    _mm256_and_si256,_mm256_xor_si256,_mm256_abs_epi16,_mm256_add_epi16,_mm256_add_epi32,_mm256_add_epi64,
    _mm256_sub_epi16,_mm256_max_epi16,_mm256_min_epi16,_mm256_mullo_epi16,_mm256_madd_epi16,_mm256_cmpgt_epi16,
    _mm256_avg_epu8,_mm256_avg_epu16,_mm256_blendv_epi8,_mm256_slli_epi16,_mm256_slli_epi32,
    _mm256_srli_epi16,_mm256_srli_epi32,_mm256_srai_epi16,_mm256_shuffle_epi8);

ops! {
    _mm_set_epi64x(b:i64,a:i64)->V {i64x2::simd_from(cpu(),[a,b]).to_bytes()}
    _mm_set1_epi64x(a:i64)->V {i64x2::splat(cpu(),a).to_bytes()}
    _mm_cvtsi32_si128(a:i32)->V {i32x4::simd_from(cpu(),[a,0,0,0]).to_bytes()}
    _mm_cvtsi64_si128(a:i64)->V {_mm_set_epi64x(0,a)}
    _mm_cvtsi128_si32(a:V)->i32 {i32x4::from_bytes(a)[0]}
    _mm_cvtsi128_si64(a:V)->i64 {i64x2::from_bytes(a)[0]}
    _mm_extract_epi32<N>(a:V)->i32 {i32x4::from_bytes(a)[N]}
    _mm_extract_epi64<N>(a:V)->i64 {i64x2::from_bytes(a)[N]}
    _mm256_extract_epi16<N>(a:W)->i32 {u16x16::from_bytes(a)[N] as i32}
    _mm256_extract_epi32<N>(a:W)->i32 {i32x8::from_bytes(a)[N]}
    _mm256_set_m128i(b:V,a:V)->W {a.combine(b)}
    _mm256_broadcastsi128_si256(a:V)->W {a.combine(a)}
    _mm256_castsi256_si128(a:W)->V {a.split().0}
    _mm256_extracti128_si256<N>(a:W)->V {if N==0 {a.split().0} else {a.split().1}}
    _mm256_inserti128_si256<N>(a:W,b:V)->W {if N==0 {b.combine(a.split().1)} else {a.split().0.combine(b)}}
    _mm_srli_epi64<N>(a:V)->V {(u64x2::from_bytes(a)>>(N as u32)).to_bytes()}
    _mm256_slli_epi64<N>(a:W)->W {(u64x4::from_bytes(a)<<(N as u32)).to_bytes()}
    _mm256_srai_epi32<N>(a:W)->W {(i32x8::from_bytes(a)>>(N as u32)).to_bytes()}
    _mm256_srl_epi16(a:W,n:V)->W {(u16x16::from_bytes(a)>>(n[0] as u32)).to_bytes()}
    _mm_sub_epi8(a:V,b:V)->V {a-b}
    _mm256_add_epi8(a:W,b:W)->W {a+b}
    _mm256_sub_epi32(a:W,b:W)->W {(i32x8::from_bytes(a)-i32x8::from_bytes(b)).to_bytes()}
    _mm256_min_epu16(a:W,b:W)->W {u16x16::from_bytes(a).min(u16x16::from_bytes(b)).to_bytes()}
    _mm256_subs_epu16(a:W,b:W)->W {u16x16::from_bytes(a).saturating_sub(u16x16::from_bytes(b)).to_bytes()}
    _mm256_adds_epu8(a:W,b:W)->W {a.saturating_add(b)}
    _mm256_subs_epu8(a:W,b:W)->W {a.saturating_sub(b)}
    _mm256_or_si256(a:W,b:W)->W {a|b}
    _mm256_andnot_si256(a:W,b:W)->W {!a&b}
    _mm256_testz_si256(a:W,b:W)->i32 {i32::from((a&b).reduce_max()==0)}
    _mm256_movemask_epi8(a:W)->i32 {a.simd_ge(128).to_bitmask() as i32}
    _mm_cmpgt_epi8(a:V,b:V)->V {i8x16::from_bytes(a).simd_gt(i8x16::from_bytes(b)).select(V::splat(cpu(),255),V::splat(cpu(),0))}
    _mm256_cmpeq_epi16(a:W,b:W)->W {i16x16::from_bytes(a).simd_eq(i16x16::from_bytes(b)).select(i16x16::splat(cpu(),-1),i16x16::splat(cpu(),0)).to_bytes()}
    _mm256_sign_epi16(a:W,b:W)->W {
        let v=i16x16::from_bytes(a);
        let sign=i16x16::from_bytes(b);
        sign.simd_lt(0).select(-v,sign.simd_gt(0).select(v,i16x16::splat(cpu(),0))).to_bytes()
    }
}

// Half-local shuffles preserve the block layout used by SATD and deblocking.
macro_rules! pair {
    ($wide:ident,$small:ident) => {
        #[inline(always)]
        pub(super) fn $wide(a: W, b: W) -> W {
            let (x, y) = a.split();
            let (p, q) = b.split();
            $small(x, p).combine($small(y, q))
        }
    };
}
macro_rules! zip {
    ($low:ident,$high:ident,$t:ident) => {
        ops! {
            $low(a:V,b:V)->V { $t::from_bytes(a).zip_low($t::from_bytes(b)).to_bytes() }
            $high(a:V,b:V)->V { $t::from_bytes(a).zip_high($t::from_bytes(b)).to_bytes() }
        }
    };
}
zip!(_mm_unpacklo_epi8, _mm_unpackhi_epi8, u8x16);
zip!(_mm_unpacklo_epi16, _mm_unpackhi_epi16, u16x8);
zip!(_mm_unpacklo_epi32, _mm_unpackhi_epi32, u32x4);
zip!(_mm_unpacklo_epi64, _mm_unpackhi_epi64, u64x2);
pair!(_mm256_unpacklo_epi16, _mm_unpacklo_epi16);
pair!(_mm256_unpackhi_epi16, _mm_unpackhi_epi16);
pair!(_mm256_unpacklo_epi32, _mm_unpacklo_epi32);
pair!(_mm256_unpackhi_epi32, _mm_unpackhi_epi32);
pair!(_mm256_unpacklo_epi64, _mm_unpacklo_epi64);
pair!(_mm256_unpackhi_epi64, _mm_unpackhi_epi64);
pair!(_mm256_packus_epi16, _mm_packus_epi16);
pair!(_mm256_packs_epi32, _mm_packs_epi32);
pair!(_mm256_hadd_epi16, _mm_hadd_epi16);
pair!(_mm256_hadd_epi32, hadd32);

ops! {
    _mm_cvtepu8_epi16(a:V)->V {a.widen().0.to_bytes()}
    _mm_cvtepi8_epi16(a:V)->V {i8x16::from_bytes(a).widen().0.to_bytes()}
    _mm256_cvtepu8_epi16(a:V)->W {let (x,y)=a.widen(); x.combine(y).to_bytes()}
    _mm256_cvtepi8_epi16(a:V)->W {let (x,y)=i8x16::from_bytes(a).widen(); x.combine(y).to_bytes()}
    _mm256_cvtepu8_epi32(a:V)->W {let (x,y)=a.widen().0.widen(); x.combine(y).to_bytes()}
    _mm256_cvtepi16_epi32(a:V)->W {let (x,y)=i16x8::from_bytes(a).widen(); x.combine(y).to_bytes()}
    _mm_packus_epi16(a:V,b:V)->V {
        let positive=|v| u16x8::from_bytes(i16x8::from_bytes(v).max(0).to_bytes());
        positive(a).saturating_narrow(positive(b))
    }
    _mm_packs_epi32(a:V,b:V)->V {i32x4::from_bytes(a).saturating_narrow(i32x4::from_bytes(b)).to_bytes()}
    _mm_hadd_epi16(a:V,b:V)->V {let (x,y)=i16x8::from_bytes(a).deinterleave(i16x8::from_bytes(b)); (x+y).to_bytes()}
    _mm_hsub_epi16(a:V,b:V)->V {let (x,y)=i16x8::from_bytes(a).deinterleave(i16x8::from_bytes(b)); (x-y).to_bytes()}
    hadd32(a:V,b:V)->V {let (x,y)=i32x4::from_bytes(a).deinterleave(i32x4::from_bytes(b)); (x+y).to_bytes()}
    _mm256_mulhi_epi16(a:W,b:W)->W {
        let (x,y)=i16x16::from_bytes(a).widening_mul(i16x16::from_bytes(b));
        (x>>16u32).narrow(y>>16u32).to_bytes()
    }
    _mm256_mulhi_epu16(a:W,b:W)->W {
        let (x,y)=u16x16::from_bytes(a).widening_mul(u16x16::from_bytes(b));
        (x>>16u32).narrow(y>>16u32).to_bytes()
    }
    _mm_maddubs_epi16(a:V,b:V)->V {
        let x=i16x16::from_bytes(_mm256_cvtepu8_epi16(a));
        let y=i16x16::from_bytes(_mm256_cvtepi8_epi16(b));
        let (l,h)=x.pairwise_dot_product(y).split();
        l.saturating_narrow(h).to_bytes()
    }
    _mm256_maddubs_epi16(a:W,b:W)->W {
        let (x,y)=a.widen();
        let (p,q)=i8x32::from_bytes(b).widen();
        i16x16::from_bytes(x.to_bytes()).pairwise_dot_product(p)
            .saturating_narrow(i16x16::from_bytes(y.to_bytes()).pairwise_dot_product(q)).to_bytes()
    }
    _mm_sad_epu8(a:V,b:V)->V {
        let diff=a.max(b)-a.min(b);
        diff.pairwise_widening_add().pairwise_widening_add().pairwise_widening_add().to_bytes()
    }
    _mm256_sad_epu8(a:W,b:W)->W {
        let diff=a.max(b)-a.min(b);
        diff.pairwise_widening_add().pairwise_widening_add().pairwise_widening_add().to_bytes()
    }
    _mm256_cvtepi32_pd(a:V)->f64x4<Cpu> {
        let x=i32x4::from_bytes(a);
        f64x4::from_fn(cpu(),|i|x[i] as f64)
    }
    _mm256_sqrt_pd(a:f64x4<Cpu>)->f64x4<Cpu> {a.sqrt()}
    _mm256_cvttpd_epi32(a:f64x4<Cpu>)->V {i32x4::from_fn(cpu(),|i|a[i] as i32).to_bytes()}
    _mm_alignr_epi8<N>(a:V,b:V)->V { V::from_fn(cpu(),|i| if i+N<16 {b[i+N]} else {a[i+N-16]}) }
    _mm_srli_si128<N>(a:V)->V { _mm_alignr_epi8::<N>(_mm_setzero_si128(),a) }
    _mm_slli_si128<N>(a:V)->V { V::from_fn(cpu(),|i|if i>=N {a[i-N]} else {0}) }
    _mm256_srli_si256<N>(a:W)->W { let (x,y)=a.split(); _mm_srli_si128::<N>(x).combine(_mm_srli_si128::<N>(y)) }
    _mm256_slli_si256<N>(a:W)->W { let (x,y)=a.split(); _mm_slli_si128::<N>(x).combine(_mm_slli_si128::<N>(y)) }
    _mm_shuffle_epi32<N>(a:V)->V { let v=u32x4::from_bytes(a); u32x4::from_fn(cpu(),|i|v[(N>>(2*i))&3]).to_bytes() }
    _mm256_shuffle_epi32<N>(a:W)->W { let (x,y)=a.split(); _mm_shuffle_epi32::<N>(x).combine(_mm_shuffle_epi32::<N>(y)) }
    _mm256_shufflehi_epi16<N>(a:W)->W {
        let v=u16x16::from_bytes(a);
        u16x16::from_fn(cpu(),|i|v[if i&4==0 {i} else {i/4*4+((N>>(2*(i%4)))&3)}]).to_bytes()
    }
    _mm256_shufflelo_epi16<N>(a:W)->W {
        let v=u16x16::from_bytes(a);
        u16x16::from_fn(cpu(),|i|v[if i&4!=0 {i} else {i/4*4+((N>>(2*(i%4)))&3)}]).to_bytes()
    }
    _mm256_permute4x64_epi64<N>(a:W)->W { let v=u64x4::from_bytes(a); u64x4::from_fn(cpu(),|i|v[(N>>(2*i))&3]).to_bytes() }
    _mm256_permute2x128_si256<N>(a:W,b:W)->W {
        let halves=[a.split().0,a.split().1,b.split().0,b.split().1];
        halves[N&3].combine(halves[(N>>4)&3])
    }
    _mm256_permutevar8x32_epi32(a:W,b:W)->W {
        let v=u32x8::from_bytes(a);let idx=u32x8::from_bytes(b);
        u32x8::from_fn(cpu(),|i|v[(idx[i]&7) as usize]).to_bytes()
    }
    _mm256_blend_epi16<N>(a:W,b:W)->W {let mask=W::from_fn(cpu(),|i|if N&(1<<(i/2%8))==0{0}else{255}); _mm256_blendv_epi8(a,b,mask)}
    _mm256_blend_epi32<N>(a:W,b:W)->W {let mask=W::from_fn(cpu(),|i|if N&(1<<(i/4))==0{0}else{255}); _mm256_blendv_epi8(a,b,mask)}
}

// The schedule uses fixed lane constants. Array construction also checks arity.
macro_rules! _mm_setr_epi8 { ($($x:expr),* $(,)?) => { _mm_setr8([$($x),*]) }; }
macro_rules! _mm_setr_epi16 { ($($x:expr),* $(,)?) => { _mm_setr16([$($x),*]) }; }
macro_rules! _mm256_setr_epi8 { ($($x:expr),* $(,)?) => { _mm256_setr8([$($x),*]) }; }
macro_rules! _mm256_setr_epi16 { ($($x:expr),* $(,)?) => { _mm256_setr16([$($x),*]) }; }
macro_rules! _mm256_setr_epi32 { ($($x:expr),* $(,)?) => { _mm256_setr32([$($x),*]) }; }
pub(super) use {
    _mm_setr_epi8, _mm_setr_epi16, _mm256_setr_epi8, _mm256_setr_epi16, _mm256_setr_epi32,
};
ops! {
    _mm_setr8(a:[i8;16])->V {i8x16::simd_from(cpu(),a).to_bytes()}
    _mm_setr16(a:[i16;8])->V {i16x8::simd_from(cpu(),a).to_bytes()}
    _mm256_setr8(a:[i8;32])->W {i8x32::simd_from(cpu(),a).to_bytes()}
    _mm256_setr16(a:[i16;16])->W {i16x16::simd_from(cpu(),a).to_bytes()}
    _mm256_setr32(a:[i32;8])->W {i32x8::simd_from(cpu(),a).to_bytes()}
}

// Match the ARM table's extra sparse diamond search. The 22x22 window
// covers all samples even after moving the centre by 4+2+1.
#[cfg(target_arch = "aarch64")]
pub(super) fn sparse(samples: [[u8; 4]; 4], r: super::Window<'_>) -> [i32; 2] {
    let target = V::from_slice(cpu(), samples.as_flattened());
    let score = |x, y| {
        let row = |j| {
            let p = r.offset(x, y + j);
            u64::from_le_bytes(r.plane.data[p..p + 8].try_into().unwrap())
        };
        let rows = |j| u64x2::simd_from(cpu(), [row(j), row(j + 2)]).to_bytes();
        let pixels = rows(0).unzip_low(rows(4));
        (target.max(pixels) - target.min(pixels))
            .pairwise_widening_add()
            .reduce_sum()
    };
    let mut best = [7usize, 7];
    let mut cost = score(7, 7);
    for step in [4, 2, 1] {
        if cost == 0 {
            break;
        }
        let [x, y] = best;
        for [a, b] in [[x - step, y], [x + step, y], [x, y - step], [x, y + step]] {
            let next = score(a, b);
            if next < cost {
                best = [a, b];
                cost = next;
            }
        }
    }
    best.map(|v| v as i32 - 7)
}
