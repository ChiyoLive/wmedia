//! Work on pictures that depends on other pictures. A job that has to wait is
//! kept where it waits, so that it never blocks a thread.
#[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
use std::time::Instant;
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use wmedia_core::{Listener, Threads, decode::Outcome};

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The progress that a job waits for.
pub(crate) struct Blocked(pub Arc<Progress>, pub usize);

pub(crate) trait Job: Send {
    /// Work until everything is done or something else has to come first.
    fn advance(&mut self) -> Result<(), Blocked>;

    /// The last call. Others may wait for the job, whatever happened.
    fn finish(self: Box<Self>, failed: bool);
}

/// Something that grows while jobs wait for it.
#[derive(Default)]
pub(crate) struct Progress {
    reached: AtomicUsize,
    waiting: Mutex<Vec<(usize, Box<dyn Job>)>>,
}

impl Progress {
    #[inline]
    pub fn has(&self, amount: usize) -> bool {
        self.reached.load(Ordering::Acquire) >= amount
    }

    /// Whether the amount is reached, as an error for [Job::advance].
    #[inline]
    pub fn need(self: &Arc<Self>, amount: usize) -> Result<(), Blocked> {
        match self.has(amount) {
            true => Ok(()),
            false => Err(Blocked(self.clone(), amount)),
        }
    }

    /// Announce progress and continue the jobs that waited for it.
    pub fn reach(&self, amount: usize, runner: &Runner) {
        self.reached.fetch_max(amount, Ordering::Release);
        let mut waiting = lock(&self.waiting);
        if waiting.is_empty() {
            return;
        }
        let ready: Vec<_> = waiting.extract_if(.., |(n, _)| self.has(*n)).collect();
        drop(waiting);
        ready.into_iter().for_each(|(_, job)| runner.run(job));
    }

    // Keep the job until the amount is reached. Returns it if that is so.
    fn suspend(&self, amount: usize, job: Box<dyn Job>) -> Option<Box<dyn Job>> {
        let mut waiting = lock(&self.waiting);
        // The progress grows before `reach` takes the lock.
        if self.has(amount) {
            return Some(job);
        }
        waiting.push((amount, job));
        None
    }
}

fn drive(mut job: Box<dyn Job>) {
    loop {
        let result = catch_unwind(AssertUnwindSafe(|| job.advance()));
        match result {
            Ok(Ok(())) => return job.finish(false),
            Ok(Err(Blocked(progress, amount))) => match progress.suspend(amount, job) {
                Some(back) => job = back,
                None => return,
            },
            Err(_) => return job.finish(true),
        }
    }
}

/// Where jobs run. Without a pool they run on the thread that adds them.
#[derive(Clone, Default)]
pub(crate) struct Runner {
    #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
    pub pool: Option<Arc<rayon_core::ThreadPool>>,
    pub listener: Arc<Listener>,
}

impl Runner {
    /// Whether several jobs can run at once.
    #[cfg(feature = "vp9_dec")]
    pub fn is_parallel(&self) -> bool {
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        if let Some(pool) = &self.pool {
            return pool.current_num_threads() > 1;
        }
        false
    }

    pub fn run(&self, job: Box<dyn Job>) {
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        if let Some(pool) = &self.pool {
            pool.spawn_fifo(move || drive(job));
            return;
        }
        drive(job);
    }

    /// Wait for a picture, but not longer than the limit. A thread of the
    /// pool helps with the work.
    pub fn wait(&self, result: &Completion, limit: Duration) -> bool {
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        if let Some(pool) = &self.pool
            && pool.current_thread_index().is_some()
        {
            let start = Instant::now();
            while !result.is_complete() {
                if start.elapsed() >= limit {
                    return false;
                }
                rayon_core::yield_now();
            }
            return true;
        }
        result.wait(limit)
    }

    /// Tell the application that a picture is complete. Without a pool it is
    /// in a call of the decoder and sees that itself.
    fn notify(&self) {
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        if self.pool.is_some() {
            self.listener.wake();
        }
    }
}

/// How the work on a picture went, once it is done.
#[derive(Default)]
pub(crate) struct Completion {
    outcome: Mutex<Option<Outcome>>,
    changed: Condvar,
}

impl Completion {
    pub fn set(&self, outcome: Outcome, runner: &Runner) {
        *lock(&self.outcome) = Some(outcome);
        self.changed.notify_all();
        runner.notify();
    }

    pub fn is_complete(&self) -> bool {
        lock(&self.outcome).is_some()
    }

    pub fn outcome(&self) -> Option<Outcome> {
        lock(&self.outcome).clone()
    }

    fn wait(&self, limit: Duration) -> bool {
        let guard = lock(&self.outcome);
        let result = self
            .changed
            .wait_timeout_while(guard, limit, |o| o.is_none());
        let (outcome, _) = result.unwrap_or_else(PoisonError::into_inner);
        outcome.is_some()
    }
}

// Some pictures wait for rows of a reference. Let one more job per four
// workers make progress then, within the usual memory bound.
fn picture_depth(workers: usize, limit: Option<u8>) -> usize {
    match limit {
        _ if workers == 0 => 0,
        Some(n) => usize::from(n),
        None => (workers + workers / 4).min(16),
    }
}

pub(crate) fn runner(threads: Threads) -> (Runner, usize) {
    let depth = picture_depth(threads.workers(), threads.pictures);
    let runner = Runner {
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        pool: threads.pool.filter(|_| depth > 0),
        listener: Arc::default(),
    };
    (runner, depth)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Test {
        progress: Arc<Progress>,
        log: Arc<Mutex<Vec<bool>>>,
        fails: bool,
    }

    impl Job for Test {
        fn advance(&mut self) -> Result<(), Blocked> {
            self.progress.need(2)?;
            assert!(!self.fails, "as intended");
            Ok(())
        }
        fn finish(self: Box<Self>, failed: bool) {
            lock(&self.log).push(failed);
        }
    }

    #[test]
    fn jobs_continue_when_the_progress_is_made() {
        let (progress, log) = (Arc::new(Progress::default()), Arc::default());
        let runner = Runner::default();
        for fails in [false, true] {
            let (progress, log) = (progress.clone(), Arc::clone(&log));
            runner.run(Box::new(Test {
                progress,
                log,
                fails,
            }));
        }
        progress.reach(1, &runner);
        assert!(lock(&log).is_empty());
        progress.reach(2, &runner);
        // Progress never goes back.
        progress.reach(1, &runner);
        assert!(progress.has(2));
        assert_eq!(*lock(&log), [false, true]);
    }
}
