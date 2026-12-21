//! Frame parallelism within the existing lookahead budget. References form
//! a DAG in decoding order. Only the submitting thread advances the DPB or
//! spends rate credit. A worker never waits for another picture to finish.

use super::{Inputs, Job, Layout, Plan, Work};
use crate::{
    Branch, Error, Picture, References,
    lookahead::OwnedMotion,
    rate::Controller,
    tuning::{BPrediction, VbvSkip},
};
use rayon_core::ThreadPool;
use std::{
    collections::VecDeque,
    sync::{Arc, Condvar, Mutex, OnceLock},
};
use wmedia_core::{
    Bytes, Frame, Packet, PacketFlags, PacketTiming, Plane, StreamDesc, Video, Yuv420p,
};
use wmedia_h264::{Slice, nal};

struct Task {
    input: Arc<Input>,
    job: Job,
    refs: ReferencesInUse,
    buffers: Arc<Buffers>,
    stream: Arc<StreamDesc<Video>>,
}

// Resolve the graph on a panicking worker too. The caller sees a codec
// error and can release or reset the session.
fn guarded<T>(f: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(Err(Error::Range))
}

struct Waiting {
    remaining: usize,
    task: Option<Box<Task>>,
    children: Vec<Arc<Node>>,
}

struct Node {
    pool: Arc<ThreadPool>,
    waiting: Mutex<Waiting>,
    ready: Condvar,
    result: OnceLock<Result<Rendered, Error>>,
}

impl Node {
    fn schedule(pool: Arc<ThreadPool>, parents: &ReferencesInUse, task: Task) -> Arc<Self> {
        let node = Arc::new(Self {
            pool,
            waiting: Mutex::new(Waiting {
                // A final release by the submitter closes registration.
                remaining: 1,
                task: Some(Box::new(task)),
                children: Vec::new(),
            }),
            ready: Condvar::new(),
            result: OnceLock::new(),
        });
        {
            let mut waiting = node.waiting.lock().unwrap();
            for parent in parents.iter().flatten() {
                let mut list = parent.waiting.lock().unwrap();
                if parent.result.get().is_none() {
                    list.children.push(node.clone());
                    waiting.remaining += 1;
                }
            }
        }
        node.release();
        node
    }

    fn release(self: &Arc<Self>) {
        let task = {
            let mut waiting = self.waiting.lock().unwrap();
            waiting.remaining -= 1;
            if waiting.remaining > 0 {
                return;
            }
            waiting.task.take().expect("single launch")
        };
        let node = self.clone();
        self.pool.spawn_fifo(move || {
            if let Err(e) = guarded(|| task.start(node.clone())) {
                node.complete(Err(e));
            }
        });
    }

    fn complete(&self, result: Result<Rendered, Error>) {
        let children = {
            let mut waiting = self.waiting.lock().unwrap();
            let _ = self.result.set(result);
            std::mem::take(&mut waiting.children)
        };
        self.ready.notify_all();
        for child in children {
            child.release();
        }
    }

    fn get(&self) -> Result<&Rendered, Error> {
        self.result
            .get()
            .expect("completed dependency")
            .as_ref()
            .map_err(|e| *e)
    }

    fn wait(&self) -> Result<&Rendered, Error> {
        if self.pool.current_thread_index().is_some() {
            // The user may call receive or reset inside the same pool,
            // including a single-worker pool. Keep helping its queue.
            while self.result.get().is_none() {
                rayon_core::yield_now();
            }
        } else if self.result.get().is_none() {
            let _guard = self
                .ready
                .wait_while(self.waiting.lock().unwrap(), |_| {
                    self.result.get().is_none()
                })
                .unwrap();
        }
        self.get()
    }
}

type ReferencesInUse = [Option<Arc<Node>>; 3];

#[derive(Default, Clone)]
struct Pictures {
    latest: Option<Arc<Node>>,
    older: Option<Arc<Node>>,
    middle: Option<Arc<Node>>,
}

impl Pictures {
    fn inputs(&self, job: Job) -> ReferencesInUse {
        let mut refs = [None, None, None];
        if !matches!(job.kind, Slice::Idr(_)) && job.branch != Branch::Left {
            refs[0] = self.latest.clone();
        }
        if matches!(
            job.references,
            References::Both | References::Bidirectional(_)
        ) && job.branch != Branch::Right
        {
            refs[1] = self.older.clone();
        }
        if matches!(job.branch, Branch::Left | Branch::Right) {
            refs[2] = self.middle.clone();
        }
        refs
    }

    fn advance(&mut self, job: Job, node: &Arc<Node>) {
        match job.kind {
            Slice::Idr(_) => {
                *self = Self {
                    latest: Some(node.clone()),
                    ..Self::default()
                }
            }
            Slice::Predicted(_) => {
                self.older = self.latest.replace(node.clone());
                self.middle = None;
            }
            Slice::Bidirectional(_) if job.branch == Branch::Middle => {
                self.middle = Some(node.clone())
            }
            _ => {}
        }
    }
}

