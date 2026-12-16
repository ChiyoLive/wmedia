//! GTE diagnostics. Enumerate a tiny closed window or replay Live decisions.
//! Test-only access lets us vary CQP without adding a production control.
mod live;
pub(crate) use live::Probe;

use std::sync::atomic::{AtomicU64, Ordering};
static CHECKED: [[AtomicU64; 2]; 3] = [const { [const { AtomicU64::new(0) }; 2] }; 3];

pub(crate) fn check_diamond(
    batch: &wmedia_dsp::h264::Diamond,
    full: [u16; 4],
    limit: u32,
    step: i32,
) {
    use wmedia_dsp::h264::Diamond;
    let rejected = match batch {
        Diamond::Rejected => {
            assert!(full.iter().all(|&s| u32::from(s) > limit));
            true
        }
        Diamond::Costs(scores) => {
            assert_eq!(scores, &full);
            false
        }
    };
    CHECKED[(step / 4).ilog2() as usize][usize::from(rejected)].fetch_add(1, Ordering::Relaxed);
}

#[derive(Default)]
pub(crate) struct Replay {
    pub seeds: Option<crate::picture::seeds::Panel>,
    pub probe: Option<Probe>,
    pub targets: Vec<u8>,
    pub decision: Option<(wmedia_h264::Slice, u32, bool, u8)>,
}

pub(crate) struct Preview {
    pub benefit: Vec<u32>,
    pub motion: Vec<Option<[i8; 2]>>,
}

use super::{CodingTools, Entropy, H264Encoder, RateControl, rate};
use std::io::Write;
use std::process::{Command, Stdio};
use wmedia_core::{Encoder, Frame, FramePool, Output, Session, TimeBase, Video, Yuv420p};

const BASE: u8 = 28;
const CHOICES: [u8; 3] = [25, BASE, 31];
const DECISIONS: usize = 4;
const FRAMES: usize = DECISIONS + 2;
type Plan = [u8; DECISIONS];

