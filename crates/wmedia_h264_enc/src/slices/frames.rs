//! Frame parallelism within the existing lookahead budget. References form
//! a DAG in decoding order. Only the submitting thread advances the DPB or
//! spends rate credit. A worker never waits for another picture to finish.

use super::{Inputs, Job, Layout, Plan, Work};
use crate::headers::Slice;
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
use wmedia_h264::ParameterSets;

struct Task {
    input: Arc<Input>,
    job: Job,
    refs: ReferencesInUse,
    stream: Arc<StreamDesc<Video>>,
    sets: Arc<ParameterSets>,
}

// Resolve the graph on a panicking worker too. The caller sees a codec
// error and can release or reset the session.
fn guarded<T>(f: impl FnOnce() -> Result<T, Error>) -> Result<T, Error> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(Err(Error::Internal))
}

// Each prediction consumes its own band plus the neighbour rows copied
// into its margins. Register dependencies per band, separately from the
// ordered access-unit result. The submitter owns one initial dependency
// per band until it has visited every input.
struct Gate {
    parents: usize,
    children: Vec<Arc<Node>>,
    encoded: Option<Result<Work, Error>>,
    edges: usize,
}

impl Gate {
    fn new_set(count: usize, reference: bool) -> Vec<Self> {
        (0..count)
            .map(|i| Gate {
                parents: 1,
                children: Vec::new(),
                encoded: None,
                edges: if reference {
                    usize::from(i != 0) + usize::from(i + 1 < count)
                } else {
                    0
                },
            })
            .collect()
    }

    // One arrival can publish the current band and either neighbour.
    fn finish(
        gates: &mut [Self],
        index: usize,
        value: Result<Work, Error>,
        mut publish: impl FnMut(usize, Result<Work, Error>, Vec<Arc<Node>>),
    ) {
        let lo = index.saturating_sub(1);
        let hi = (index + 1).min(gates.len() - 1);
        gates[index].encoded = Some(value);
        if gates[index].edges != 0 {
            // The second side to finish resolves an edge exactly once.
            // Failure still resolves the dependency and is reported in
            // packet order. In particular, reset cannot wait on an edge
            // whose other side encountered a codec error.
            for edge in lo..hi {
                let (before, after) = gates.split_at_mut(edge + 1);
                let (top, bottom) = (&mut before[edge], &mut after[0]);
                if let (Some(a), Some(b)) = (&mut top.encoded, &mut bottom.encoded) {
                    if let (Ok(above), Ok(below)) = (a.as_mut(), b.as_mut())
                        && let Err(e) = guarded(|| {
                            Picture::link_rows(&mut above.current, &mut below.current);
                            Ok(())
                        })
                    {
                        *a = Err(e);
                        *b = Err(e);
                    }
                    top.edges -= 1;
                    bottom.edges -= 1;
                }
            }
        }
        for (i, gate) in gates.iter_mut().enumerate().take(hi + 1).skip(lo) {
            if gate.edges == 0
                && let Some(band) = gate.encoded.take()
            {
                publish(i, band, std::mem::take(&mut gate.children));
            }
        }
    }
}

struct Waiting {
    task: Option<Arc<Task>>,
    gates: Vec<Gate>,
    remaining: usize,
}

// Return a band to the session only after its last consumer has let go.
// Reuse storage by layout and allocate lazily on the encoding worker.
struct Storage {
    layout: Layout,
    spare: Mutex<Vec<Work>>,
}

struct Node {
    pool: Arc<ThreadPool>,
    buffers: Arc<[Storage]>,
    waiting: Mutex<Waiting>,
    ready: Condvar,
    bands: Vec<OnceLock<Result<Work, Error>>>,
    result: OnceLock<Result<Bytes, Error>>,
}

impl Drop for Node {
    fn drop(&mut self) {
        for (slot, storage) in self.bands.iter_mut().zip(self.buffers.iter()) {
            if let Some(Ok(work)) = slot.take() {
                storage.spare.lock().unwrap().push(work);
            }
        }
    }
}

