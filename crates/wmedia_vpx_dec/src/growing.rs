//! A buffer that one thread fills from front to back while others already
//! read what is done. This is the only unsafe code of the crate.
#![allow(unsafe_code)]
use std::{
    cell::UnsafeCell,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

pub(crate) struct Growing<T> {
    // The elements before `done` never change while the buffer is shared.
    // Only the writer accesses the others.
    cells: Box<[UnsafeCell<T>]>,
    done: AtomicUsize,
}

// SAFETY: `done` separates the elements that several threads read from those
// that only the single writer accesses.
unsafe impl<T: Send + Sync> Sync for Growing<T> {}

impl<T: Copy> Growing<T> {
    /// Begin a buffer, with the memory of an old one if nobody uses it.
    pub fn start(old: Option<Arc<Self>>, len: usize, value: T) -> Writer<T> {
        let mut buffer = old
            .filter(|b| b.cells.len() == len)
            .unwrap_or_else(|| Self::filled(len, value));
        match Arc::get_mut(&mut buffer) {
            Some(b) => *b.done.get_mut() = 0,
            None => buffer = Self::filled(len, value),
        }
        // Nobody else has this buffer, so there is no other writer.
        Writer(buffer)
    }

    fn filled(len: usize, value: T) -> Arc<Self> {
        Arc::new(Self {
            cells: (0..len).map(|_| UnsafeCell::new(value)).collect(),
            done: AtomicUsize::new(0),
        })
    }

    /// The elements that are done.
    #[inline]
    pub fn done(&self) -> &[T] {
        let done = self.done.load(Ordering::Acquire);
        // SAFETY: UnsafeCell<T> has the layout of T. `done` is never above
        // the length, and no reference to a changing element exists before
        // it, because the writer only hands out those behind it.
        unsafe { std::slice::from_raw_parts(self.cells.as_ptr().cast(), done) }
    }
}

/// The only access to the elements that are not done.
pub(crate) struct Writer<T>(Arc<Growing<T>>);

impl<T: Copy> Writer<T> {
    pub fn buffer(&self) -> &Arc<Growing<T>> {
        &self.0
    }

    /// Number of elements that are done, and all behind them.
    #[inline]
    pub fn rest(&mut self) -> (usize, &mut [T]) {
        // Only this writer changes the value.
        let done = self.0.done.load(Ordering::Relaxed);
        let cells = &self.0.cells[done..];
        // SAFETY: the pointer comes from UnsafeCells, which allow writing
        // through it. Readers never look behind `done`, there is one writer
        // for each buffer, and it is borrowed as long as the slice exists.
        let rest = unsafe {
            std::slice::from_raw_parts_mut(UnsafeCell::raw_get(cells.as_ptr()), cells.len())
        };
        (done, rest)
    }

    /// Make the elements before `done` readable for everyone. They cannot
    /// change any more.
    pub fn publish(&mut self, done: usize) {
        let old = self.0.done.load(Ordering::Relaxed);
        let done = done.clamp(old, self.0.cells.len());
        self.0.done.store(done, Ordering::Release);
    }

    pub fn publish_all(&mut self) {
        self.publish(usize::MAX);
    }
}

#[test]
fn readers_see_what_is_done_while_the_rest_changes() {
    let mut writer = Growing::start(None, 1000, 0u32);
    let buffer = writer.buffer().clone();
    std::thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| {
                loop {
                    let done = buffer.done();
                    assert!(done.iter().copied().eq(1..=done.len() as u32));
                    if done.len() == 1000 {
                        return;
                    }
                }
            });
        }
        for i in 0..1000 {
            let (first, rest) = writer.rest();
            assert_eq!(first, i);
            rest[0] = 7;
            rest[0] = i as u32 + 1;
            writer.publish(i + 1);
        }
    });
    writer.publish(3);
    assert_eq!(buffer.done().len(), 1000);
    // Shared memory is left alone, and free memory is used again.
    drop(writer);
    let other = Growing::start(Some(buffer.clone()), 1000, 5);
    assert_eq!(
        (buffer.done().len(), other.buffer().done().len()),
        (1000, 0)
    );
    let mut again = Growing::start(Some(buffer), 1000, 5);
    assert_eq!(again.rest().1[9], 10);
}
