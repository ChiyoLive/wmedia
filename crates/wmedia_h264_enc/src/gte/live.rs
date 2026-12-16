//! GTE-1. Freeze accepted Live picture decisions, then replay from IDR.
//! Analysis reads only preview fields already admitted at anchor selection.
use super::{Preview, verify};
use crate::{
    Analysis, Branch, CodingTools, EncodingMode, Entropy, H264Encoder, Picture, RateControl, rate,
};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use wmedia_core::{
    Encoder, Frame, FramePool, Output, Session, TimeBase, Timestamp, Video, Yuv420p,
};
use wmedia_h264::Slice;

#[path = "geometry.rs"]
mod geometry;
#[path = "seeds.rs"]
mod seeds;
#[path = "sharing.rs"]
mod sharing;
#[path = "tpl.rs"]
mod tpl;
pub(crate) use sharing::Probe;

const COLS: usize = 120;
const BYTES: usize = 1920 * 1080 * 3 / 2;
const RATE: u32 = 8_000_000;
fn size() -> Video {
    Video {
        width: 1920.try_into().unwrap(),
        height: 1080.try_into().unwrap(),
    }
}

fn encoder(tb: TimeBase) -> H264Encoder {
    let mut enc = H264Encoder::high(
        size(),
        tb,
        tb,
        60,
        RateControl::Abr {
            bitrate: RATE,
            vbv_buffer: RATE,
        },
        CodingTools {
            entropy: Entropy::Cabac,
            subpixel: true,
            mode_decision: true,
            variance_aq: true,
        },
        4.try_into().unwrap(),
    )
    .unwrap();
    #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
    enc.set_slice_pool(Some(std::sync::Arc::new(
        rayon_core::ThreadPoolBuilder::new()
            .num_threads(4)
            .build()
            .unwrap(),
    )));
    enc.set_encoding_mode(EncodingMode::Live).unwrap();
    enc.set_directional_intra(true).unwrap();
    enc.set_rdo(true).unwrap();
    enc.set_mb_tree(true).unwrap();
    enc.set_max_b_frames(1).unwrap();
    enc
}

fn read_frame(
    file: &mut impl Read,
    pool: &mut FramePool<Yuv420p>,
    tb: TimeBase,
    pts: usize,
) -> Frame<Yuv420p> {
    let mut frame = pool.try_acquire().unwrap();
    for (i, w) in [1920, 960, 960].into_iter().enumerate() {
        let (bytes, stride) = frame.plane_mut(i).unwrap();
        assert_eq!(stride, w);
        file.read_exact(bytes).unwrap();
    }
    let mut f = frame.freeze();
    f.pts = Some(Timestamp {
        ticks: pts as i64,
        time_base: tb,
    });
    f
}

fn copy_pixels(enc: &H264Encoder, out: &mut [u8]) {
    let mut dst = out;
    for (i, plane) in enc.reconstruction().unwrap().into_iter().enumerate() {
        let (w, h) = if i == 0 { (1920, 1080) } else { (960, 540) };
        for row in plane.data.chunks_exact(plane.stride).take(h) {
            dst.write_all(&row[..w]).unwrap();
        }
    }
    assert!(dst.is_empty());
}

struct Recipe {
    pts: usize,
    admitted: usize,
    kind: Slice,
    display: u32,
    stationary: bool,
    initial: u8,
    qp: u8,
    targets: Vec<u8>,
    effective: Vec<u8>,
    preview: Preview,
    packet: Vec<u8>,
}

fn targets(enc: &H264Encoder) -> Vec<u8> {
    enc.bands
        .iter()
        .flat_map(|b| b.displayed().targets.iter().copied())
        .collect()
}
fn effective(enc: &H264Encoder) -> Vec<u8> {
    enc.bands
        .iter()
        .flat_map(|b| b.displayed().effective_qps())
        .collect()
}

