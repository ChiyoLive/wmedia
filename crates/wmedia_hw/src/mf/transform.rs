//! One codec with its input, output and events.
use super::{CodecInfo, CodecKind, Error, failed, library::library};
use std::{
    mem::ManuallyDrop,
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Media::MediaFoundation::{
            ICodecAPI, IMFAsyncCallback, IMFAsyncCallback_Impl, IMFAsyncResult, IMFAttributes,
            IMFMediaBuffer, IMFMediaEventGenerator, IMFMediaType, IMFSample, IMFShutdown,
            IMFTransform, METransformDrainComplete, METransformHaveOutput, METransformNeedInput,
            MF_E_NOTACCEPTING, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
            MF_EVENT_TYPE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_TRANSFORM_ASYNC,
            MF_TRANSFORM_ASYNC_UNLOCK, MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_COMMAND_FLUSH,
            MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_END_OF_STREAM,
            MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_TYPE, MFT_OUTPUT_DATA_BUFFER,
            MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
        },
        System::{Com::CoTaskMemFree, Variant::VARIANT},
    },
    core::{GUID, HRESULT, IUnknownImpl, Interface, PWSTR, Ref, implement},
};
use wmedia_core::Listener;

/// How long opening waits for a codec on a device.
const START: Duration = Duration::from_secs(5);

/// A string attribute.
pub(super) fn text(attributes: &IMFAttributes, key: &GUID) -> Option<String> {
    let (mut value, mut length) = (PWSTR::null(), 0);
    // SAFETY: the pointers are valid, and the string belongs to us after
    // success.
    unsafe {
        attributes
            .GetAllocatedString(key, &mut value, &mut length)
            .ok()?;
        let text = value.to_string().ok();
        CoTaskMemFree(Some(value.0.cast()));
        text
    }
}

/// A new media type with attributes that are numbers.
pub(super) fn media_type(
    [major, sub]: [GUID; 2],
    values: &[(GUID, u32)],
) -> Result<IMFMediaType, Error> {
    let kind = library()?.media_type()?;
    // SAFETY: the object is live and the pointers are valid.
    unsafe {
        kind.SetGUID(&MF_MT_MAJOR_TYPE, &major)?;
        kind.SetGUID(&MF_MT_SUBTYPE, &sub)?;
        for (key, value) in values {
            kind.SetUINT32(key, *value)?;
        }
    }
    Ok(kind)
}

// Only for setting attributes, which cannot fail in a way of interest.
impl From<windows::core::Error> for Error {
    fn from(error: windows::core::Error) -> Self {
        failed("setting an attribute")(error)
    }
}

/// A sample whose bytes `fill` writes. Time and duration count 100 ns.
pub(super) fn sample(
    length: usize,
    time: i64,
    duration: i64,
    fill: impl FnOnce(&mut [u8]),
) -> Result<IMFSample, Error> {
    let library = library()?;
    let buffer = library.buffer(length.max(1))?;
    let mut data = std::ptr::null_mut();
    // SAFETY: the buffer is locked while the slice exists and has at least
    // this many bytes. Windows returns it zeroed or with old contents, both of
    // which are valid bytes.
    unsafe {
        buffer
            .Lock(&mut data, None, None)
            .map_err(failed("locking a buffer"))?;
        std::ptr::write_bytes(data, 0, length);
        fill(std::slice::from_raw_parts_mut(data, length));
        buffer.Unlock().map_err(failed("unlocking a buffer"))?;
        buffer.SetCurrentLength(length as u32)?;
        let sample = library.sample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(time)?;
        sample.SetSampleDuration(duration)?;
        Ok(sample)
    }
}

/// The bytes of a sample. The memory stays locked.
pub(super) struct Locked {
    buffer: IMFMediaBuffer,
    data: *const u8,
    length: usize,
}

// SAFETY: memory buffers of Media Foundation are free-threaded, and the bytes
// are only read.
unsafe impl Send for Locked {}
// SAFETY: as above.
unsafe impl Sync for Locked {}

impl Locked {
    pub fn new(sample: &IMFSample) -> Result<Self, Error> {
        let (mut data, mut length) = (std::ptr::null_mut(), 0);
        // SAFETY: the sample is live and the pointers are valid.
        let buffer = unsafe {
            let buffer = sample
                .ConvertToContiguousBuffer()
                .map_err(failed("reading a sample"))?;
            buffer
                .Lock(&mut data, None, Some(&mut length))
                .map_err(failed("locking a buffer"))?;
            buffer
        };
        Ok(Self {
            buffer,
            data,
            length: length as usize,
        })
    }
}

