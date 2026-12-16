//! Matched list restrictions on a disposable B after a verified Live prefix.
use super::{BYTES, Recipe, Window, copy_pixels, encode, encoder, read_frame, size, sse, verify};
use crate::{Analysis, Branch, H264Encoder, Picture, RateControl, rate};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::OnceLock;
use std::time::Instant;
use wmedia_core::{Frame, FramePool, TimeBase, Yuv420p};
use wmedia_dsp::h264::Luma16;
use wmedia_h264::Slice;

#[derive(Default)]
pub(crate) struct Probe {
    restriction: Option<(usize, usize)>,
    pub(crate) costs: OnceLock<[u64; 4]>,
    sample: OnceLock<(Features, u128)>,
}

#[derive(Debug, PartialEq)]
struct Features {
    qp: u8,
    mv: [[i32; 2]; 2],
    sad: [u32; 3],
    correlation: f64,
}

impl Probe {
    pub(crate) fn list(&self, block: usize) -> Option<usize> {
        self.restriction.filter(|p| p.0 == block).map(|p| p.1)
    }

    pub(crate) fn observe(&self, qp: u8, mv: [[i32; 2]; 2], src: &Luma16, pred: &[Luma16; 2]) {
        let start = Instant::now();
        let mut sad = [0u32; 3];
        let (mut x, mut y, mut xx, mut yy, mut xy) = (0i64, 0i64, 0i64, 0i64, 0i64);
        for ((&s, &a), &b) in src
            .as_flattened()
            .iter()
            .zip(pred[0].as_flattened())
            .zip(pred[1].as_flattened())
        {
            let u = i64::from(s) - i64::from(a);
            let v = i64::from(s) - i64::from(b);
            let mean = (u16::from(a) + u16::from(b)).div_ceil(2) as u8;
            sad[0] += u32::from(s.abs_diff(a));
            sad[1] += u32::from(s.abs_diff(b));
            sad[2] += u32::from(s.abs_diff(mean));
            x += u;
            y += v;
            xx += u * u;
            yy += v * v;
            xy += u * v;
        }
        let denom = ((256 * xx - x * x) as f64 * (256 * yy - y * y) as f64).sqrt();
        let correlation = if denom > 0.0 {
            (256 * xy - x * y) as f64 / denom
        } else {
            0.0
        };
        self.sample
            .set((
                Features {
                    qp,
                    mv,
                    sad,
                    correlation,
                },
                start.elapsed().as_nanos(),
            ))
            .unwrap();
    }
}

fn picture(
    enc: &mut H264Encoder,
    frame: &Frame<Yuv420p>,
    anchor: &Recipe,
    qp: u8,
    b: bool,
) -> Vec<u8> {
    enc.rate = rate::Controller::new(RateControl::Cqp(qp), enc.period).unwrap();
    enc.replay.targets.clear();
    let (kind, offset, analysis) = if b {
        (
            Slice::Bidirectional(enc.next_reference),
            1,
            Analysis::Bidirectional(Branch::Flat, None, None),
        )
    } else {
        (
            Slice::Predicted(enc.next_reference),
            2,
            Analysis::Anchor {
                following_b: None,
                search: enc.effective_motion_tuning(),
                temporal: None,
                path: None,
                stationary: false,
                startup_delta: 0,
            },
        )
    };
    let packet = enc
        .encode(frame, kind, 0, anchor.display + offset, analysis)
        .unwrap();
    assert_eq!(enc.last_qp(), Some(qp));
    packet.data.to_vec()
}

fn prefix(
    frames: &[Recipe],
    w: &Window,
    input: &mut File,
    tb: TimeBase,
    control: &mut File,
    pool: &mut FramePool<Yuv420p>,
) -> (H264Encoder, Vec<u8>, Vec<u8>) {
    let pts = frames[w.anchor].pts;
    let root = frames[w.start].pts;
    let mut check = vec![0; BYTES];
    let mut enc = encoder(tb);
    let mut stream = Vec::new();
    let mut pixels = vec![0; (pts + 3 - root) * BYTES];
    let mut seen = vec![false; pts + 1 - root];
    // A B displayed before the anchor may follow it in decode order.
    for f in frames[w.start..].iter().take_while(|f| f.pts <= pts) {
        let offset = (f.pts * BYTES) as u64;
        input.seek(SeekFrom::Start(offset)).unwrap();
        let frame = read_frame(input, pool, tb, f.pts);
        let packet = encode(&mut enc, &frame, f, None);
        assert!(packet == f.packet);
        stream.extend_from_slice(&packet);
        let pos = f.pts - root;
        assert!(!std::mem::replace(&mut seen[pos], true));
        let dst = &mut pixels[pos * BYTES..][..BYTES];
        copy_pixels(&enc, dst);
        control.seek(SeekFrom::Start(offset)).unwrap();
        control.read_exact(&mut check).unwrap();
        assert!(dst == check);
    }
    assert!(seen.into_iter().all(|x| x));

    (enc, stream, pixels)
}