fn control(file: &mut File, tb: TimeBase, n: usize, out: &Path) -> Vec<Recipe> {
    let mut input = std::io::BufReader::new(file);
    let mut pool = FramePool::new(size(), 11).unwrap();
    let mut enc = encoder(tb);
    let mut records = Vec::new();
    let mut pixels = vec![0; BYTES];
    let mut recon = File::create(out.join("control.yuv")).unwrap();
    let mut stream = File::create(out.join("control.264")).unwrap();
    for i in 0..n + 10 {
        if i < n {
            enc.send(read_frame(&mut input, &mut pool, tb, i)).unwrap();
        } else if i == n {
            enc.finish().unwrap();
        }
        let result = enc.receive().unwrap();
        if i < 10 {
            assert!(matches!(result, Output::NeedInput));
            continue;
        }
        let Output::Ready(packet) = result else {
            panic!()
        };
        let pts = packet.timing.pts.unwrap() as usize;
        let (kind, display, stationary, initial) = enc.replay.decision.take().unwrap();
        let preview = enc.lookahead.as_mut().unwrap().take_preview();
        copy_pixels(&enc, &mut pixels);
        recon.seek(SeekFrom::Start((pts * BYTES) as u64)).unwrap();
        recon.write_all(&pixels).unwrap();
        stream.write_all(&packet.data).unwrap();
        let reference = matches!(kind, Slice::Idr(_) | Slice::Predicted(_));
        records.push(Recipe {
            pts,
            admitted: (i + 1).min(n),
            kind,
            display,
            stationary,
            initial,
            qp: enc.last_qp().unwrap(),
            targets: if reference { targets(&enc) } else { vec![] },
            effective: if reference { effective(&enc) } else { vec![] },
            preview,
            packet: packet.data.to_vec(),
        });
    }
    assert!(matches!(enc.receive().unwrap(), Output::End));
    assert_eq!(records.len(), n);
    records
}

struct Window {
    start: usize,
    anchor: usize,
    end: usize,
    horizon: usize,
    blocks: Vec<usize>,
}

fn manifest(frames: &[Recipe], out: &Path) -> (Vec<Window>, String) {
    let mut display: Vec<_> = frames.iter().collect();
    display.sort_by_key(|r| r.pts);
    assert!(display.iter().enumerate().all(|(i, r)| i == r.pts));
    let mut possible = Vec::new();
    let mut start = 0;
    for (i, r) in frames.iter().enumerate() {
        if matches!(r.kind, Slice::Idr(_)) {
            start = i;
            continue;
        }
        if !matches!(r.kind, Slice::Predicted(_)) {
            continue;
        }
        // Cut the preview at an admission boundary or the periodic IDR.
        let limit = r.admitted.min(r.pts + 60 - r.display as usize);
        let horizon = display[r.pts + 1..limit]
            .iter()
            .take_while(|f| !f.preview.motion.is_empty())
            .count();
        let end = i
            + 1
            + frames[i + 1..]
                .iter()
                .take_while(|f| f.pts <= r.pts + horizon && !matches!(f.kind, Slice::Idr(_)))
                .count();
        if end > i + 1 {
            possible.push((start, i, end, horizon));
        }
    }
    let mut manifest = String::from(
        "pts,decode,idr,stop_decode,preview,block,target,effective,mbtree,refs,duration,max_distance,hull\n",
    );
    let mut times = File::create(out.join("features.csv")).unwrap();
    writeln!(times, "pts,trace_ns,hull_ns,point_bytes,scratch_bytes").unwrap();
    let mut windows = Vec::new();
    for index in geometry::spaced(&(0..possible.len()).collect::<Vec<_>>(), 8) {
        let (start, anchor, end, horizon) = possible[index];
        let r = &frames[anchor];
        let blocks = geometry::sample(&r.preview, &r.targets);
        let fields: Vec<_> = display[r.pts + 1..r.pts + 1 + horizon]
            .iter()
            .map(|f| &f.preview)
            .collect();
        let (features, t) = geometry::features(&fields, &blocks);
        writeln!(
            times,
            "{},{},{},{},{}",
            r.pts, t.trace_ns, t.hull_ns, t.point_bytes, t.scratch_bytes
        )
        .unwrap();
        for (&j, f) in blocks.iter().zip(features) {
            use std::fmt::Write;
            let benefit = r.preview.benefit.get(j).copied().unwrap_or(0);
            writeln!(
                manifest,
                "{},{anchor},{start},{end},{horizon},{j},{},{},{benefit},{},{},{:.9},{:.9}",
                r.pts, r.targets[j], r.effective[j], f.count, f.duration, f.max_distance, f.hull
            )
            .unwrap();
        }
        windows.push(Window {
            start,
            anchor,
            end,
            horizon,
            blocks,
        });
    }
    assert_eq!(windows.len(), 8);
    (windows, manifest)
}

