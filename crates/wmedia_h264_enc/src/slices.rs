//! Each band owns its entropy state, neighbours and two reference buffers.
//! Only complete, budget-approved access units advance the reference pictures.
use crate::{CodingTools, Entropy, Error, Picture, References, Trial};
use wmedia_core::{FrameRef, Plane, Video, Yuv420p};
use wmedia_h264::{Slice, bits::BitWriter, independent_header, progressive_header};

enum Display {
    Anchor,
    Intermediate,
    Middle,
    Last,
}

pub(super) struct Band {
    top: usize,
    size: Video,
    first: u32,
    current: Picture,
    reference: Picture,
    past: Option<Box<Picture>>,
    scratch: crate::picture::Scratch,
    display: Display,
    intermediate: Option<Box<Picture>>,
    middle: Option<Box<Picture>>,
    neighbours: [usize; 2],
    pub rbsp: Vec<u8>,
}

#[derive(Clone, Copy)]
pub(super) struct Job<'a> {
    pub temporal: Option<&'a [i8]>,
    pub references: References,
    pub branch: crate::Branch,
    pub role: Option<wmedia_h264::PyramidRole>,
    pub frame: &'a FrameRef<'a, Yuv420p>,
    pub kind: Slice,
    pub poc: Option<u8>,
    pub tools: CodingTools,
    pub rdo: Option<crate::EncodingMode>,
    pub stationary: bool,
    pub search: crate::tuning::MotionTuning,
    pub b_prediction: crate::tuning::BPrediction,
    pub angular: bool,
    pub qp: u8,
    pub limit: usize,
    pub filter: bool,
    pub prepare: bool,
    pub split: bool,
}

impl Band {
    pub fn split(size: Video, count: std::num::NonZeroU8, high: bool) -> Result<Vec<Self>, Error> {
        let rows = size.height.get().div_ceil(16);
        let n = u32::from(count.get());
        if n > rows || n > 16 || (cfg!(target_arch = "wasm32") && n > 1) {
            return Err(Error::Range);
        }
        let dsp = wmedia_dsp::h264::DspFns::detect();
        let height = |i: u32| (16 * (rows * (i + 1) / n - rows * i / n)) as usize;
        (0..n)
            .map(|i| {
                let first_row = rows * i / n;
                let bottom = (16 * (rows * (i + 1) / n)).min(size.height.get());
                let band = Video {
                    width: size.width,
                    height: (bottom - 16 * first_row)
                        .try_into()
                        .map_err(|_| Error::Range)?,
                };
                let neighbours = [
                    if i > 0 { height(i - 1) } else { 0 },
                    if i + 1 < n { height(i + 1) } else { 0 },
                ];
                let picture = || {
                    let mut p = Picture::band(band, dsp, neighbours);
                    p.independent = n > 1;
                    p.high = high;
                    p
                };
                Ok(Self {
                    top: first_row as usize * 16,
                    size: band,
                    first: first_row * size.width.get().div_ceil(16),
                    current: picture(),
                    neighbours,
                    past: None,
                    scratch: Default::default(),
                    display: Display::Anchor,
                    intermediate: None,
                    middle: None,
                    reference: picture(),
                    rbsp: Vec::with_capacity(size.width.get() as usize),
                })
            })
            .collect()
    }

    // Always take the committed anchor, even if the last output was a B.
    pub fn anchor_luma(&self) -> (Plane<'_>, usize) {
        (self.reference.planes()[0], self.size.height.get() as usize)
    }

    pub fn high(&self) -> bool {
        self.current.high
    }

    pub fn clear_reorder(&mut self) {
        self.display = Display::Anchor;
        self.middle = None;
        self.intermediate = None;
        self.scratch = Default::default();
        self.past = None;
    }

    // Before the first use of two anchors, the older one still occupies
    // current. Move it out once, before any trial can overwrite it.
    // Subsequent rotation happens exclusively in commit.
    fn preserve_past(&mut self) {
        if self.past.is_none() {
            let mut work = Picture::band(
                self.size,
                wmedia_dsp::h264::DspFns::detect(),
                self.neighbours,
            );
            work.independent = self.current.independent;
            work.high = self.current.high;
            self.past = Some(Box::new(std::mem::replace(&mut self.current, work)));
        }
    }