pub(super) fn run(
    frames: &[Recipe],
    windows: &[Window],
    input: &mut File,
    tb: TimeBase,
    out: &Path,
) {
    let mut control = File::open(out.join("control.yuv")).unwrap();
    let mut table = File::create(out.join("sharing.csv")).unwrap();
    writeln!(
        table,
        "pts,block,qp,price_q8,target,px,py,fx,fy,past_sad,future_sad,blend_sad,correlation,\
         past_bits,past_sse,future_bits,future_sse,both_bits,both_sse,feature_ns"
    )
    .unwrap();
    let mut pool = FramePool::new(size(), 3).unwrap();
    for w in windows {
        let r = &frames[w.anchor];
        let pts = r.pts;
        let root = frames[w.start].pts;
        assert!(w.horizon >= 2 && pts + 2 < r.admitted);
        let (mut enc, mut stream, mut pixels) =
            prefix(frames, w, input, tb, &mut control, &mut pool);
        input
            .seek(SeekFrom::Start(((pts + 1) * BYTES) as u64))
            .unwrap();
        let b = read_frame(input, &mut pool, tb, pts + 1);
        let future = read_frame(input, &mut pool, tb, pts + 2);
        stream.extend(picture(&mut enc, &future, r, r.qp, false));
        let pos = (pts + 1 - root) * BYTES;
        copy_pixels(&enc, &mut pixels[pos + BYTES..]);
        let mut original = None;
        let mut trial = |restriction| {
            enc.replay.probe = Some(Probe {
                restriction,
                ..Default::default()
            });
            let packet = picture(&mut enc, &b, r, r.qp, true);
            let dst = &mut pixels[pos..pos + BYTES];
            copy_pixels(&enc, dst);
            if restriction.is_none() {
                assert!(original.get_or_insert_with(|| dst.to_vec()).as_slice() == dst);
            }
            let err = sse(&b, dst);
            let mut bitstream = stream.clone();
            bitstream.extend_from_slice(&packet);
            verify(bitstream, pixels.clone());
            (
                packet,
                err,
                enc.replay.probe.take().unwrap().sample.into_inner(),
            )
        };
        let (base, base_sse, _) = trial(None);
        for &block in &w.blocks {
            let (past, past_sse, left) = trial(Some((block, 0)));
            let (future, future_sse, right) = trial(Some((block, 1)));
            let (f, ns) = left.unwrap();
            assert_eq!(f, right.unwrap().0);
            let [[px, py], [fx, fy]] = f.mv;
            let [p, q, blend] = f.sad;
            writeln!(
                table,
                "{pts},{block},{},{},{},{px},{py},{fx},{fy},{p},{q},{blend},{},\
                 {},{past_sse},{},{future_sse},{},{base_sse},{ns}",
                r.qp,
                Picture::bit_price(r.qp),
                f.qp,
                f.correlation,
                past.len() * 8,
                future.len() * 8,
                base.len() * 8
            )
            .unwrap();
        }
        let (repeat, err, _) = trial(None);
        assert!(repeat == base && err == base_sse);
        eprintln!(
            "verified sharing {pts} pictures={}",
            (pts + 3 - root) * (2 + w.blocks.len() * 2)
        );
    }
}

#[test]
fn centered_residuals_and_rounded_blend() {
    let src = [[100; 16]; 16];
    let a = std::array::from_fn(|i| [80 + i as u8; 16]);
    let b = std::array::from_fn(|i| [119 - i as u8; 16]);
    for (other, expected) in [(a, 1.0), (b, -1.0), (src, 0.0)] {
        let p = Probe::default();
        p.observe(30, [[0; 2]; 2], &src, &[a, other]);
        let f = p.sample.get().unwrap();
        assert_eq!(f.0.correlation, expected);
        if expected == -1.0 {
            assert_eq!(f.0.sad[2], 0);
        }
    }
}

