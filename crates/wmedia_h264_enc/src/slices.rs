//! Each band owns its entropy state, neighbours and two reference buffers.
//! Only complete, budget-approved access units advance the reference pictures.
use crate::{CodingTools, Entropy, Error, Picture, Trial};
use wmedia_core::{FrameRef, Plane, Video, Yuv420p};
use wmedia_h264::{Slice, bits::BitWriter, independent_header, progressive_header};

enum Display {
    Anchor,
    Intermediate,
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
    neighbours: [usize; 2],
    pub rbsp: Vec<u8>,
}

#[derive(Clone, Copy)]
pub(super) struct Job<'a> {
    pub temporal: Option<&'a [i8]>,
    pub distances: Option<[usize; 2]>,
    pub frame: &'a FrameRef<'a, Yuv420p>,
    pub kind: Slice,
    pub poc: Option<u8>,
    pub tools: CodingTools,
    pub rdo: Option<crate::EncodingMode>,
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
                    reference: picture(),
                    rbsp: Vec::with_capacity(size.width.get() as usize),
                })
            })
            .collect()
    }

    pub fn high(&self) -> bool {
        self.current.high
    }

    pub fn clear_reorder(&mut self) {
        self.display = Display::Anchor;
        self.intermediate = None;
        self.scratch = Default::default();
        self.past = None;
    }

    // Until the first B picture, committing its future anchor leaves
    // the preceding anchor in current. Preserve it before starting the
    // trial. Later commits rotate all three buffers, including on a
    // return to IP coding. Retries must not rotate the anchors again.
    fn prepare_b(&mut self) {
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
        if b {
            self.prepare_b();
        }
        let reference = (!matches!(job.kind, Slice::Idr(_))).then_some(&self.reference);
        if job.prepare {
            if !b && let Some(r) = reference {
                self.current.prepare_motion(planes[0], r);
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
        if let Some(poc) = job.poc {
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
            self.current.encode_b(
                &mut writer,
                planes,
                self.past.as_deref().ok_or(Error::Range)?,
                &self.reference,
                job,
                &mut self.scratch,
            )?
        } else {
            self.current.encode(&mut writer, &frame, reference, job)?
        };
        self.rbsp = writer.finish_rbsp();
        if job.filter && matches!(trial, Trial::Complete { all_skip: false }) {
            self.current.filter();
        }
        Ok(trial)
    }

    // Retire the old anchor only on the final B. Earlier Bs need a
    // separate display slot so the next failed trial cannot overwrite
    // the last reconstruction or either motion reference.
    pub fn present_b(&mut self, more: bool) {
        let slot = if more {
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

    pub fn commit(bands: &mut [Self]) {
        for band in &mut *bands {
            band.display = Display::Anchor;
            std::mem::swap(&mut band.current, &mut band.reference);
            if let Some(past) = band.past.as_deref_mut() {
                std::mem::swap(&mut band.current, past);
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
    Band::commit(&mut bands);
    let past = pixels(&bands[0].reference);
    let future = pixels(&bands[0].current);
    Band::commit(&mut bands);
    let band = &mut bands[0];
    assert!(band.past.is_none());
    band.prepare_b();
    let work = pixels(&band.current);
    assert_ne!(work, past);
    assert_ne!(work, future);
    band.prepare_b();
    assert_eq!(pixels(&band.current), work);
    assert_eq!(pixels(band.past.as_ref().unwrap()), past);
    assert_eq!(pixels(&band.reference), future);
    band.present_b(true);
    assert_eq!(band.planes(false)[0].data.as_ptr(), work);
    band.prepare_b();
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