// A picture returns to the session only after the last display or prediction
// reference has gone away. Layouts are fixed for the duration of the session.
#[derive(Default)]
struct Buffers {
    layouts: Vec<Layout>,
    spare: Mutex<Vec<Vec<Work>>>,
}

struct Rendered {
    buffers: Arc<Buffers>,
    bands: Vec<Work>,
    data: Bytes,
}

impl Drop for Rendered {
    fn drop(&mut self) {
        self.buffers
            .spare
            .lock()
            .unwrap()
            .push(std::mem::take(&mut self.bands));
    }
}

// Each band owns its work buffer. A worker that finishes a band can
// immediately pick up another picture. The final owner joins the margins
// and writes NAL units in slice order before releasing any dependants.
struct Batch {
    task: Box<Task>,
    parts: Vec<OnceLock<Result<Work, Error>>>,
}

impl Task {
    fn start(self: Box<Self>, node: Arc<Node>) -> Result<(), Error> {
        let spare = self.buffers.spare.lock().unwrap().pop();
        let mut bands = spare.unwrap_or_else(|| {
            self.buffers
                .layouts
                .iter()
                .copied()
                .map(Layout::allocate)
                .collect()
        });
        let last = bands.pop().ok_or(Error::Range)?;
        let index = bands.len();
        let batch = Arc::new(Batch {
            task: self,
            parts: (0..=index).map(|_| OnceLock::new()).collect(),
        });
        for (i, band) in bands.into_iter().enumerate() {
            let work = batch.clone();
            let owner = node.clone();
            node.pool.spawn_fifo(move || work.run(owner, i, band));
        }
        batch.run(node, index, last);
        Ok(())
    }

    fn encode(&self, index: usize, mut band: Work) -> Result<Work, Error> {
        let [a, b, c] = self.refs.each_ref().map(|r| {
            r.as_ref()
                .map(|p| p.get().map(|frame| &frame.bands[index].current))
                .transpose()
        });
        let inputs = Inputs {
            reference: a?,
            past: b?,
            middle: c?,
        };
        let frame = self.input.source.view();
        let path = self.input.path.as_ref().map(|p| p.view());
        let plan = Plan {
            frame: &frame,
            path: path.as_ref(),
            temporal: self.input.temporal.as_deref(),
            following_b: None,
            job: self.job,
        };
        band.scratch.prepared = false;
        band.encode(inputs, plan)?;
        Ok(band)
    }
}

impl Batch {
    fn run(self: Arc<Self>, node: Arc<Node>, index: usize, band: Work) {
        let part = guarded(|| self.task.encode(index, band));
        let _ = self.parts[index].set(part);
        // Every owner calls into_inner exactly once. Only the last takes
        // the buffers. Release its input before waking a caller that may
        // immediately need the same frame pool slot.
        if let Some(batch) = Arc::into_inner(self) {
            let result = guarded(move || batch.assemble());
            node.complete(result);
        }
    }

    fn assemble(self) -> Result<Rendered, Error> {
        let Task {
            input,
            job,
            buffers,
            stream,
            ..
        } = *self.task;
        let mut bands = self
            .parts
            .into_iter()
            .map(|part| part.into_inner().ok_or(Error::Range)?)
            .collect::<Result<Vec<_>, _>>()?;
        if input.header & 0x60 != 0 {
            for i in 1..bands.len() {
                let (above, below) = bands.split_at_mut(i);
                Picture::link_rows(&mut above[i - 1].current, &mut below[0].current);
            }
        }
        if input.retry.merge && job.split {
            Work::merge_skipped(bands.iter_mut(), job)?;
        }
        let mut data = if matches!(job.kind, Slice::Idr(_)) {
            stream.codec.init_data.to_vec()
        } else {
            Vec::new()
        };
        data.reserve(bands.iter().map(|b| b.rbsp.len() + 5).sum());
        for band in bands.iter().filter(|b| !b.rbsp.is_empty()) {
            nal::append_annex_b(&mut data, input.header, &band.rbsp)?;
        }
        Ok(Rendered {
            buffers,
            bands,
            data: data.into(),
        })
    }
}

/// Recompute decisions that depend on the quantizer for a VBV retry.
pub(crate) struct Retry {
    pub merge: bool,
    pub prediction: BPrediction,
    pub skip: Option<VbvSkip>,
    pub position: u32,
    pub interval: u32,
}

/// Immutable inputs retained until publication, including for a VBV retry.
pub(crate) struct Input {
    source: Frame<Yuv420p>,
    temporal: Option<Vec<i8>>,
    path: Option<OwnedMotion>,
    job: Job,
    header: u8,
    retry: Retry,
    nominal: u8,
    repeat_start: Option<u16>,
}