// Compare one P and its dependent B at a fixed bit price. Never feed outcome
// labels back into search. Recreate the verified prefix for each reference.
pub(super) fn joint(
    frames: &[Recipe],
    windows: &[Window],
    input: &mut File,
    tb: TimeBase,
    out: &Path,
) {
    let mut control = File::open(out.join("control.yuv")).unwrap();
    let mut groups = File::create(out.join("groups.csv")).unwrap();
    let mut probes = File::create(out.join("directions.csv")).unwrap();
    writeln!(
        groups,
        "pts,qp,price_q8,structural,direction,p_qp,p_bits,p_sse,b_bits,b_sse"
    )
    .unwrap();
    writeln!(
        probes,
        "pts,block,base_bits,base_sse,d_bits,d_sse,base_q16,past_q16,future_q16,blend_q16"
    )
    .unwrap();
    let mut pool = FramePool::new(size(), 3).unwrap();
    for w in windows {
        let r = &frames[w.anchor];
        let pts = r.pts;
        let root = frames[w.start].pts;
        assert!(r.qp > 0 && w.horizon >= 2 && pts + 2 < r.admitted);
        let pos = (pts + 1 - root) * BYTES;
        let price = Picture::bit_price(r.qp);
        let mut verified = 0;
        for structural in [0, 16] {
            for p_qp in [r.qp, r.qp - 1] {
                let (mut enc, mut stream, mut pixels) =
                    prefix(frames, w, input, tb, &mut control, &mut pool);
                input
                    .seek(SeekFrom::Start(((pts + 1) * BYTES) as u64))
                    .unwrap();
                let b = read_frame(input, &mut pool, tb, pts + 1);
                let future = read_frame(input, &mut pool, tb, pts + 2);
                enc.tuning.structural_rdo = structural;
                let p = picture(&mut enc, &future, r, p_qp, false);
                let p_bits = p.len() * 8;
                stream.extend(p);
                copy_pixels(&enc, &mut pixels[pos + BYTES..]);
                let p_sse = sse(&future, &pixels[pos + BYTES..]);
                let mut trial = |direction, block: Option<usize>| {
                    enc.tuning.b_prediction.direction_rdo = direction;
                    enc.replay.probe = Some(Probe {
                        restriction: block.map(|i| (i, 2)),
                        ..Default::default()
                    });
                    let packet = picture(&mut enc, &b, r, r.qp, true);
                    let dst = &mut pixels[pos..pos + BYTES];
                    copy_pixels(&enc, dst);
                    let err = sse(&b, dst);
                    let mut bitstream = stream.clone();
                    bitstream.extend_from_slice(&packet);
                    verify(bitstream, pixels.clone());
                    verified += pts + 3 - root;
                    let costs = enc.replay.probe.take().unwrap().costs.into_inner();
                    assert_eq!(costs.is_some(), block.is_some());
                    (packet, err, costs)
                };
                let (base, base_sse, _) = trial(false, None);
                let (d, d_sse, _) = trial(true, None);
                let base_bits = base.len() * 8;
                for (direction, bits, err) in [(0, base_bits, base_sse), (1, d.len() * 8, d_sse)] {
                    writeln!(groups,"{pts},{},{price},{structural},{direction},{p_qp},{p_bits},{p_sse},{bits},{err}",r.qp).unwrap();
                }
                if structural == 0 && p_qp == r.qp {
                    for &block in &w.blocks {
                        let (packet, err, costs) = trial(false, Some(block));
                        let [old, past, future, blend] = costs.unwrap();
                        writeln!(probes,"{pts},{block},{base_bits},{base_sse},{},{err},{old},{past},{future},{blend}",packet.len()*8).unwrap();
                    }
                }
                let (repeat, err, _) = trial(false, None);
                assert!(repeat == base && err == base_sse);
            }
        }
        eprintln!("verified joint {pts} pictures={verified}");
    }
}

pub(super) fn estimates(
    frames: &[Recipe],
    windows: &[Window],
    input: &mut File,
    tb: TimeBase,
    out: &Path,
) {
    let mut control = File::open(out.join("control.yuv")).unwrap();
    let mut table = File::create(out.join("estimate.csv")).unwrap();
    writeln!(
        table,
        "pts,structural,p_qp,p_bits,p_sse,z_q8,t_q8,p_ns,z_ns,t_ns,edge_q8,texture_q8,weights_ns"
    )
    .unwrap();
    let mut pool = FramePool::new(size(), 3).unwrap();
    for w in windows {
        let r = &frames[w.anchor];
        let pts = r.pts;
        let pos = (pts - frames[w.start].pts) * BYTES;
        assert!(w.horizon >= 2 && pts + 2 < r.admitted);
        for structural in [0, 16] {
            for qp in [r.qp, r.qp - 1] {
                let (mut enc, _, mut pixels) =
                    prefix(frames, w, input, tb, &mut control, &mut pool);
                input
                    .seek(SeekFrom::Start(((pts + 1) * BYTES) as u64))
                    .unwrap();
                let b = read_frame(input, &mut pool, tb, pts + 1);
                let future = read_frame(input, &mut pool, tb, pts + 2);
                enc.tuning.structural_rdo = structural;
                let start = Instant::now();
                let packet = picture(&mut enc, &future, r, qp, false);
                let p_ns = start.elapsed().as_nanos();
                let (past, recon) = pixels[pos..].split_at_mut(BYTES);
                let recon = &mut recon[..BYTES];
                copy_pixels(&enc, recon);
                let plane = b.view().plane(0).unwrap();
                assert_eq!(plane.stride, 1920);
                let [z, t, z_ns, t_ns] =
                    super::tpl::dependent(plane.data, past, recon, r.qp, Picture::bit_price(r.qp));
                let start = Instant::now();
                let [edge, texture] = super::tpl::weighted(plane.data, past, recon);
                let weights_ns = start.elapsed().as_nanos();
                writeln!(
                    table,
                    "{pts},{structural},{qp},{},{},{z},{t},{p_ns},{z_ns},{t_ns},{edge},{texture},{weights_ns}",
                    packet.len() * 8,
                    sse(&future, recon)
                )
                .unwrap();
            }
        }
    }
}