impl Node {
    fn schedule(pool: Arc<ThreadPool>, buffers: Arc<[Storage]>, task: Task) -> Arc<Self> {
        let count = buffers.len();
        let reference = task.input.header & 0x60 != 0;
        let gates = Gate::new_set(count, reference);
        let task = Arc::new(task);
        let node = Arc::new(Self {
            pool,
            buffers,
            waiting: Mutex::new(Waiting {
                task: Some(task.clone()),
                gates,
                remaining: count,
            }),
            ready: Condvar::new(),
            bands: (0..count).map(|_| OnceLock::new()).collect(),
            result: OnceLock::new(),
        });
        {
            let mut pending = node.waiting.lock().unwrap();
            for parent in task.refs.iter().flatten() {
                // Only lock towards ancestors. A completing parent drops
                // this lock before notifying any descendants.
                let mut links = parent.waiting.lock().unwrap();
                for (i, gate) in links.gates.iter_mut().enumerate() {
                    if parent.bands[i].get().is_none() {
                        gate.children.push(node.clone());
                        pending.gates[i].parents += 1;
                    }
                }
            }
        }
        drop(task);
        // Start the bottom band first. A finished top band can already
        // be the first band released on the next picture.
        for i in (0..count).rev() {
            node.release(i);
        }
        node
    }

    fn release(self: &Arc<Self>, index: usize) {
        let task = {
            let mut waiting = self.waiting.lock().unwrap();
            let gate = &mut waiting.gates[index];
            gate.parents -= 1;
            if gate.parents != 0 {
                return;
            }
            waiting.task.as_ref().expect("registered task").clone()
        };
        let node = self.clone();
        self.pool.spawn_fifo(move || {
            let result = guarded(|| {
                let storage = &node.buffers[index];
                let spare = storage.spare.lock().unwrap().pop();
                let band = spare.unwrap_or_else(|| storage.layout.allocate());
                task.encode(index, band)
            });
            drop(task);
            node.finish_band(index, result);
        });
    }

    fn finish_band(&self, index: usize, value: Result<Work, Error>) {
        let mut notify = Vec::new();
        let last = {
            let mut w = self.waiting.lock().unwrap();
            Gate::finish(&mut w.gates, index, value, |i, band, children| {
                let _ = self.bands[i].set(band);
                if !children.is_empty() {
                    notify.push((i, children));
                }
            });
            w.remaining -= 1;
            if w.remaining == 0 {
                w.task.take()
            } else {
                None
            }
        };
        for (i, children) in notify {
            for next in children {
                next.release(i);
            }
        }
        if let Some(task) = last {
            // Release every input before waking a caller who may need a
            // source pool slot as soon as receive() returns.
            let result = guarded(move || self.assemble(&task));
            let _guard = self.waiting.lock().unwrap();
            let _ = self.result.set(result);
            self.ready.notify_all();
        }
    }

    fn band(&self, index: usize) -> Result<&Work, Error> {
        self.bands[index]
            .get()
            .ok_or(Error::Internal)?
            .as_ref()
            .map_err(|e| *e)
    }

    fn completed(&self) -> impl ExactSizeIterator<Item = &Work> {
        (0..self.bands.len()).map(|i| self.band(i).expect("completed picture"))
    }

    fn assemble(&self, task: &Task) -> Result<Bytes, Error> {
        for i in 0..self.bands.len() {
            self.band(i)?;
        }
        let payload = super::Payload::collect(
            self.completed(),
            &task.sets,
            task.job,
            task.input.retry.merge,
        )?;
        let prefix: &[u8] = if matches!(task.job.kind, Slice::Idr(_)) {
            &task.stream.codec.init_data
        } else {
            &[]
        };
        let mut data = Vec::new();
        payload.append(&mut data, prefix, task.input.header)?;
        Ok(data.into())
    }

    fn get(&self) -> Result<&Bytes, Error> {
        self.result
            .get()
            .expect("completed dependency")
            .as_ref()
            .map_err(|e| *e)
    }