// Freeze the accepted slice and post-hysteresis QPs, not the ABR
// feedback process. Report buffer feasibility separately for each replay.
fn encode(
    enc: &mut H264Encoder,
    frame: &Frame<Yuv420p>,
    r: &Recipe,
    change: Option<usize>,
) -> Vec<u8> {
    enc.rate = rate::Controller::new(RateControl::Cqp(r.qp), enc.period).unwrap();
    enc.replay.targets.clone_from(&r.targets);
    if let Some(j) = change {
        enc.replay.targets[j] -= 1;
    }
    let analysis = if matches!(r.kind, Slice::Bidirectional(_)) {
        Analysis::Bidirectional(Branch::Flat, None, None)
    } else {
        Analysis::Anchor {
            following_b: None,
            search: enc.effective_motion_tuning(),
            temporal: None,
            path: None,
            stationary: r.stationary,
            startup_delta: 0,
        }
    };
    let packet = enc.encode(frame, r.kind, 0, r.display, analysis).unwrap();
    assert_eq!(enc.last_qp(), Some(r.qp));
    if !r.targets.is_empty() {
        assert_eq!(targets(enc), enc.replay.targets);
    }
    packet.data.to_vec()
}

fn sse(frame: &Frame<Yuv420p>, pixels: &[u8]) -> u64 {
    let mut sum = 0;
    let mut offset = 0;
    for i in 0..3 {
        let plane = frame.view().plane(i).unwrap();
        let n = plane.data.len();
        sum += plane
            .data
            .iter()
            .zip(&pixels[offset..offset + n])
            .map(|(&a, &b)| u64::from(a.abs_diff(b)).pow(2))
            .sum::<u64>();
        offset += n;
    }
    assert_eq!(offset, BYTES);
    sum
}

fn replay(
    frames: &[Recipe],
    window: &Window,
    input: &mut File,
    tb: TimeBase,
    out: &Path,
    collect: bool,
) {
    let Window {
        start,
        anchor,
        end,
        ref blocks,
        ..
    } = *window;
    let root = frames[start].pts;
    let pts = frames[anchor].pts;
    let count = end - start;
    let mut pool = FramePool::new(size(), count).unwrap();
    input.seek(SeekFrom::Start((root * BYTES) as u64)).unwrap();
    let src: Vec<_> = (root..root + count)
        .map(|i| read_frame(input, &mut pool, tb, i))
        .collect();
    let mut control = vec![0; count * BYTES];
    let mut raw = File::open(out.join("control.yuv")).unwrap();
    raw.seek(SeekFrom::Start((root * BYTES) as u64)).unwrap();
    raw.read_exact(&mut control).unwrap();
    let mut pixels = vec![0; count * BYTES];
    let mut measurements = String::new();
    let mut base_sse = vec![0; count];
    for change in std::iter::once(None).chain(blocks.iter().copied().map(Some).take(if collect {
        blocks.len()
    } else {
        0
    })) {
        let mut enc = encoder(tb);
        let mut stream = Vec::new();
        let mut previous = root;
        let mut recent = root;
        for (i, r) in frames.iter().enumerate().take(end).skip(start) {
            let pos = r.pts - root;
            let range = pos * BYTES..(pos + 1) * BYTES;
            let block = change.filter(|_| i == anchor);
            let packet = encode(&mut enc, &src[pos], r, block);
            stream.extend_from_slice(&packet);
            let recon = &mut pixels[range.clone()];
            copy_pixels(&enc, recon);
            let same = recon == &control[range];
            if change.is_none() || i < anchor {
                assert!(
                    r.packet == packet && same,
                    "control replay mismatch at pts {}",
                    r.pts
                );
                if i >= anchor {
                    base_sse[pos] = sse(&src[pos], recon);
                }
            }
            let (kind, left, right) = match r.kind {
                Slice::Idr(_) => ("I", root, None),
                Slice::Predicted(_) => {
                    previous = recent;
                    recent = r.pts;
                    ("P", previous, None)
                }
                Slice::Bidirectional(_) => ("B", previous, Some(recent)),
                Slice::Disposable(_) => ("D", recent, None),
            };
            if i >= anchor
                && let Some(j) = change
            {
                use std::fmt::Write;
                let actual = block
                    .map(|b| effective(&enc)[b].to_string())
                    .unwrap_or_default();
                let right = right.map(|v| v.to_string()).unwrap_or_default();
                let err = if same {
                    base_sse[pos]
                } else {
                    sse(&src[pos], recon)
                };
                writeln!(
                    measurements,
                    "{pts},{j},{i},{},{kind},{left},{right},{},{},{},{actual},{},{},{},{},{}",
                    r.pts,
                    r.initial,
                    r.qp,
                    Picture::bit_price(r.qp),
                    r.packet.len() * 8,
                    packet.len() * 8,
                    base_sse[pos],
                    err,
                    u8::from(!same)
                )
                .unwrap();
            }
        }
        verify(stream, std::mem::take(&mut pixels));
        pixels.resize(count * BYTES, 0);
    }
    if collect {
        std::fs::write(out.join(format!("pairs-{pts}.csv")), measurements).unwrap();
    }
    eprintln!("verified anchor {pts}, decode {anchor} in {start}..{end}, collect={collect}");
}