    fn encode(&mut self, job: Job<'_>) -> Result<Trial, Error> {
        let [Some(y), Some(u), Some(v)] = [0, 1, 2].map(|i| job.frame.plane(i)) else {
            return Err(Error::Range);
        };
        let planes = [
            Plane {
                data: &y.data[self.top * y.stride..],
                stride: y.stride,
            },
            Plane {
                data: &u.data[(self.top / 2) * u.stride..],
                stride: u.stride,
            },
            Plane {
                data: &v.data[(self.top / 2) * v.stride..],
                stride: v.stride,
            },
        ];
        let frame = FrameRef::new(self.size, &planes).ok_or(Error::Range)?;
        let b = matches!(job.kind, Slice::Bidirectional(_));
        let reference = (!matches!(job.kind, Slice::Idr(_))).then_some(&self.reference);
        if job.prepare {
            self.current.search_policy = job.search;
            if !b && let Some(r) = reference {
                self.current.prepare_motion(planes[0], r, job.stationary);
            }
            if job.tools.variance_aq {
                self.current.prepare_aq(planes[0]);
                if let Some(map) = job.temporal {
                    self.current.apply_temporal(&map[self.first as usize..]);
                }
            }
        }
        let mut writer = BitWriter::with_buffer(std::mem::take(&mut self.rbsp));
        let cabac = job.tools.entropy == Entropy::Cabac;
        let older = if job.references == References::Both {
            Some(self.past.as_deref().ok_or(Error::Range)?)
        } else {
            None
        };
        if let Some(role) = job.role {
            wmedia_h264::pyramid_header(
                &mut writer,
                job.kind,
                job.qp,
                self.first,
                job.split,
                job.poc.ok_or(Error::Range)?,
                role,
            )?;
        } else if let (Some(_), Slice::Predicted(num)) = (older, job.kind) {
            wmedia_h264::two_reference_p_header(
                &mut writer,
                num,
                job.qp,
                self.first,
                job.split,
                job.poc,
            )?;
        } else if let Some(poc) = job.poc {
            wmedia_h264::reordered_header(
                &mut writer,
                job.kind,
                job.qp,
                self.first,
                job.split,
                poc,
            )?;
        } else if job.split {
            independent_header(&mut writer, job.kind, job.qp, cabac, self.first)?;
        } else {
            progressive_header(&mut writer, job.kind, job.qp, job.filter, cabac)?;
        }
        let trial = if b {
            let past = if job.branch == crate::Branch::Right {
                self.middle.as_deref()
            } else {
                self.past.as_deref()
            };
            let future = if job.branch == crate::Branch::Left {
                self.middle.as_deref().ok_or(Error::Range)?
            } else {
                &self.reference
            };
            self.current.encode_b(
                &mut writer,
                planes,
                past.ok_or(Error::Range)?,
                future,
                job,
                &mut self.scratch,
            )?
        } else {
            self.current
                .encode(&mut writer, &frame, reference, older, job)?
        };
        self.rbsp = writer.finish_rbsp();
        if job.filter && matches!(trial, Trial::Complete { all_skip: false }) {
            self.current.filter();
        }
        Ok(trial)
    }

    // Only the last B in single-reference mode can retire the old
    // anchor. Otherwise keep a separate slot for the displayed result.
    pub fn present_b(&mut self, keep_anchors: bool) {
        let slot = if keep_anchors {
            self.display = Display::Intermediate;
            self.intermediate.get_or_insert_with(|| {
                let mut work = Picture::band(
                    self.size,
                    wmedia_dsp::h264::DspFns::detect(),
                    self.neighbours,
                );
                work.independent = self.current.independent;
                work.high = self.current.high;
                Box::new(work)
            })
        } else {
            self.display = Display::Last;
            self.past.as_mut().expect("B reference pair")
        };
        std::mem::swap(&mut self.current, slot.as_mut());
    }

    pub fn commit_middle(bands: &mut [Self]) {
        for band in &mut *bands {
            band.present_b(true);
            std::mem::swap(&mut band.middle, &mut band.intermediate);
            band.display = Display::Middle;
        }
        for i in 1..bands.len() {
            let (above, below) = bands.split_at_mut(i);
            Picture::link_rows(
                above[i - 1].middle.as_mut().unwrap(),
                below[0].middle.as_mut().unwrap(),
            );
        }
    }
    pub fn commit(bands: &mut [Self], keep_previous: bool) {
        for band in &mut *bands {
            band.display = Display::Anchor;
            std::mem::swap(&mut band.current, &mut band.reference);
            if let Some(past) = band.past.as_deref_mut() {
                std::mem::swap(&mut band.current, past);
            } else if keep_previous {
                band.preserve_past();
            }
        }
        for i in 1..bands.len() {
            let (above, below) = bands.split_at_mut(i);
            Picture::link_rows(&mut above[i - 1].reference, &mut below[0].reference);
        }
    }

    pub fn planes(&self, disposable: bool) -> [Plane<'_>; 3] {
        if disposable {
            self.current.planes()
        } else {
            match self.display {
                Display::Anchor => self.reference.planes(),
                Display::Middle => self.middle.as_deref().expect("reference B").planes(),
                Display::Last => self.past.as_deref().expect("last B picture").planes(),
                Display::Intermediate => self
                    .intermediate
                    .as_deref()
                    .expect("intermediate B")
                    .planes(),
            }
        }
    }
}