    fn wait(&self) -> Result<&Bytes, Error> {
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

// Latest anchor, up to three earlier anchors and an optional midpoint.
// Only the slots read by the picture become dependency edges.
type ReferencesInUse = [Option<Arc<Node>>; 5];

#[derive(Default, Clone)]
struct Pictures {
    latest: Option<Arc<Node>>,
    history: [Option<Arc<Node>>; 3],
    middle: Option<Arc<Node>>,
}

impl Pictures {
    fn inputs(&self, job: Job) -> ReferencesInUse {
        let mut refs: ReferencesInUse = Default::default();
        if !matches!(job.kind, Slice::Idr(_)) && job.branch != Branch::Left {
            refs[0] = self.latest.clone();
        }
        let count = match job.references {
            References::History(n) => n,
            References::Bidirectional(_) if job.branch != Branch::Right => 1,
            _ => 0,
        };
        refs[1..1 + count].clone_from_slice(&self.history[..count]);
        if matches!(job.branch, Branch::Left | Branch::Right) {
            refs[4] = self.middle.clone();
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
                if job.full_history {
                    self.history.rotate_right(1);
                }
                self.history[0] = self.latest.replace(node.clone());
                self.middle = None;
            }
            Slice::Bidirectional(_) if job.branch == Branch::Middle => {
                self.middle = Some(node.clone())
            }
            _ => {}
        }
    }
}

impl Task {
    fn encode(&self, index: usize, mut band: Work) -> Result<Work, Error> {
        let [latest, past, second, third, middle] = self.refs.each_ref().map(|r| {
            r.as_ref()
                .map(|p| p.band(index).map(|band| &band.current))
                .transpose()
        });
        let inputs = Inputs {
            reference: latest?,
            history: [past?, second?, third?],
            middle: middle?,
        };
        let frame = self.input.source.view();
        let path = self.input.path.as_ref().map(|p| p.view());
        let plan = Plan {
            sets: &self.sets,
            frame: &frame,
            activity: &self.input.activity,
            path: path.as_ref(),
            repeated: &self.input.repeated,
            temporal: self.input.temporal.as_deref(),
            following_b: None,
            job: self.job,
        };
        band.scratch.prepared = false;
        band.encode(inputs, plan)?;
        Ok(band)
    }
}

/// Recompute decisions that depend on the quantizer for a VBV retry.
pub(crate) struct Retry {
    pub recheck_idr: bool,
    pub refine_b: bool,
    pub merge: bool,
    pub prediction: BPrediction,
    pub skip: Option<VbvSkip>,
    pub position: u32,
    pub interval: u32,
}

/// Immutable inputs retained until publication, including for a VBV retry.
pub(crate) struct Input {
    source: Frame<Yuv420p>,
    activity: Vec<crate::picture::Activity>,
    repeated: Vec<bool>,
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
            activity: plan.activity.to_vec(),
            repeated: plan.repeated.to_vec(),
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
    min_skip_mse: u32,
    refined_b: bool,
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