#[test]
#[ignore = "offline Live replay driven by tools/gte.py"]
fn live_pairs() {
    let Some(dir) = std::env::var_os("WMEDIA_GTE_OUT") else {
        return;
    };
    if !cfg!(all(feature = "rayon", not(target_arch = "wasm32"))) {
        panic!("requires native rayon");
    }
    let out = Path::new(&dir);
    let mut file = File::open(std::env::var_os("WMEDIA_GTE_INPUT").unwrap()).unwrap();
    let fps = std::env::var("WMEDIA_GTE_FPS").unwrap().parse().unwrap();
    let tb = TimeBase::new(1, fps).unwrap();
    let n = file.metadata().unwrap().len() as usize / BYTES;
    let frames = control(&mut file, tb, n, out);
    let mut schedule = File::create(out.join("control.csv")).unwrap();
    writeln!(schedule, "decode,pts,bits,qp,initial").unwrap();
    for (i, r) in frames.iter().enumerate() {
        writeln!(
            schedule,
            "{i},{},{},{},{}",
            r.pts,
            r.packet.len() * 8,
            r.qp,
            r.initial
        )
        .unwrap();
    }
    let (windows, csv) = manifest(&frames, out);
    let path = out.join("manifest.csv");
    let collect = match std::env::var("WMEDIA_GTE_STAGE").unwrap().as_str() {
        "bound" => {
            std::fs::write(path, csv).unwrap();
            let mut log = File::create(out.join("bound.csv")).unwrap();
            writeln!(log, "step,full,rejected").unwrap();
            for (i, counts) in super::CHECKED.iter().enumerate() {
                let [full, rejected] = counts.each_ref().map(|n| n.load(super::Ordering::Relaxed));
                assert!(full + rejected > 0);
                writeln!(log, "{},{full},{rejected}", 1 << i).unwrap();
            }
            return;
        }
        "seeds" => {
            std::fs::write(path, csv).unwrap();
            seeds::run(&frames, &windows, &mut file, tb, out);
            return;
        }
        "sharing" => {
            std::fs::write(path, csv).unwrap();
            sharing::run(&frames, &windows, &mut file, tb, out);
            return;
        }
        "tpl" => {
            std::fs::write(path, csv).unwrap();
            tpl::run(&frames, &windows, &mut file, out);
            return;
        }
        "plan" => {
            std::fs::write(path, csv).unwrap();
            false
        }
        "collect" => {
            assert_eq!(std::fs::read_to_string(path).unwrap(), csv);
            true
        }
        _ => panic!(),
    };
    for window in windows {
        replay(&frames, &window, &mut file, tb, out, collect);
    }
}