impl AsRef<[u8]> for Locked {
    fn as_ref(&self) -> &[u8] {
        if self.data.is_null() {
            return &[];
        }
        // SAFETY: the buffer is locked until this value is dropped.
        unsafe { std::slice::from_raw_parts(self.data, self.length) }
    }
}

impl Drop for Locked {
    fn drop(&mut self) {
        // SAFETY: it was locked once.
        let _ = unsafe { self.buffer.Unlock() };
    }
}

/// What the events of an asynchronous codec told so far.
#[derive(Default)]
struct State {
    // Inputs that it can take and outputs that it has.
    wanted: usize,
    ready: usize,
    drained: bool,
    failed: Option<windows::core::Error>,
}

#[derive(Default)]
struct Events {
    state: Mutex<State>,
    changed: Condvar,
    listener: Listener,
}

impl Events {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn update(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state());
        self.changed.notify_all();
        self.listener.wake();
    }
}

#[implement(IMFAsyncCallback)]
struct Callback {
    source: IMFMediaEventGenerator,
    events: Arc<Events>,
}

impl IMFAsyncCallback_Impl for Callback_Impl {
    fn GetParameters(&self, _: *mut u32, _: *mut u32) -> windows::core::Result<()> {
        // The defaults suit a callback that does not block.
        Err(windows::Win32::Foundation::E_NOTIMPL.into())
    }

    fn Invoke(&self, result: Ref<IMFAsyncResult>) -> windows::core::Result<()> {
        // SAFETY: the objects are live, and each result is collected once.
        let step = unsafe {
            self.source.EndGetEvent(result.as_ref()).and_then(|event| {
                event.GetStatus()?.ok()?;
                event.GetType()
            })
        };
        match step.map(|kind| MF_EVENT_TYPE(kind as i32)) {
            Ok(kind) => self.events.update(|state| {
                if kind == METransformNeedInput {
                    state.wanted += 1;
                } else if kind == METransformHaveOutput {
                    state.ready += 1;
                } else if kind == METransformDrainComplete {
                    state.drained = true;
                }
            }),
            Err(error) => {
                // Also the end of the codec, after which nobody listens.
                self.events.update(|state| state.failed = Some(error));
                return Ok(());
            }
        }
        let this: IMFAsyncCallback = self.to_interface();
        // SAFETY: the objects are live.
        if let Err(error) = unsafe { self.source.BeginGetEvent(&this, None) } {
            self.events.update(|state| state.failed = Some(error));
        }
        Ok(())
    }
}

/// Result of [Transform::output].
pub(super) enum Step {
    Ready(IMFSample),
    /// Nothing until there is more input. After a drain, nothing at all.
    Empty,
    /// The device still works on it.
    Pending,
    /// The output type changed. Set a new one.
    Changed,
}

/// An open codec.
pub(super) struct Transform {
    raw: IMFTransform,
    settings: Option<ICodecAPI>,
    events: Option<Arc<Events>>,
    draining: bool,
    // Size of the buffers for the output, if the codec does not bring its own.
    buffers: Option<usize>,
}

// SAFETY: transforms have to work in the multithreaded apartment, so any
// thread can call them, one at a time. This type is not Sync.
unsafe impl Send for Transform {}

