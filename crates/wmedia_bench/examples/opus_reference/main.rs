//! Standalone libopus control for bench.py. No wmedia binary loads the library on its behalf.
use clap::{Parser, Subcommand};
use std::{
    ffi::{CStr, c_char, c_int, c_void},
    fs::File,
    io::{BufReader, Read},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use wmedia_bench::Result;

// Reuse the harness's checked packet reader, including its treatment of truncated input.
#[allow(dead_code)]
#[path = "../../src/audio/opus.rs"]
mod opus;

#[derive(Parser)]
struct Args {
    /// Absolute path to a trusted native libopus build
    library: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Version,
    Enc {
        /// 48 kHz stereo, interleaved little-endian f32
        input: PathBuf,
        #[arg(value_parser = clap::value_parser!(i32).range(6000..=510000))]
        bitrate: i32,
    },
    Dec {
        /// Packets with big-endian length and final range
        input: PathBuf,
        #[arg(value_parser = clap::value_parser!(i32).range(1..=2))]
        channels: i32,
        #[arg(value_parser = clap::value_parser!(u32).range(1..))]
        times: u32,
    },
}

type Handle = *mut c_void;

// One library per process. Leave it loaded until exit so all symbols stay valid.
#[cfg(unix)]
fn load(path: &Path) -> Result<impl Fn(&CStr) -> Handle> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    #[cfg_attr(target_os = "linux", link(name = "dl"))]
    unsafe extern "C" {
        fn dlopen(path: *const c_char, flags: c_int) -> Handle;
        fn dlsym(handle: Handle, name: *const c_char) -> Handle;
    }
    let path = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: the caller supplies a trusted libopus path. Both strings are NUL-terminated.
    let module = unsafe { dlopen(path.as_ptr(), 2) }; // RTLD_NOW
    if module.is_null() {
        return Err(format!("cannot load {path:?}").into());
    }
    // SAFETY: the module stays open for the lifetime of this process.
    Ok(move |name: &CStr| unsafe { dlsym(module, name.as_ptr()) })
}

#[cfg(windows)]
fn load(path: &Path) -> Result<impl Fn(&CStr) -> Handle> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryExW(path: *const u16, file: Handle, flags: u32) -> Handle;
        fn GetProcAddress(handle: Handle, name: *const c_char) -> Handle;
    }
    let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: trusted absolute path, NUL-terminated. Search only its directory and System32.
    let module = unsafe { LoadLibraryExW(path.as_ptr(), std::ptr::null_mut(), 0x100 | 0x800) };
    if module.is_null() {
        return Err(std::io::Error::last_os_error().into());
    }
    // SAFETY: the module stays open and the symbol name is NUL-terminated.
    Ok(move |name: &CStr| unsafe { GetProcAddress(module, name.as_ptr()) })
}

#[cfg(not(any(unix, windows)))]
fn load(_: &Path) -> Result<fn(&CStr) -> Handle> {
    Err("the reference requires a native host".into())
}

type CreateEncoder = unsafe extern "C" fn(i32, c_int, c_int, *mut c_int) -> Handle;
type CreateDecoder = unsafe extern "C" fn(i32, c_int, *mut c_int) -> Handle;
type Encode = unsafe extern "C" fn(Handle, *const f32, c_int, *mut u8, i32) -> i32;
type Decode = unsafe extern "C" fn(Handle, *const u8, i32, *mut f32, c_int, c_int) -> c_int;
type Control = unsafe extern "C" fn(Handle, c_int, ...) -> c_int;
type Destroy = unsafe extern "C" fn(Handle);

struct State(Handle, Destroy);

impl Drop for State {
    fn drop(&mut self) {
        // SAFETY: each successful create has exactly one matching destroy.
        unsafe { (self.1)(self.0) }
    }
}

fn checked(code: i32) -> Result<usize> {
    usize::try_from(code).map_err(|_| format!("libopus returned {code}").into())
}

