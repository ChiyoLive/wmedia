//! Input policy and planar readers. Compressed files go through the facade first.
mod native;
mod packets;

use super::{Args, Result};
use crate::cli::InputBackend;
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Cursor, Read, Seek},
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
    frames: Frames<'a>,
    pub format: Format,
    #[cfg(not(target_arch = "wasm32"))]
    pub prefetch: bool,
    #[cfg(not(target_arch = "wasm32"))]
    pub decoder: Option<&'a mut std::process::Child>,
}

enum Frames<'a> {
    Planar {
        reader: &'a mut dyn BufRead,
        y4m: bool,
        pool: FramePool<Yuv420p>,
    },
    Native(Box<native::Reader>),
}

impl Source<'_> {
    pub fn next(&mut self) -> Result<Option<Frame<Yuv420p>>> {
        let (reader, y4m, pool) = match &mut self.frames {
            Frames::Native(source) => return source.next(),
            Frames::Planar { reader, y4m, pool } => (&mut **reader, *y4m, pool),
        };
        if reader.fill_buf()?.is_empty() {
            return Ok(None);
        }
        if y4m && line(reader)?.split_ascii_whitespace().next() != Some("FRAME") {
            return Err("invalid Y4M frame header".into());
        }
        let mut frame = pool.try_acquire().ok_or("frame pool exhausted")?;
        let w = self.format.size.width.get() as usize;
        for (i, width) in [w, w / 2, w / 2].into_iter().enumerate() {
            let (plane, stride) = frame.plane_mut(i).ok_or("missing I420 plane")?;
            if stride == width {
                reader.read_exact(plane)?;
            } else {
                for row in plane.chunks_exact_mut(stride) {
                    reader.read_exact(&mut row[..width])?;
                }
            }
        }
        Ok(Some(frame.freeze()))
    }
}

// Keep the bytes consumed during format detection. A pipe has no second
// chance to probe, seek or hand the original input to another program.
enum Data {
    File(File, u64),
    Pipe(Box<dyn Read>),
}

impl Data {
    fn open(path: &Path) -> Result<Self> {
        if path == Path::new("-") {
            return Ok(Self::Pipe(Box::new(io::stdin())));
        }
        let file = File::open(path)?;
        Ok(
            if let Ok(meta) = file.metadata()
                && meta.is_file()
            {
                Self::File(file, meta.len())
            } else {
                Self::Pipe(Box::new(file))
            },
        )
    }

    fn reader(&mut self) -> &mut dyn Read {
        match self {
            Self::File(file, _) => file,
            Self::Pipe(pipe) => pipe,
        }
    }

    fn probe(mut self) -> Result<(Self, Vec<u8>)> {
        let mut prefix = Vec::with_capacity(512);
        self.reader().take(9).read_to_end(&mut prefix)?;
        if prefix.first() == Some(&0x47) || prefix.get(4) == Some(&0x47) {
            // Three TS sync bytes distinguish 188, 192 and 204 byte packets.
            self.reader().take(503).read_to_end(&mut prefix)?;
        }
        let data = match self {
            Self::File(mut file, size) => {
                file.rewind()?;
                Self::File(file, size)
            }
            Self::Pipe(pipe) => Self::Pipe(Box::new(Cursor::new(prefix.clone()).chain(pipe))),
        };
        Ok((data, prefix))
    }
}

pub(crate) fn read<T>(args: &Args, encode: impl FnOnce(Source<'_>) -> Result<T>) -> Result<T> {
    let stdin = args.input == Path::new("-");
    let extension = super::extension(&args.input);
    let planar = args.raw.is_some() || extension == "y4m";
    if !planar && matches!(extension.as_str(), "yuv" | "i420") {
        return Err("specify --raw WIDTHxHEIGHT@FPS for I420".into());
    }
    // A frame may be held by the encoder and another by its input worker.
    let capacity = args.encoding().0.lookahead() + 2;
    let mut direct = None;
    if planar || args.input_backend != InputBackend::Ffmpeg {
        let data = Data::open(&args.input)?;
        let (data, prefix) = if planar {
            (data, Vec::new())
        } else {
            data.probe()?
        };
        if planar || prefix.starts_with(b"YUV4MPEG2") {
            if args.start.is_some() || args.duration.is_some() {
                return Err("--start and --duration require compressed video input".into());
            }
            direct = Some(data);
        } else {
            let regular = matches!(data, Data::File(..));
            let source = packets::Packets::open(data, &prefix, &extension)
                .and_then(|packets| native::Reader::open(args, capacity, packets));
            match source {
                Ok(source) => {
                    return encode(Source {
                        format: source.format,
                        frames: Frames::Native(Box::new(source)),
                        #[cfg(not(target_arch = "wasm32"))]
                        prefetch: regular,
                        #[cfg(not(target_arch = "wasm32"))]
                        decoder: None,
                    });
                }
                Err(error)
                    if regular
                        && args.input_backend == InputBackend::Auto
                        && native::unavailable(error.as_ref()) =>
                {
                    eprintln!("wmedia input unavailable ({error}), using ffmpeg");
                }
                Err(error) => return Err(error),
            }
        }
    }

    let run =
        |input: &mut dyn BufRead, prefetch: bool, decoder: Option<&mut std::process::Child>| {
            #[cfg(target_arch = "wasm32")]
            let _ = (prefetch, decoder);
            let format = match args.raw {
                Some(format) => format,
                None => Format::y4m(input)?,
            };
            let pool = FramePool::new(format.size, capacity).ok_or("invalid frame pool")?;
            encode(Source {
                format,
                frames: Frames::Planar {
                    reader: input,
                    y4m: args.raw.is_none(),
                    pool,
                },
                #[cfg(not(target_arch = "wasm32"))]
                prefetch,
                #[cfg(not(target_arch = "wasm32"))]
                decoder,
            })
        };
    if let Some(mut data) = direct {
        let regular = matches!(data, Data::File(..));
        return run(&mut BufReader::new(data.reader()), regular, None);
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
    if stdin {
        cmd.args(["-i", "pipe:0"]);
        if let Some(start) = args.start {
            cmd.args(["-ss", &start.to_string()]);
        }
    } else {
        if let Some(start) = args.start {
            cmd.args(["-ss", &start.to_string()]);
        }
        cmd.arg("-i").arg(args.input.canonicalize()?);
    }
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
