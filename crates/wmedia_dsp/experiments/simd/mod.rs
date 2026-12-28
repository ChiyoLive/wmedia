//! Private to the throwaway experiment workspace.
#![allow(unsafe_code, missing_docs)]
#[cfg(target_arch = "x86_64")]
use crate::dct4::avx2 as rotations;
use crate::{opus, pixel::layout::simd};
use fearless_simd::{Level, dispatch};
#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
mod neon;
#[cfg(target_arch = "aarch64")]
use neon as rotations;
mod pitch;
mod portable;

#[cfg(target_arch = "aarch64")]
type Token = fearless_simd::aarch64::Neon;
#[cfg(target_arch = "x86_64")]
type Token = fearless_simd::x86::Avx2;

fn token() -> Token {
    match Level::new() {
        #[cfg(target_arch = "x86_64")]
        Level::Avx2(t) => t,
        #[cfg(target_arch = "aarch64")]
        Level::Neon(t) => t,
        other => panic!("Require AVX2 or NEON, found {other:?}"),
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Scalar,
    Hand,
    Lib(Level),
    Direct(Token),
}
#[derive(Clone, Copy)]
pub struct Backend(Kind);

macro_rules! direct {
    ($name:ident, $func:path, $($arg:ident:$ty:ty),+) => {
        #[cfg_attr(target_arch="x86_64",target_feature(enable="avx2,bmi1,bmi2,cmpxchg16b,f16c,fma,fxsr,lzcnt,movbe,popcnt,xsave"))]
        unsafe fn $name(t:Token,$($arg:$ty),+) {
            $func(t,$($arg),+)
        }
    };
}
direct!(pack,portable::pack,u:&[u8],v:&[u8],uv:&mut [u8]);
direct!(split,portable::split,uv:&[u8],u:&mut [u8],v:&mut [u8]);
direct!(pre,portable::pre,x:&[f32],w:&[[f32;2]],re:&mut [f32],im:&mut [f32]);
direct!(post,portable::post,re:&[f32],im:&[f32],w:&[[f32;2]],x:&mut [f32]);
direct!(corr,opus::correlate,x:&[f32],y:&[f32],out:&mut [f32]);

impl Backend {
    pub fn scalar() -> Self {
        Self(Kind::Scalar)
    }
    pub fn hand() -> Self {
        token();
        Self(Kind::Hand)
    }
    pub fn direct() -> Self {
        Self(Kind::Direct(token()))
    }
    pub fn library() -> Self {
        token();
        Self(Kind::Lib(Level::new()))
    }
    pub fn detect() -> Self {
        include!("choice.in")
    }
    pub fn width(self) -> usize {
        if matches!(self.0, Kind::Scalar) {
            1
        } else {
            portable::WIDTH
        }
    }

    pub fn pack(self, u: &[u8], v: &[u8], uv: &mut [u8]) -> bool {
        if u.len() != v.len() || u.len().checked_mul(2) != Some(uv.len()) {
            return false;
        }
        let n = u.len() / portable::WIDTH * portable::WIDTH;
        // SAFETY: Only checked constructors enable these ISAs. The row sizes
        // cover all complete vectors and the scalar remainder is disjoint.
        match self.0 {
            Kind::Scalar => return crate::pixel::Layout::scalar().pack(u, v, uv),
            Kind::Hand => unsafe { simd::pack(u, v, uv) },
            Kind::Direct(t) => unsafe { pack(t, u, v, uv) },
            Kind::Lib(l) => dispatch!(l,s=>portable::pack(s,u,v,uv)),
        }
        crate::pixel::Layout::scalar().pack(&u[n..], &v[n..], &mut uv[2 * n..])
    }
    pub fn split(self, uv: &[u8], u: &mut [u8], v: &mut [u8]) -> bool {
        if u.len() != v.len() || u.len().checked_mul(2) != Some(uv.len()) {
            return false;
        }
        let n = u.len() / portable::WIDTH * portable::WIDTH;
        // SAFETY: Same checks as pack, with inputs and outputs exchanged.
        match self.0 {
            Kind::Scalar => return crate::pixel::Layout::scalar().split(uv, u, v),
            Kind::Hand => unsafe { simd::split(uv, u, v) },
            Kind::Direct(t) => unsafe { split(t, uv, u, v) },
            Kind::Lib(l) => dispatch!(l,s=>portable::split(s,uv,u,v)),
        }
        crate::pixel::Layout::scalar().split(&uv[2 * n..], &mut u[n..], &mut v[n..])
    }
    #[allow(unused_unsafe)]
    pub fn pre(self, x: &[f32], w: &[[f32; 2]], re: &mut [f32], im: &mut [f32]) {
        crate::dct4::check(x, w, re, im);
        // SAFETY: The token checks the ISA and check validates all four slices.
        match self.0 {
            Kind::Scalar => crate::dct4::Rotations::scalar().pre(x, w, re, im),
            Kind::Hand => unsafe { rotations::pre(x, w, re, im) },
            Kind::Direct(t) => unsafe { pre(t, x, w, re, im) },
            Kind::Lib(l) => dispatch!(l,s=>portable::pre(s,x,w,re,im)),
        }
    }
    #[allow(unused_unsafe)]
    pub fn post(self, re: &[f32], im: &[f32], w: &[[f32; 2]], x: &mut [f32]) {
        crate::dct4::check(x, w, re, im);
        // SAFETY: Same ISA and extent guarantees as pre.
        match self.0 {
            Kind::Scalar => crate::dct4::Rotations::scalar().post(re, im, w, x),
            Kind::Hand => unsafe { rotations::post(re, im, w, x) },
            Kind::Direct(t) => unsafe { post(t, re, im, w, x) },
            Kind::Lib(l) => dispatch!(l,s=>portable::post(s,re,im,w,x)),
        }
    }
    pub fn corr(self, x: &[f32], y: &[f32], out: &mut [f32]) {
        if x.is_empty() || out.len() < 4 {
            return opus::pitch_xcorr_scalar(x, y, out);
        }
        assert!(y.len() >= x.len() + out.len() - 1);
        // SAFETY: Constructors validate the target and y covers the last lag.
        match self.0 {
            Kind::Scalar => opus::pitch_xcorr_scalar(x, y, out),
            Kind::Hand => unsafe { pitch::hand(x, y, out) },
            Kind::Direct(t) => unsafe { corr(t, x, y, out) },
            Kind::Lib(_) => opus::original(x, y, out),
        }
    }
}