fn merge(a: Trial, b: Trial) -> Trial {
    match (a, b) {
        (Trial::Complete { all_skip: a }, Trial::Complete { all_skip: b }) => {
            Trial::Complete { all_skip: a && b }
        }
        (Trial::OverBudget { early }, _) | (_, Trial::OverBudget { early }) => {
            Trial::OverBudget { early }
        }
    }
}

#[derive(Default)]
pub(super) struct Executor {
    #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
    pub pool: Option<std::sync::Arc<rayon_core::ThreadPool>>,
}

// Always entered through pool.install. The leftmost failure or over-budget
// trial wins regardless of which worker finishes first.
#[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
fn split_work(bands: &mut [Band], job: Job<'_>) -> Result<Trial, Error> {
    if let [band] = bands {
        return band.encode(job);
    }
    let (a, b) = bands.split_at_mut(bands.len() / 2);
    let (left, right) = rayon_core::join(|| split_work(a, job), || split_work(b, job));
    Ok(merge(left?, right?))
}

impl Executor {
    pub fn encode(&self, bands: &mut [Band], job: Job<'_>) -> Result<Trial, Error> {
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        if bands.len() > 1
            && let Some(pool) = &self.pool
        {
            return pool.install(|| split_work(bands, job));
        }
        let (first, others) = bands.split_first_mut().ok_or(Error::Range)?;
        if others.is_empty() {
            return first.encode(job);
        }
        std::thread::scope(|scope| {
            let mut workers = Vec::with_capacity(others.len());
            for band in others {
                workers.push(
                    std::thread::Builder::new()
                        .spawn_scoped(scope, move || band.encode(job))
                        .map_err(|_| Error::Range)?,
                );
            }
            let mut result = first.encode(job)?;
            for worker in workers {
                let next = worker.join().expect("slice worker panicked")?;
                result = merge(result, next);
            }
            Ok(result)
        })
    }
}

#[test]
fn first_b_trial_retains_both_anchors_across_retries() {
    let size = Video {
        width: 32.try_into().unwrap(),
        height: 32.try_into().unwrap(),
    };
    let mut bands = Band::split(size, 2.try_into().unwrap(), true).unwrap();
    let pixels = |p: &Picture| p.planes()[0].data.as_ptr();
    Band::commit(&mut bands, false);
    let past = pixels(&bands[0].reference);
    let future = pixels(&bands[0].current);
    assert!(bands[0].past.is_none());
    Band::commit(&mut bands, true);
    let band = &mut bands[0];
    let work = pixels(&band.current);
    assert_ne!(work, past);
    assert_ne!(work, future);
    band.preserve_past();
    assert_eq!(pixels(&band.current), work);
    assert_eq!(pixels(band.past.as_ref().unwrap()), past);
    assert_eq!(pixels(&band.reference), future);
    band.present_b(true);
    assert_eq!(band.planes(false)[0].data.as_ptr(), work);
    band.preserve_past();
    assert_eq!(pixels(band.past.as_ref().unwrap()), past);
    assert_eq!(pixels(&band.reference), future);
    let last = pixels(&band.current);
    assert_ne!(last, work);
    band.present_b(false);
    assert_eq!(band.planes(false)[0].data.as_ptr(), last);
    band.clear_reorder();
    assert!(band.intermediate.is_none());
    assert!(band.past.is_none());
    assert_eq!(band.planes(false)[0].data.as_ptr(), future);
}

#[test]
fn dual_references_survive_final_b_and_rotate_only_on_commit() {
    let size = Video {
        width: 32.try_into().unwrap(),
        height: 32.try_into().unwrap(),
    };
    let mut bands = Band::split(size, 1.try_into().unwrap(), true).unwrap();
    let pixels = |p: &Picture| p.planes()[0].data.as_ptr();
    Band::commit(&mut bands, false);
    let idr = pixels(&bands[0].reference);
    Band::commit(&mut bands, true);
    let recent = pixels(&bands[0].reference);
    let b = &mut bands[0];
    b.preserve_past();
    let display = pixels(&b.current);
    b.present_b(true);
    for _ in 0..2 {
        b.preserve_past();
        assert_eq!(pixels(b.past.as_deref().unwrap()), idr);
        assert_eq!(pixels(&b.reference), recent);
        assert_eq!(b.planes(false)[0].data.as_ptr(), display);
    }
    Band::commit(&mut bands, true);
    assert_eq!(pixels(bands[0].past.as_deref().unwrap()), recent);
    Band::commit(&mut bands, false);
    assert_ne!(pixels(&bands[0].reference), recent);
}