impl Transform {
    pub fn open(info: &CodecInfo, kind: CodecKind) -> Result<Self, Error> {
        if info.kind != kind {
            return Err(Error::Invalid {
                setting: "codec",
                reason: "is for another format or direction",
            });
        }
        let activate = info.activate()?;
        // SAFETY: the objects are live and the pointers are valid.
        unsafe {
            let raw: IMFTransform = activate
                .ActivateObject()
                .map_err(failed("creating the codec"))?;
            let mut events = None;
            if let Ok(attributes) = raw.GetAttributes()
                && attributes.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 0
            {
                attributes
                    .SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)
                    .map_err(failed("unlocking the codec"))?;
                events = Some(Arc::new(Events::default()));
            }
            Ok(Self {
                settings: raw.cast().ok(),
                raw,
                events,
                draining: false,
                buffers: None,
            })
        }
    }

    pub fn supports(&self, key: &GUID) -> bool {
        // SAFETY: the object is live and the pointer is valid.
        self.settings
            .as_ref()
            .is_some_and(|s| unsafe { s.IsSupported(key) }.is_ok())
    }

    pub fn set(
        &self,
        key: &GUID,
        value: impl Into<VARIANT>,
        setting: &'static str,
    ) -> Result<(), Error> {
        let settings = self.settings.as_ref().filter(|_| self.supports(key));
        let settings = settings.ok_or(Error::Unsupported { setting })?;
        // SAFETY: the object is live and the pointers are valid.
        unsafe { settings.SetValue(key, &value.into()) }.map_err(|_| Error::Unsupported { setting })
    }

    pub fn set_input(&self, kind: &IMFMediaType) -> windows::core::Result<()> {
        // SAFETY: both objects are live.
        unsafe { self.raw.SetInputType(0, kind, 0) }
    }

    pub fn set_output(&self, kind: &IMFMediaType) -> windows::core::Result<()> {
        // SAFETY: both objects are live.
        unsafe { self.raw.SetOutputType(0, kind, 0) }
    }

    /// The first output type with this format that the codec offers.
    pub fn offered(&self, format: &GUID) -> Result<IMFMediaType, Error> {
        for n in 0.. {
            // SAFETY: the object is live.
            let kind = unsafe { self.raw.GetOutputAvailableType(0, n) }
                .map_err(failed("choosing the output format"))?;
            // SAFETY: the object is live.
            if unsafe { kind.GetGUID(&MF_MT_SUBTYPE) }.is_ok_and(|sub| sub == *format) {
                return Ok(kind);
            }
        }
        Err(Error::InvalidConfiguration)
    }

    /// The output type in use.
    pub fn current(&self) -> Result<IMFMediaType, Error> {
        // SAFETY: the object is live.
        unsafe { self.raw.GetOutputCurrentType(0) }.map_err(failed("GetOutputCurrentType"))
    }

    fn tell(&self, message: MFT_MESSAGE_TYPE, call: &'static str) -> Result<(), Error> {
        // SAFETY: these messages have no parameter.
        unsafe { self.raw.ProcessMessage(message, 0) }.map_err(failed(call))
    }

    /// Begin a stream. Both types are set.
    pub fn start(&mut self) -> Result<(), Error> {
        self.measure()?;
        if let Some(events) = &self.events {
            let source: IMFMediaEventGenerator =
                self.raw.cast().map_err(failed("IMFMediaEventGenerator"))?;
            let callback: IMFAsyncCallback = Callback {
                source: source.clone(),
                events: events.clone(),
            }
            .into();
            // SAFETY: the objects are live.
            unsafe { source.BeginGetEvent(&callback, None) }.map_err(failed("BeginGetEvent"))?;
        }
        self.tell(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, "starting the codec")?;
        self.tell(MFT_MESSAGE_NOTIFY_START_OF_STREAM, "starting the stream")?;
        // An asynchronous codec tells a moment later that it takes input.
        // Without this wait the first picture would always be refused.
        if let Some(events) = &self.events {
            let waits = |state: &mut State| state.wanted == 0 && state.failed.is_none();
            let _ready = events
                .changed
                .wait_timeout_while(events.state(), START, waits)
                .unwrap_or_else(PoisonError::into_inner);
        }
        Ok(())
    }

    /// Look up who allocates the output, after a new output type.
    pub fn measure(&mut self) -> Result<(), Error> {
        // SAFETY: the object is live.
        let info = unsafe { self.raw.GetOutputStreamInfo(0) }
            .map_err(failed("asking for the output size"))?;
        let own = MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0;
        self.buffers = (info.dwFlags & own as u32 == 0).then_some(info.cbSize as usize);
        Ok(())
    }

    /// Submit a sample. Returns false if there is no room.
    pub fn input(&mut self, sample: &IMFSample) -> Result<bool, Error> {
        if let Some(events) = &self.events {
            let mut state = events.state();
            if state.wanted == 0 {
                return match &state.failed {
                    Some(error) => Err(failed("encoding")(error.clone())),
                    None => Ok(false),
                };
            }
            state.wanted -= 1;
        }
        // SAFETY: both objects are live.
        match unsafe { self.raw.ProcessInput(0, sample, 0) } {
            Ok(()) => Ok(true),
            Err(e) if e.code() == MF_E_NOTACCEPTING => Ok(false),
            Err(e) => Err(failed("ProcessInput")(e)),
        }
    }

    /// Whether another input fits, as far as the codec tells.
    pub fn has_room(&self) -> bool {
        self.events.as_ref().is_none_or(|e| {
            let state = e.state();
            state.wanted > 0 || state.failed.is_some()
        })
    }

    pub fn output(&mut self) -> Result<Step, Error> {
        if let Some(events) = &self.events {
            let mut state = events.state();
            if state.ready == 0 {
                return match &state.failed {
                    Some(error) => Err(failed("encoding")(error.clone())),
                    None if state.drained => Ok(Step::Empty),
                    None if state.wanted > 0 && !self.draining => Ok(Step::Empty),
                    None => Ok(Step::Pending),
                };
            }
            state.ready -= 1;
        }
        let sample = match self.buffers {
            Some(size) => {
                let sample = library()?.sample()?;
                let buffer = library()?.buffer(size.max(1))?;
                // SAFETY: both objects are live.
                unsafe { sample.AddBuffer(&buffer) }?;
                Some(sample)
            }
            None => None,
        };
        let mut output = [MFT_OUTPUT_DATA_BUFFER {
            pSample: ManuallyDrop::new(sample),
            ..Default::default()
        }];
        let mut status = 0;
        // SAFETY: the structure and what it points to are live. Afterwards
        // both of its objects belong to us.
        let (result, sample) = unsafe {
            let result = self.raw.ProcessOutput(0, &mut output, &mut status);
            ManuallyDrop::drop(&mut output[0].pEvents);
            (result, ManuallyDrop::take(&mut output[0].pSample))
        };
        match (result, sample) {
            (Ok(()), Some(sample)) => Ok(Step::Ready(sample)),
            (Ok(()), None) => Ok(Step::Empty),
            (Err(e), _) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(Step::Empty),
            (Err(e), _) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => Ok(Step::Changed),
            (Err(e), _) => Err(failed("ProcessOutput")(e)),
        }
    }

    /// Announce that no input follows. The rest of the output comes then.
    pub fn drain(&mut self) -> Result<(), Error> {
        self.draining = true;
        self.tell(MFT_MESSAGE_NOTIFY_END_OF_STREAM, "ending the stream")?;
        self.tell(MFT_MESSAGE_COMMAND_DRAIN, "draining the codec")
    }

    /// Forget all input and output and begin again. Not for asynchronous
    /// codecs, whose old events could still arrive.
    pub fn flush(&mut self) -> Result<(), Error> {
        self.draining = false;
        self.tell(MFT_MESSAGE_COMMAND_FLUSH, "flushing the codec")?;
        self.tell(MFT_MESSAGE_NOTIFY_START_OF_STREAM, "starting the stream")
    }

    pub fn listener(&self) -> Option<&Listener> {
        self.events.as_ref().map(|e| &e.listener)
    }

    /// Block until there is output. Returns false when the time is over, or
    /// at once if the codec needs more input or has ended.
    pub fn wait(&self, limit: Duration) -> bool {
        let Some(events) = &self.events else {
            return false;
        };
        let end = Instant::now().checked_add(limit);
        let mut state = events.state();
        loop {
            if state.ready > 0 || state.failed.is_some() {
                return true;
            }
            if state.drained || (state.wanted > 0 && !self.draining) {
                return false;
            }
            let left = end.map_or(Duration::MAX, |end| {
                end.saturating_duration_since(Instant::now())
            });
            if left.is_zero() {
                return false;
            }
            // Longer times overflow the clock of some systems.
            let left = left.min(Duration::from_secs(3600));
            state = events
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

impl Drop for Transform {
    fn drop(&mut self) {
        // Asynchronous codecs keep their event callback until this.
        if self.events.is_some()
            && let Ok(raw) = self.raw.cast::<IMFShutdown>()
        {
            // SAFETY: the object is live and not used again.
            let _ = unsafe { raw.Shutdown() };
        }
    }
}

/// Whether the codec refused a format, and not something else.
pub(super) fn refused(code: HRESULT) -> bool {
    use windows::Win32::Media::MediaFoundation as mf;
    [
        mf::MF_E_INVALIDMEDIATYPE,
        mf::MF_E_INVALIDTYPE,
        mf::MF_E_UNSUPPORTED_D3D_TYPE,
    ]
    .contains(&code)
}
