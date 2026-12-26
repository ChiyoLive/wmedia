//! Memory of decoded pictures and what became of them.
use crate::d3d::{self, Event, Lease, Texture};
use std::{
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use windows::Win32::{
    Foundation::HANDLE,
    Graphics::{
        Direct3D11::ID3D11Fence,
        Direct3D12::{ID3D12Fence, ID3D12Resource},
        Dxgi::Common::{DXGI_FORMAT, DXGI_FORMAT_P010},
    },
};
use wmedia_core::{Listener, PixelFormat};

/// What the application calls the format of a texture.
pub(crate) fn pixel_format(format: DXGI_FORMAT) -> PixelFormat {
    if format == DXGI_FORMAT_P010 {
        PixelFormat::P010
    } else {
        PixelFormat::Nv12
    }
}

/// Slots for textures that nothing uses.
pub(crate) struct Pool {
    free: Mutex<Vec<usize>>,
    returned: Condvar,
    listener: Arc<Listener>,
}

impl Pool {
    pub fn new(slots: usize, listener: Arc<Listener>) -> Arc<Self> {
        Arc::new(Self {
            // The first slot is taken first.
            free: Mutex::new((0..slots).rev().collect()),
            returned: Condvar::new(),
            listener,
        })
    }

    fn free(&self) -> MutexGuard<'_, Vec<usize>> {
        self.free.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn room(&self) -> usize {
        self.free().len()
    }

    pub fn take(self: &Arc<Self>) -> Option<Slot> {
        let index = self.free().pop()?;
        Some(Slot {
            index,
            pool: self.clone(),
        })
    }

    /// Block until so many slots are free. Returns false when the time is over.
    pub fn wait(&self, slots: usize, limit: Duration) -> bool {
        let few = |free: &mut Vec<usize>| free.len() < slots;
        let result = self.returned.wait_timeout_while(self.free(), limit, few);
        let (free, _) = result.unwrap_or_else(PoisonError::into_inner);
        free.len() >= slots
    }
}

/// A slot in use. It returns to the pool with its last picture.
pub(crate) struct Slot {
    pub index: usize,
    pool: Arc<Pool>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.pool.free().push(self.index);
        self.pool.returned.notify_all();
        self.pool.listener.wake();
    }
}

/// Tells how far the device is.
#[derive(Clone)]
pub(crate) enum Fence {
    D3d11(ID3D11Fence),
    D3d12(ID3D12Fence),
}

impl Fence {
    /// The value of a lost device is larger than all others.
    pub fn completed(&self) -> u64 {
        // SAFETY: the fence is a live COM object.
        unsafe {
            match self {
                Self::D3d11(fence) => fence.GetCompletedValue(),
                Self::D3d12(fence) => fence.GetCompletedValue(),
            }
        }
    }

    pub fn signal(&self, value: u64, event: HANDLE) -> Result<(), d3d::Error> {
        // SAFETY: the fence and the event are live.
        unsafe {
            match self {
                Self::D3d11(fence) => fence.SetEventOnCompletion(value, event),
                Self::D3d12(fence) => fence.SetEventOnCompletion(value, event),
            }
        }
        .map_err(d3d::failed("SetEventOnCompletion"))
    }

    /// Returns false when the time is over first.
    pub fn wait(&self, value: u64, limit: Duration) -> bool {
        if self.completed() >= value {
            return true;
        }
        let Ok(event) = Event::new() else {
            return false;
        };
        self.signal(value, event.raw()).is_ok() && event.wait(limit)
    }
}

/// A picture that the device decodes or has decoded.
pub(crate) struct Picture {
    pub texture: Texture,
    /// The samples for later pictures, if the texture has film grain.
    pub clean: Option<ID3D12Resource>,
    pub format: PixelFormat,
    /// Size of the decoded picture, which can be smaller than the texture.
    pub size: [u32; 2],
    pub slot: Arc<Slot>,
    /// Name of the picture in the parameters of later ones.
    pub entry: u8,
    pub fence: Fence,
    /// The picture is complete once the fence reaches this.
    pub value: u64,
    /// Status from the device.
    pub report: Report,
    /// Some slices were not decoded.
    pub lost: bool,
    /// A slice refers to a picture that was never received.
    pub missing: bool,
    /// A list has entries without a picture.
    pub unknown: bool,
    /// IDs of the pictures that the slices refer to.
    pub used: Vec<u32>,
}

impl Picture {
    /// The same samples as another picture.
    pub fn again(&self) -> Self {
        Self {
            texture: self.texture.clone(),
            clean: self.clean.clone(),
            format: self.format,
            size: self.size,
            slot: self.slot.clone(),
            entry: self.entry,
            fence: self.fence.clone(),
            value: self.value,
            report: Report::None,
            lost: false,
            missing: false,
            unknown: false,
            used: Vec::new(),
        }
    }

    pub fn lease(&self) -> Lease {
        Lease(self.slot.clone())
    }

    pub fn is_complete(&self) -> bool {
        self.fence.completed() >= self.value
    }

    /// Whether the samples of a complete picture are not all there.
    pub fn failed(&self) -> bool {
        self.lost || self.fence.completed() == u64::MAX || self.report.failed()
    }
}

/// What the device tells about a complete picture.
pub(crate) enum Report {
    /// Nothing was decoded, or nobody asked for reports.
    None,
    D3d12(super::d3d12::Report),
}

impl Report {
    fn failed(&self) -> bool {
        match self {
            Self::None => false,
            Self::D3d12(report) => report.failed(),
        }
    }
}
