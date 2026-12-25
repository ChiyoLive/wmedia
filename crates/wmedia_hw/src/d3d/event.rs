//! Events that Windows signals when a device has finished something.
use super::{Error, failed};
use std::{ffi::c_void, sync::Arc, time::Duration};
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0},
    System::Threading::{
        CreateEventW, INFINITE, RegisterWaitForSingleObject, ResetEvent, UnregisterWaitEx,
        WT_EXECUTEONLYONCE, WaitForSingleObject,
    },
};
use wmedia_core::Listener;

unsafe extern "system" fn completed(context: *mut c_void, _: bool) {
    // SAFETY: Event keeps the listener alive until its wait is unregistered,
    // which waits for running callbacks.
    unsafe { &*context.cast::<Listener>() }.wake();
}

/// Manual-reset event with an optional pending notification.
pub(crate) struct Event {
    handle: HANDLE,
    wait: Option<(HANDLE, Arc<Listener>)>,
}

// SAFETY: event and wait handles may be used from any thread.
unsafe impl Send for Event {}

impl Event {
    pub fn new() -> Result<Self, Error> {
        // SAFETY: creates an unnamed event with default security.
        let handle =
            unsafe { CreateEventW(None, true, false, None) }.map_err(failed("CreateEventW"))?;
        Ok(Self { handle, wait: None })
    }

    pub fn raw(&self) -> HANDLE {
        self.handle
    }

    /// Returns false when the time is over first.
    pub fn wait(&self, limit: Duration) -> bool {
        let limit = u32::try_from(limit.as_millis()).map_or(INFINITE - 1, |n| n.min(INFINITE - 1));
        // SAFETY: the handle is open.
        unsafe { WaitForSingleObject(self.handle, limit) == WAIT_OBJECT_0 }
    }

    /// Wake the listener once when the event is or becomes signalled.
    pub fn notify(&mut self, listener: &Arc<Listener>) -> Result<(), Error> {
        if self.wait.is_some() {
            return Ok(());
        }
        let mut wait = HANDLE::default();
        // SAFETY: the context stays valid because self.wait holds the listener
        // until UnregisterWaitEx returns.
        unsafe {
            RegisterWaitForSingleObject(
                &mut wait,
                self.handle,
                Some(completed),
                Some(Arc::as_ptr(listener).cast()),
                INFINITE,
                WT_EXECUTEONLYONCE,
            )
        }
        .map_err(failed("RegisterWaitForSingleObject"))?;
        self.wait = Some((wait, Arc::clone(listener)));
        Ok(())
    }

    fn silence(&mut self) {
        if let Some((wait, _listener)) = self.wait.take() {
            // SAFETY: the wait is registered. INVALID_HANDLE_VALUE makes the
            // call return only after a running callback has finished.
            let _ = unsafe { UnregisterWaitEx(wait, Some(INVALID_HANDLE_VALUE)) };
        }
    }

    pub fn reset(&mut self) -> Result<(), Error> {
        self.silence();
        // SAFETY: the handle is open.
        unsafe { ResetEvent(self.handle) }.map_err(failed("ResetEvent"))?;
        Ok(())
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        self.silence();
        // SAFETY: the handle is open and not used again.
        let _ = unsafe { CloseHandle(self.handle) };
    }
}