fn main() -> Result<()> {
    let args = Args::parse();
    if !args.library.is_absolute() {
        return Err("supply an absolute path to libopus".into());
    }
    let symbol = load(&args.library)?;
    macro_rules! api {
        ($name:literal, $ty:ty) => {{
            let ptr = symbol($name);
            if ptr.is_null() {
                return Err(format!("missing libopus symbol {:?}", $name).into());
            }
            // SAFETY: these are public opus.h signatures from the trusted library.
            unsafe { std::mem::transmute::<Handle, $ty>(ptr) }
        }};
    }
    let mut elapsed = Duration::ZERO;
    let (mut samples, mut packets, mut bytes) = (0u64, 0u64, 0u64);
    let mut error = 0;
    match args.command {
        Command::Version => {
            let version = api!(
                c"opus_get_version_string",
                unsafe extern "C" fn() -> *const c_char
            );
            // SAFETY: libopus returns a static NUL-terminated version string.
            println!("{}", unsafe { CStr::from_ptr(version()) }.to_str()?);
            return Ok(());
        }
        Command::Enc { input, bitrate } => {
            let create = api!(c"opus_encoder_create", CreateEncoder);
            let destroy = api!(c"opus_encoder_destroy", Destroy);
            let ctl = api!(c"opus_encoder_ctl", Control);
            let encode = api!(c"opus_encode_float", Encode);
            // SAFETY: OPUS_APPLICATION_RESTRICTED_LOWDELAY, stereo, writable status.
            let ptr = unsafe { create(48000, 2, 2051, &mut error) };
            if ptr.is_null() {
                return Err(format!("cannot create encoder ({error})").into());
            }
            let state = State(ptr, destroy);
            let mut delay = 0i32;
            // SAFETY: opus_defines.h takes int values for bitrate, VBR, constrained VBR
            // and complexity, and an opus_int32 pointer for GET_LOOKAHEAD.
            unsafe {
                checked(ctl(state.0, 4002, bitrate))?;
                checked(ctl(state.0, 4006, 1))?;
                checked(ctl(state.0, 4020, 1))?;
                checked(ctl(state.0, 4010, 10))?;
                checked(ctl(state.0, 4027, &mut delay as *mut i32))?;
            }
            if delay != 120 {
                return Err("unexpected low-delay lookahead".into());
            }
            let mut input = BufReader::new(File::open(input)?);
            let mut pcm = [0f32; 960 * 2];
            let mut output = [0u8; 1275];
            let mut raw = [0u8; 960 * 8];
            let length = input.get_ref().metadata()?.len();
            if length == 0 || !length.is_multiple_of(8) {
                return Err("expected complete stereo samples".into());
            }
            samples = length / 8;
            for index in 0..(samples + 120).div_ceil(960) {
                let n = (length.saturating_sub(index * 7680)).min(7680) as usize;
                input.read_exact(&mut raw[..n])?;
                raw[n..].fill(0);
                for (dst, src) in pcm.iter_mut().zip(raw.as_chunks::<4>().0) {
                    *dst = f32::from_le_bytes(*src);
                }
                let start = Instant::now();
                // SAFETY: live stereo encoder, 960 pairs of floats and the advertised output space.
                let size = unsafe { encode(state.0, pcm.as_ptr(), 960, output.as_mut_ptr(), 1275) };
                elapsed += start.elapsed();
                bytes += checked(size)? as u64;
                packets += 1;
            }
        }
        Command::Dec {
            input,
            channels,
            times,
        } => {
            let create = api!(c"opus_decoder_create", CreateDecoder);
            let destroy = api!(c"opus_decoder_destroy", Destroy);
            let ctl = api!(c"opus_decoder_ctl", Control);
            let decode = api!(c"opus_decode_float", Decode);
            // SAFETY: clap validated the output layout and error is writable.
            let ptr = unsafe { create(48000, channels, &mut error) };
            if ptr.is_null() {
                return Err(format!("cannot create decoder ({error})").into());
            }
            let state = State(ptr, destroy);
            let mut output = [0f32; 5760 * 2];
            for iteration in 0..times {
                // SAFETY: OPUS_RESET_STATE takes no additional arguments.
                checked(unsafe { ctl(state.0, 4028) })?;
                let mut stream = BufReader::new(File::open(&input)?);
                while let Some((packet, expected)) = opus::read(&mut stream)? {
                    let len = i32::try_from(packet.len())?;
                    if len == 0 {
                        return Err("empty packet in speed vector".into());
                    }
                    let start = Instant::now();
                    // SAFETY: the packet has len bytes, output fits 120 ms at up to two channels.
                    let frames = unsafe {
                        decode(state.0, packet.as_ptr(), len, output.as_mut_ptr(), 5760, 0)
                    };
                    elapsed += start.elapsed();
                    samples += checked(frames)? as u64;
                    packets += 1;
                    if iteration == 0 {
                        let mut range = 0u32;
                        // SAFETY: OPUS_GET_FINAL_RANGE takes a writable opus_uint32 pointer.
                        checked(unsafe { ctl(state.0, 4031, &mut range as *mut u32) })?;
                        if range != expected {
                            return Err(format!("wrong final range at packet {packets}").into());
                        }
                    }
                }
            }
        }
    }
    if samples == 0 || elapsed.is_zero() {
        return Err("no samples timed".into());
    }
    println!(
        "samples={samples}\npackets={packets}\nbytes={bytes}\ncodec_seconds={:.9}",
        elapsed.as_secs_f64()
    );
    Ok(())
}