    fn observe(&mut self, p: &Pending, bytes: usize, skipped: bool, peak: bool) {
        let Some(i) = p.input.job.cost_class() else {
            *self = Self::default();
            return;
        };
        for a in &mut self.age {
            *a = a.saturating_add(1);
        }
        // A relaxed P_Skip threshold can make this packet much smaller
        // than an ordinary P at the same QP. With a peak limit, wait for
        // a fresh sample before projecting credit past this class again.
        if peak && p.min_skip_mse != 0 {
            self.scaled[i] = 0;
            return;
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
    sets: Arc<ParameterSets>,
    buffers: Arc<[Storage]>,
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
            sets: encoder.sets.clone(),
            buffers: encoder
                .bands
                .iter()
                .map(|b| Storage {
                    layout: b.work.layout,
                    spare: Mutex::new(Vec::new()),
                })
                .collect(),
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
        let node = self.displayed.as_ref()?;
        let first = node.band(0).ok()?.current.planes();
        if node.bands.len() == 1 {
            return Some(first);
        }
        let data = joined.get_or_init(|| {
            std::array::from_fn(|i| {
                let mut out = Vec::new();
                for b in node.completed() {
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
            refs: parents,
            input: input.clone(),
            stream: self.stream.clone(),
            sets: self.sets.clone(),
        };
        Node::schedule(self.pool.clone(), self.buffers.clone(), task)
    }

    fn launch(&mut self, timing: PacketTiming, input: Arc<Input>, job: Job, retries: u32) {
        let node = self.spawn(self.planned.inputs(job), &input, job);
        self.planned.advance(job, &node);
        self.waiting.push_back(Pending {
            input,
            timing,
            qp: job.qp,
            min_skip_mse: job.min_skip_mse,
            refined_b: false,
            node,
            retries,
        });
    }

    fn retry(&mut self, rate: &Controller, qp: u8) -> Result<(), Error> {
        let first = self.waiting.front().unwrap();
        let mut job = first.input.reprice(qp, rate);
        // A speculative job can already be at QP 51 when the preceding
        // pictures spend more credit than predicted. Retry once if the
        // committed credit allows more skips. It cannot change again
        // while this picture is at the head of the queue.
        let refined_b = first.qp == 51 && job.min_skip_mse <= first.min_skip_mse;
        if refined_b {
            // Only a disposable B may try an independent search here.
            // Its references and every later job are still valid.
            if first.refined_b || !first.input.retry.refine_b {
                return Err(Error::BufferExceeded);
            }
            job.search.strategy = crate::tuning::MotionSearch::Thorough;
        }
        // Retry only the head until we know its actual size. A failed
        // disposable picture never invalidates work already in progress.
        let node = self.spawn(self.committed.inputs(job), &first.input, job);
        let pending = self.waiting.front_mut().unwrap();
        pending.node = node;
        pending.qp = job.qp;
        pending.min_skip_mse = job.min_skip_mse;
        pending.refined_b = refined_b;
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
        let mut adjusted = false;
        let mut changed = false;
        loop {
            let Some(p) = self.waiting.front() else {
                return Ok(None);
            };
            let data = p.node.wait()?;
            let job = p.input.job;
            let idr = matches!(job.kind, Slice::Idr(_));
            if rate.is_abr() {
                let skip = p.node.completed().all(|b| b.all_skip == Some(true));
                if p.input.retry.recheck_idr
                    && p.retries == 0
                    && let Some(next) = rate.recheck_idr(data.len(), p.qp)
                {
                    // Rebuild descendants only once the new IDR fits.
                    changed = true;
                    adjusted = true;
                    self.retry(rate, next)?;
                    continue;
                }
                let feedback = if adjusted {
                    p.input.nominal
                } else {
                    p.feedback()
                };
                if !rate.accept_abr(data.len(), feedback, skip, idr, p.input.repeat_start) {
                    changed = p.input.header & 0x60 != 0;
                    adjusted = false;
                    self.retry(rate, (p.qp + 4).min(51))?;
                    continue;
                }
                self.costs.observe(p, data.len(), skip, rate.has_peak());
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
                for b in p.node.completed() {
                    b.current.collect_stats(stats);
                }
            }
            let packet = Packet {
                stream: self.stream.clone(),
                data: data.clone(),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_band_waits_only_for_its_own_search_margins() {
        let size = Video {
            width: 50.try_into().unwrap(),
            height: 166.try_into().unwrap(),
        };
        let bands = super::super::Band::split(size, 5.try_into().unwrap(), true).unwrap();
        // Include failures in a middle or an edge band. Every dependency
        // must resolve even when the picture cannot be returned.
        for reference in [false, true] {
            for failure in [None, Some(4), Some(2)] {
                for order in [[0, 1, 2, 3, 4], [4, 3, 1, 0, 2], [1, 3, 2, 0, 4]] {
                    let mut gates = Gate::new_set(5, reference);
                    let mut arrived = [false; 5];
                    let mut ready = [false; 5];
                    for i in order {
                        arrived[i] = true;
                        let value = if failure == Some(i) {
                            Err(Error::Internal)
                        } else {
                            Ok(bands[i].work.layout.allocate())
                        };
                        Gate::finish(&mut gates, i, value, |k, result, _| {
                            assert!(!ready[k]);
                            assert_eq!(result.is_err(), failure == Some(k));
                            ready[k] = true;
                        });
                        for k in 0..5 {
                            let joined = (k == 0 || arrived[k - 1]) && (k == 4 || arrived[k + 1]);
                            assert_eq!(ready[k], arrived[k] && (!reference || joined));
                        }
                    }
                }
            }
        }
    }
}