// An opaque panel moves aside, revealing either still or translating detail.
fn sequence(pan: usize) -> Vec<Frame<Yuv420p>> {
    let side = 64.try_into().unwrap();
    let mut pool = FramePool::new(
        Video {
            width: side,
            height: side,
        },
        FRAMES,
    )
    .unwrap();
    (0..FRAMES)
        .map(|t| {
            let mut frame = pool.try_acquire().unwrap();
            for (i, w) in [64, 32, 32].into_iter().enumerate() {
                let (data, stride) = frame.plane_mut(i).unwrap();
                let scale = 64 / w;
                for y in 0..w {
                    for x in 0..w {
                        let u = scale * x + t * pan;
                        let v = scale * y;
                        data[y * stride + x] = if scale * x < 40usize.saturating_sub(12 * t) {
                            [48, 128, 128][i]
                        } else {
                            (32 + (u * 7 + v * 11 + (u ^ v) * (i + 1)) % 192) as u8
                        };
                    }
                }
            }
            frame.freeze()
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Cost {
    sse: u64,
    bits: u64,
}

impl Cost {
    fn score(self, lambda: u64) -> u64 {
        self.sse + lambda * self.bits
    }
}

#[derive(Default, PartialEq, Eq)]
struct Trace {
    cumulative: [Cost; FRAMES],
    stream: Vec<u8>,
    pixels: Vec<u8>,
}

fn replay(input: &[Frame<Yuv420p>], plan: Plan) -> Trace {
    let tb = TimeBase::new(1, 60).unwrap();
    let tools = CodingTools {
        entropy: Entropy::Cabac,
        subpixel: true,
        mode_decision: true,
        variance_aq: false,
    };
    let mut enc = H264Encoder::with_tools(
        input[0].view().size(),
        tb,
        tb,
        FRAMES as u32,
        RateControl::Cqp(BASE),
        tools,
    )
    .unwrap();
    let mut trace = Trace::default();
    let mut total = Cost::default();
    // Identical IDR at entry. A fixed-QP P tail charges each path for the
    // reference it leaves behind. No dependencies survive the end of stream.
    for (t, qp) in [BASE].into_iter().chain(plan).chain([BASE]).enumerate() {
        // CQP carries no buffer credit or cross-picture rate feedback.
        enc.rate = rate::Controller::new(RateControl::Cqp(qp), tb).unwrap();
        enc.send(input[t].clone()).unwrap();
        let Output::Ready(packet) = enc.receive().unwrap() else {
            panic!()
        };
        assert_eq!(enc.last_qp(), Some(qp));
        assert_eq!(packet.flags.random_access, t == 0);
        trace.stream.extend_from_slice(&packet.data);
        total.bits += packet.data.len() as u64 * 8;
        for (i, recon) in enc.reconstruction().unwrap().into_iter().enumerate() {
            let src = input[t].view().plane(i).unwrap();
            let w = [64, 32, 32][i];
            for y in 0..w {
                let a = &src.data[y * src.stride..][..w];
                let b = &recon.data[y * recon.stride..][..w];
                trace.pixels.extend_from_slice(b);
                for (&x, &y) in a.iter().zip(b) {
                    total.sse += u64::from(x.abs_diff(y)).pow(2);
                }
            }
        }
        trace.cumulative[t] = total;
    }
    enc.finish().unwrap();
    assert!(matches!(enc.receive(), Ok(Output::End)));
    trace
}

type Table = std::collections::BTreeMap<Plan, [Cost; FRAMES]>;

// Simulate beam search on recorded prefixes. A partial plan can read only
// the pictures it has already encoded. Equal scores favor lower QPs.
fn beam(table: &Table, lambda: u64, width: usize) -> Plan {
    let mut keep = vec![[BASE; DECISIONS]];
    for i in 0..DECISIONS {
        let mut next = Vec::new();
        for mut plan in keep {
            for qp in CHOICES {
                plan[i] = qp;
                next.push(plan);
            }
        }
        next.sort_unstable_by_key(|p| (table[p][i + 1].score(lambda), *p));
        next.truncate(width);
        keep = next;
    }
    keep.into_iter()
        .min_by_key(|p| (table[p][FRAMES - 1].score(lambda), *p))
        .unwrap()
}

#[test]
fn identical_replay_and_causal_prefix() {
    let input = sequence(2);
    let control = replay(&input, [BASE; DECISIONS]);
    assert!(control == replay(&input, [BASE; DECISIONS]));
    let other = replay(&input, [BASE, BASE, 25, 31]);
    let bytes = control.cumulative[2].bits as usize / 8;
    assert_eq!(control.cumulative[..3], other.cumulative[..3]);
    assert_eq!(control.stream[..bytes], other.stream[..bytes]);
}

#[test]
#[ignore = "offline GTE-0 sweep requires external ffmpeg"]
fn window_qp() {
    println!("\npan,lambda,policy,p1,p2,p3,p4,bits,sse,cost,gap");
    for pan in [0, 2] {
        let input = sequence(pan);
        let mut table = Table::new();
        let mut stream = Vec::new();
        let mut pixels = Vec::new();
        for mut index in 0..CHOICES.len().pow(DECISIONS as u32) {
            let plan = std::array::from_fn(|_| {
                let qp = CHOICES[index % CHOICES.len()];
                index /= CHOICES.len();
                qp
            });
            let trace = replay(&input, plan);
            assert!(table.insert(plan, trace.cumulative).is_none());
            stream.extend(trace.stream);
            pixels.extend(trace.pixels);
        }
        verify(stream, pixels);
        // The suffix at BASE in beam() must never affect a prefix score.
        for (plan, costs) in &table {
            for i in 0..DECISIONS {
                let mut prefix = *plan;
                prefix[i..].fill(BASE);
                assert_eq!(costs[i], table[&prefix][i]);
            }
        }
        for lambda in [17, 34, 68] {
            let score = |p: &Plan| table[p][FRAMES - 1].score(lambda);
            let best = *table.keys().min_by_key(|&p| score(p)).unwrap();
            // Control for improvements obtainable by just changing one QP.
            let uniform = CHOICES
                .map(|q| [q; DECISIONS])
                .into_iter()
                .min_by_key(score)
                .unwrap();
            assert_eq!(beam(&table, lambda, table.len()), best);
            for (name, plan) in [
                ("fixed", [BASE; DECISIONS]),
                ("uniform", uniform),
                ("greedy", beam(&table, lambda, 1)),
                ("beam2", beam(&table, lambda, 2)),
                ("exact", best),
            ] {
                let [a, b, c, d] = plan;
                let Cost { bits, sse } = table[&plan][FRAMES - 1];
                let cost = score(&plan);
                let gap = cost - score(&best);
                println!("{pan},{lambda},{name},{a},{b},{c},{d},{bits},{sse},{cost},{gap}");
            }
        }
    }
}

fn verify(stream: Vec<u8>, pixels: Vec<u8>) {
    let mut child = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-xerror",
            "-err_detect",
            "explode",
            "-f",
            "h264",
            "-i",
            "pipe:0",
            "-fps_mode",
            "passthrough",
            "-pix_fmt",
            "yuv420p",
            "-f",
            "rawvideo",
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || stdin.write_all(&stream));
    let output = child.wait_with_output().unwrap();
    writer.join().unwrap().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout.len(), pixels.len());
    assert!(output.stdout == pixels, "decoder reconstruction mismatch");
}
