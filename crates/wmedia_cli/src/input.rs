//! Read planar frames directly or decode a local clip through an external test tool.
use super::{Args, Result};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read},
    path::Path,
    process::{Command, Stdio},
};
use wmedia::core::{Frame, FramePool, TimeBase, Video, Yuv420p};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Format {
    pub size: Video,
    pub interval: TimeBase,
}

impl Format {
    fn new(width: &str, height: &str, fps: &str) -> Result<Self> {
        let (w, h) = (width.parse::<u32>()?, height.parse::<u32>()?);
        if w == 0 || h == 0 || (w | h) & 1 != 0 {
            return Err("I420 requires positive, even width and height".into());
        }
        let (num, den) = fps.split_once('/').unwrap_or((fps, "1"));
        let interval = TimeBase::new(den.parse()?, num.parse()?).ok_or("invalid frame rate")?;
        Ok(Self {
            size: Video {
                width: w.try_into()?,
                height: h.try_into()?,
            },
            interval,
        })
    }

    pub fn raw(value: &str) -> Result<Self> {
        let (wh, fps) = value
            .split_once('@')
            .ok_or("expected --raw WIDTHxHEIGHT@FPS")?;
        let (w, h) = wh
            .split_once('x')
            .ok_or("expected --raw WIDTHxHEIGHT@FPS")?;
        Self::new(w, h, fps)
    }

    fn y4m(reader: &mut dyn BufRead) -> Result<Self> {
        let header = line(reader)?;
        let mut fields = header.split_ascii_whitespace();
        if fields.next() != Some("YUV4MPEG2") {
            return Err("expected a YUV4MPEG2 stream".into());
        }
        let (mut width, mut height, mut fps) = (None, None, None);
        for field in fields {
            match field.as_bytes()[0] {
                b'W' => width = Some(&field[1..]),
                b'H' => height = Some(&field[1..]),
                b'F' => fps = Some(field[1..].replace(':', "/")),
                b'I' if !matches!(field, "Ip" | "I?") => {
                    return Err("interlaced input is unsupported".into());
                }
                b'C' if !matches!(field, "C420" | "C420jpeg" | "C420mpeg2" | "C420paldv") => {
                    return Err("expected 8-bit 4:2:0 Y4M".into());
                }
                _ => {}
            }
        }
        Self::new(
            width.ok_or("missing Y4M width")?,
            height.ok_or("missing Y4M height")?,
            &fps.ok_or("missing Y4M frame rate")?,
        )
    }
}

fn line(reader: &mut dyn BufRead) -> Result<String> {
    let mut s = String::new();
    reader.take(4096).read_line(&mut s)?;
    if !s.ends_with('\n') {
        return Err("missing, oversized or truncated Y4M header".into());
    }
    Ok(s)
}

pub(crate) struct Source<'a> {
    reader: &'a mut dyn BufRead,
    pub format: Format,
    y4m: bool,
    #[cfg(not(target_arch = "wasm32"))]
    pub prefetch: bool,
    #[cfg(not(target_arch = "wasm32"))]
    pub decoder: Option<&'a mut std::process::Child>,
}

impl Source<'_> {
    pub fn next(&mut self, pool: &mut FramePool<Yuv420p>) -> Result<Option<Frame<Yuv420p>>> {
        if self.reader.fill_buf()?.is_empty() {
            return Ok(None);
        }
        if self.y4m && line(self.reader)?.split_ascii_whitespace().next() != Some("FRAME") {
            return Err("invalid Y4M frame header".into());
        }
        let mut frame = pool.try_acquire().ok_or("frame pool exhausted")?;
        let w = self.format.size.width.get() as usize;
        for (i, width) in [w, w / 2, w / 2].into_iter().enumerate() {
            let (plane, stride) = frame.plane_mut(i).ok_or("missing I420 plane")?;
            if stride == width {
                self.reader.read_exact(plane)?;
            } else {
                for row in plane.chunks_exact_mut(stride) {
                    self.reader.read_exact(&mut row[..width])?;
                }
            }
        }
        Ok(Some(frame.freeze()))
    }
}

pub(crate) fn read<T>(args: &Args, encode: impl FnOnce(Source<'_>) -> Result<T>) -> Result<T> {
    let run =
        |input: &mut dyn BufRead, prefetch: bool, decoder: Option<&mut std::process::Child>| {
            #[cfg(target_arch = "wasm32")]
            let _ = (prefetch, decoder);
            let format = match args.raw {
                Some(format) => format,
                None => Format::y4m(input)?,
            };
            encode(Source {
                reader: input,
                format,
                y4m: args.raw.is_none(),
                #[cfg(not(target_arch = "wasm32"))]
                prefetch,
                #[cfg(not(target_arch = "wasm32"))]
                decoder,
            })
        };
    if args.raw.is_some() || args.input == Path::new("-") || super::extension(&args.input) == "y4m"
    {
        if args.start.is_some() || args.duration.is_some() {
            return Err("--start and --duration require a video file input".into());
        }
        return if args.input == Path::new("-") {
            run(&mut io::stdin().lock(), false, None)
        } else {
            let file = File::open(&args.input)?;
            let regular = file.metadata().is_ok_and(|m| m.is_file());
            run(&mut BufReader::new(file), regular, None)
        };
    }
    if matches!(super::extension(&args.input).as_str(), "yuv" | "i420") {
        return Err("specify --raw WIDTHxHEIGHT@FPS for I420".into());
    }
    let mut cmd = Command::new("ffmpeg");
    cmd.args([
        "-nostdin",
        "-v",
        "error",
        "-xerror",
        "-protocol_whitelist",
        "file,pipe",
    ]);
    if let Some(start) = args.start {
        cmd.args(["-ss", &start.to_string()]);
    }
    cmd.arg("-i").arg(args.input.canonicalize()?);
    if let Some(seconds) = args.duration {
        cmd.args(["-t", &seconds.to_string()]);
    }
    let mut child = cmd
        .args([
            "-map",
            "0:v:0",
            "-an",
            "-sn",
            "-dn",
            "-fps_mode",
            "cfr",
            "-pix_fmt",
            "yuv420p",
            "-f",
            "yuv4mpegpipe",
            "pipe:1",
        ])
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot launch ffmpeg ({e}), try Y4M input"))?;
    let stdout = child.stdout.take().unwrap();
    let result = run(&mut BufReader::new(stdout), true, Some(&mut child));
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    let encoded = result?;
    if !status.success() {
        return Err(format!("input decoder failed ({status})").into());
    }
    Ok(encoded)
}