impl Input {
    pub(crate) fn new(
        source: &Frame<Yuv420p>,
        plan: Plan<'_>,
        header: u8,
        nominal: u8,
        retry: Retry,
        repeat_start: Option<u16>,
    ) -> Self {
        Self {
            source: source.clone(),
            temporal: plan.temporal.map(<[_]>::to_vec),
            path: plan.path.map(|p| p.owned()),
            job: plan.job,
            header,
            retry,
            nominal,
            repeat_start,
        }
    }

    fn reprice(&self, qp: u8, rate: &Controller) -> Job {
        let policy = &self.retry;
        Job {
            qp,
            b_prediction: policy.prediction.for_slice(qp),
            min_skip_mse: policy.skip.map_or(0, |s| {
                rate.skip_mse(qp, s, policy.position, policy.interval)
            }),
            ..self.job
        }
    }
}

struct Pending {
    timing: PacketTiming,
    input: Arc<Input>,
    qp: u8,
    node: Arc<Node>,
    retries: u32,
}

impl Pending {
    fn feedback(&self) -> u8 {
        if self.input.job.qp == self.qp {
            self.input.nominal
        } else {
            self.qp
        }
    }
}

// P anchors crossing a B group, ordinary P, still P, reference B,
// disposable B and flashes have very different costs at the same QP.
// An IDR uses the normal startup model and starts a fresh history.
impl Job {
    fn cost_class(self) -> Option<usize> {
        Some(match self.kind {
            Slice::Idr(_) => return None,
            Slice::Predicted(_) if self.paired_anchor => 0,
            Slice::Predicted(_) if self.stationary => 1,
            Slice::Predicted(_) => 2,
            Slice::Bidirectional(_) if self.branch == Branch::Middle => 3,
            Slice::Bidirectional(_) => 4,
            Slice::Disposable(_) => 5,
        })
    }
}

#[derive(Default)]
struct Costs {
    // Exponentially weighted packet bytes at a common quantizer.
    scaled: [u64; 6],
    age: [u8; 6],
    skipped: [bool; 6],
}

impl Costs {
    // Empirical rate slope of one doubling per four QP steps. Use Q12
    // factors for the fractional powers so scheduling is reproducible.
    fn scale(qp: u8) -> u64 {
        [4096, 4871, 5793, 6889][usize::from(qp % 4)] << (qp / 4)
    }

    fn observe(&mut self, p: &Pending, bytes: usize, skipped: bool) {
        let Some(i) = p.input.job.cost_class() else {
            *self = Self::default();
            return;
        };
        for a in &mut self.age {
            *a = a.saturating_add(1);
        }
        let sample = bytes as u64 * Self::scale(p.qp);
        self.scaled[i] = if self.scaled[i] == 0 {
            sample
        } else {
            (self.scaled[i] + sample + 1) >> 1
        };
        self.age[i] = 0;
        self.skipped[i] = skipped;
    }

    fn predict(&self, p: &Pending) -> Option<(usize, bool)> {
        let i = p.input.job.cost_class()?;
        // After three complete groups the last observation is stale.
        if self.scaled[i] == 0 || self.age[i] > 12 {
            return None;
        }
        let scale = Self::scale(p.qp);
        Some((
            ((self.scaled[i] + scale / 2) / scale).min(usize::MAX as u64) as usize,
            self.skipped[i],
        ))
    }
}

pub(crate) struct Pipeline {
    pub depth: usize,
    pub pool: Arc<ThreadPool>,
    stream: Arc<StreamDesc<Video>>,
    buffers: Arc<Buffers>,
    waiting: VecDeque<Pending>,
    planned: Pictures,
    committed: Pictures,
    costs: Costs,
    displayed: Option<Arc<Node>>,
}

impl Pipeline {
    pub fn new(encoder: &crate::H264Encoder, pool: Arc<ThreadPool>, depth: usize) -> Self {
        Self {
            depth,
            pool,
            stream: encoder.stream.clone(),
            buffers: Arc::new(Buffers {
                layouts: encoder.bands.iter().map(|b| b.work.layout).collect(),
                ..Buffers::default()
            }),
            waiting: VecDeque::new(),
            planned: Pictures::default(),
            committed: Pictures::default(),
            costs: Costs::default(),
            displayed: None,
        }
    }
    pub fn len(&self) -> usize {
        self.waiting.len()
    }

    // Replay predicted charges on a copy of the last *accepted*
    // controller. Never use worker completion order for rate decisions.
    // Stop prefetch at an unknown class until its first observation.
    pub fn projected(&self, mut rate: Controller) -> Option<Controller> {
        for pending in &self.waiting {
            let (expected, skip) = self.costs.predict(pending)?;
            let bytes = expected.min(rate.payload_limit(0));
            if !rate.accept_abr(
                bytes,
                pending.feedback(),
                skip,
                false,
                pending.input.repeat_start,
            ) {
                return None;
            }
        }
        Some(rate)
    }

