/// How a software codec uses several threads.
///
/// Codecs never start a thread pool. Without one from the application they
/// need no more threads than the work inside one picture requires.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct Threads {
    /// Pool that the application shares between its sessions.
    #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
    pub pool: Option<std::sync::Arc<rayon_core::ThreadPool>>,
    /// Pictures scheduled at once on the pool. Zero completes each picture
    /// before the next one starts. `None` lets the codec choose the number
    /// that its other settings allow.
    pub pictures: Option<u8>,
}

impl Threads {
    /// Work on this pool, with the number of pictures left to the codec.
    #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
    pub fn pool(pool: std::sync::Arc<rayon_core::ThreadPool>) -> Self {
        Self {
            pool: Some(pool),
            pictures: None,
        }
    }

    /// Threads in the pool, or zero without one.
    pub fn workers(&self) -> usize {
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        {
            self.pool.as_ref().map_or(0, |p| p.current_num_threads())
        }
        #[cfg(not(all(feature = "rayon", not(target_arch = "wasm32"))))]
        {
            0
        }
    }
}

/// Two values are equal when they share the same pool.
impl PartialEq for Threads {
    fn eq(&self, other: &Self) -> bool {
        #[cfg(all(feature = "rayon", not(target_arch = "wasm32")))]
        {
            let same = match (&self.pool, &other.pool) {
                (Some(a), Some(b)) => std::sync::Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            };
            if !same {
                return false;
            }
        }
        self.pictures == other.pictures
    }
}