    fn finish_work(&self) {
        for p in &self.waiting {
            let _ = p.node.wait();
        }
    }

    pub fn planes<'a>(&'a self, joined: &'a OnceLock<[Vec<u8>; 3]>) -> Option<[Plane<'a>; 3]> {
        let bands = &self.displayed.as_ref()?.get().ok()?.bands;
        let first = bands[0].current.planes();
        if bands.len() == 1 {
            return Some(first);
        }
        let data = joined.get_or_init(|| {
            std::array::from_fn(|i| {
                let mut out = Vec::new();
                for b in bands {
                    out.extend_from_slice(b.current.planes()[i].data);
                }
                out
            })
        });
        Some(std::array::from_fn(|i| Plane {
            data: &data[i],
            stride: first[i].stride,
        }))
    }

    pub fn submit(&mut self, timing: PacketTiming, input: Input) {
        let job = input.job;
        self.launch(timing, Arc::new(input), job, 0);
    }

    fn spawn(&self, parents: ReferencesInUse, input: &Arc<Input>, mut job: Job) -> Arc<Node> {
        // Actual credit is checked at the ordered commit below.
        job.limit = usize::MAX;
        let task = Task {
            job,
            refs: parents.clone(),
            input: input.clone(),
            buffers: self.buffers.clone(),
            stream: self.stream.clone(),
        };
        Node::schedule(self.pool.clone(), &parents, task)
    }

    fn launch(&mut self, timing: PacketTiming, input: Arc<Input>, job: Job, retries: u32) {
        let node = self.spawn(self.planned.inputs(job), &input, job);
        self.planned.advance(job, &node);
        self.waiting.push_back(Pending {
            input,
            timing,
            qp: job.qp,
            node,
            retries,
        });
    }

    fn retry(&mut self, rate: &Controller) -> Result<(), Error> {
        let first = self.waiting.front().unwrap();
        if first.qp == 51 {
            return Err(Error::BufferExceeded);
        }
        // Retry only the head until we know its actual size. A failed
        // disposable picture never invalidates work already in progress.
        let job = first.input.reprice((first.qp + 4).min(51), rate);
        let node = self.spawn(self.committed.inputs(job), &first.input, job);
        let pending = self.waiting.front_mut().unwrap();
        pending.node = node;
        pending.qp = job.qp;
        pending.retries += 1;
        Ok(())
    }

    fn rebuild(&mut self, rate: &Controller, qp: u8) {
        self.finish_work();
        self.planned = self.committed.clone();
        for p in std::mem::take(&mut self.waiting) {
            let job = p.input.reprice(qp.max(p.qp), rate);
            self.launch(p.timing, p.input, job, p.retries + 1);
        }
    }

    pub fn take(
        &mut self,
        rate: &mut Controller,
        #[cfg(feature = "residual-stats")] stats: &mut crate::PictureStats,
    ) -> Result<Option<(Packet<Video>, u8)>, Error> {
        let mut changed = false;
        loop {
            let Some(p) = self.waiting.front() else {
                return Ok(None);
            };
            let result = p.node.wait()?;
            let job = p.input.job;
            let idr = matches!(job.kind, Slice::Idr(_));
            if rate.is_abr() {
                let skip = result.bands.iter().all(|b| b.all_skip == Some(true));
                if !rate.accept_abr(
                    result.data.len(),
                    p.feedback(),
                    skip,
                    idr,
                    p.input.repeat_start,
                ) {
                    changed = p.input.header & 0x60 != 0;
                    self.retry(rate)?;
                    continue;
                }
                self.costs.observe(p, result.data.len(), skip);
            }
            #[cfg(feature = "residual-stats")]
            {
                *stats = crate::PictureStats {
                    bidirectional: matches!(job.kind, Slice::Bidirectional(_)),
                    reference: p.input.header & 0x60 != 0,
                    initial_qp: job.qp,
                    retries: p.retries,
                    ..Default::default()
                };
                for b in &result.bands {
                    b.current.collect_stats(stats);
                }
            }
            let packet = Packet {
                stream: self.stream.clone(),
                data: result.data.clone(),
                timing: p.timing,
                flags: PacketFlags { random_access: idr },
            };
            let accepted = self.waiting.pop_front().unwrap();
            self.committed.advance(job, &accepted.node);
            self.displayed = Some(accepted.node);
            if changed {
                // No descendant of a superseded reference may be published.
                self.rebuild(rate, accepted.qp);
            }
            return Ok(Some((packet, accepted.qp)));
        }
    }
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        self.finish_work();
    }
}
