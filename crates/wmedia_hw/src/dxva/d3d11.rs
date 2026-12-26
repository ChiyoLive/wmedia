//! Submission of pictures through Direct3D 11.
use super::{
    Error, Layout, Request,
    surface::{Fence, Picture, Report, Slot, pixel_format},
};
use crate::d3d::{self, Event, Texture, failed};
use std::{sync::Arc, time::Duration};
use windows::{
    Win32::Graphics::{
        Direct3D11::{
            D3D11_BIND_DECODER, D3D11_BIND_SHADER_RESOURCE, D3D11_FENCE_FLAG_NONE,
            D3D11_TEX2D_VDOV, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
            D3D11_VDOV_DIMENSION_TEXTURE2D, D3D11_VIDEO_DECODER_BUFFER_BITSTREAM,
            D3D11_VIDEO_DECODER_BUFFER_DESC,
            D3D11_VIDEO_DECODER_BUFFER_INVERSE_QUANTIZATION_MATRIX,
            D3D11_VIDEO_DECODER_BUFFER_PICTURE_PARAMETERS,
            D3D11_VIDEO_DECODER_BUFFER_SLICE_CONTROL, D3D11_VIDEO_DECODER_BUFFER_TYPE,
            D3D11_VIDEO_DECODER_CONFIG, D3D11_VIDEO_DECODER_DESC,
            D3D11_VIDEO_DECODER_OUTPUT_VIEW_DESC, D3D11_VIDEO_DECODER_OUTPUT_VIEW_DESC_0,
            ID3D11Device, ID3D11Device5, ID3D11DeviceContext4, ID3D11Fence, ID3D11Multithread,
            ID3D11Texture2D, ID3D11VideoContext, ID3D11VideoDecoder, ID3D11VideoDecoderOutputView,
            ID3D11VideoDevice,
        },
        Dxgi::Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC},
    },
    Win32::Media::MediaFoundation::D3D12_VIDEO_DECODE_PROFILE_H264,
    core::{GUID, HRESULT, Interface as _},
};
use wmedia_core::Listener;

/// DXVA_NoEncrypt.
const CLEAR: GUID = GUID::from_u128(0x1b81bed0_a0c7_11d3_b984_00c04f2e73c5);
const E_PENDING: HRESULT = HRESULT(0x8000_000a_u32 as i32);
/// D3DERR_WASSTILLDRAWING.
const STILL_DRAWING: HRESULT = HRESULT(0x8876_021c_u32 as i32);

fn description(profile: GUID, format: DXGI_FORMAT, size: [u32; 2]) -> D3D11_VIDEO_DECODER_DESC {
    D3D11_VIDEO_DECODER_DESC {
        Guid: profile,
        SampleWidth: size[0],
        SampleHeight: size[1],
        OutputFormat: format,
    }
}

/// The configuration for pictures of this kind, or an error if there is none.
pub(crate) fn support(
    device: &ID3D11Device,
    profile: GUID,
    format: DXGI_FORMAT,
    size: [u32; 2],
) -> Result<D3D11_VIDEO_DECODER_CONFIG, Error> {
    let video: ID3D11VideoDevice = device.cast().map_err(|_| Error::NoDecoder)?;
    let desc = description(profile, format, size);
    // The driver reads the slice headers itself. H.264 has another number for
    // this, because it also has a form where the application reads them.
    let raw = if profile == D3D12_VIDEO_DECODE_PROFILE_H264 {
        2
    } else {
        1
    };
    // SAFETY: the device is live, and all inputs and outputs are valid.
    unsafe {
        let known = video.CheckVideoDecoderFormat(&profile, format);
        if !known.is_ok_and(|known| known.as_bool()) {
            return Err(Error::NoDecoder);
        }
        let count = video.GetVideoDecoderConfigCount(&desc).unwrap_or(0);
        for index in 0..count {
            let mut config = D3D11_VIDEO_DECODER_CONFIG::default();
            video
                .GetVideoDecoderConfig(&desc, index, &mut config)
                .map_err(failed("GetVideoDecoderConfig"))?;
            if config.ConfigBitstreamRaw == raw && config.guidConfigBitstreamEncryption == CLEAR {
                return Ok(config);
            }
        }
    }
    Err(Error::NoDecoder)
}

/// A texture that the decoder writes to.
#[derive(Clone)]
struct Surface {
    texture: ID3D11Texture2D,
    subresource: u32,
    view: ID3D11VideoDecoderOutputView,
}

/// Everything that depends on the size of the pictures.
struct Stage {
    decoder: ID3D11VideoDecoder,
    layout: Layout,
    // One texture for all slots, or one for each that is created when it is
    // needed first.
    array: Option<ID3D11Texture2D>,
    surfaces: Vec<Option<Surface>>,
}

pub(crate) struct Engine {
    device: ID3D11Device,
    video: ID3D11VideoDevice,
    context: ID3D11VideoContext,
    signals: ID3D11DeviceContext4,
    fence: ID3D11Fence,
    value: u64,
    // Notifications of pictures in work.
    events: Vec<(u64, Event)>,
    stage: Option<Stage>,
}

impl Engine {
    pub fn new(device: &ID3D11Device) -> Result<Self, Error> {
        let video: ID3D11VideoDevice = device.cast().map_err(|_| Error::NoDecoder)?;
        // Fences came with an update of Windows 10.
        let fences: ID3D11Device5 = device.cast().map_err(|_| Error::NoDecoder)?;
        let mut fence = None;
        // SAFETY: the device is live and the output is valid.
        unsafe {
            let context = device
                .GetImmediateContext()
                .map_err(failed("GetImmediateContext"))?;
            let lock: ID3D11Multithread = context.cast().map_err(failed("QueryInterface"))?;
            let _ = lock.SetMultithreadProtected(true);
            fences
                .CreateFence(0, D3D11_FENCE_FLAG_NONE, &mut fence)
                .map_err(failed("CreateFence"))?;
            Ok(Self {
                device: device.clone(),
                video,
                signals: context.cast().map_err(|_| Error::NoDecoder)?,
                context: context.cast().map_err(|_| Error::NoDecoder)?,
                fence: fence.ok_or(d3d::Error::Lost)?,
                value: 0,
                events: Vec::new(),
                stage: None,
            })
        }
    }

    pub fn configure(&mut self, layout: Layout) -> Result<(), Error> {
        let Layout {
            profile,
            format,
            size,
            slots,
            largest,
            ..
        } = layout;
        let config = support(&self.device, profile, format, size)?;
        // The decoder has the state that VP9 passes from picture to picture.
        let last = self.stage.as_ref().filter(|stage| {
            let old = &stage.layout;
            let same = old.profile == profile && old.format == format;
            largest.is_some() && same && old.largest == largest
        });
        let decoder = match last {
            Some(stage) => stage.decoder.clone(),
            None => {
                let desc = description(profile, format, largest.unwrap_or(size));
                // SAFETY: the device is live and the description is complete.
                unsafe { self.video.CreateVideoDecoder(&desc, &config) }
                    .map_err(failed("CreateVideoDecoder"))?
            }
        };
        let array = match largest {
            Some(_) => None,
            None => Some(self.textures(&layout, slots)?),
        };
        self.stage = Some(Stage {
            decoder,
            layout,
            array,
            surfaces: vec![None; slots],
        });
        Ok(())
    }

    fn textures(&self, layout: &Layout, count: usize) -> Result<ID3D11Texture2D, Error> {
        // VP9 has pictures with odd sizes, but textures with chroma have not.
        let [width, height] = layout.size.map(|side| side.next_multiple_of(2));
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: count as u32,
            Format: layout.format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_DECODER.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            ..Default::default()
        };
        let mut textures = None;
        // SAFETY: the device is live, the description is complete and the
        // output is valid.
        unsafe {
            self.device
                .CreateTexture2D(&desc, None, Some(&mut textures))
        }
        .map_err(failed("CreateTexture2D"))?;
        Ok(textures.ok_or(d3d::Error::Lost)?)
    }

    /// Whether the slots are the names of the pictures.
    pub fn is_array(&self) -> bool {
        self.stage.as_ref().is_none_or(|s| s.array.is_some())
    }

    fn surface(&mut self, slot: usize) -> Result<Surface, Error> {
        let stage = self.stage.as_ref().ok_or(Error::NoDecoder)?;
        if let Some(Some(surface)) = stage.surfaces.get(slot) {
            return Ok(surface.clone());
        }
        let (texture, subresource) = match &stage.array {
            Some(array) => (array.clone(), slot as u32),
            None => (self.textures(&stage.layout, 1)?, 0),
        };
        let desc = D3D11_VIDEO_DECODER_OUTPUT_VIEW_DESC {
            DecodeProfile: stage.layout.profile,
            ViewDimension: D3D11_VDOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_DECODER_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VDOV {
                    ArraySlice: subresource,
                },
            },
        };
        let mut view = None;
        // SAFETY: the texture is live, the description is complete and the
        // output is valid.
        unsafe {
            self.video
                .CreateVideoDecoderOutputView(&texture, &desc, Some(&mut view))
        }
        .map_err(failed("CreateVideoDecoderOutputView"))?;
        let surface = Surface {
            texture,
            subresource,
            view: view.ok_or(d3d::Error::Lost)?,
        };
        if let Some(stage) = &mut self.stage {
            stage.surfaces[slot] = Some(surface.clone());
        }
        Ok(surface)
    }

    /// A picture that was not decoded.
    pub fn empty(&mut self, slot: Slot) -> Result<Picture, Error> {
        let entry = slot.index as u8;
        let surface = self.surface(slot.index)?;
        self.picture(slot, surface, entry, 0)
    }

    fn picture(
        &self,
        slot: Slot,
        surface: Surface,
        entry: u8,
        value: u64,
    ) -> Result<Picture, Error> {
        let layout = &self.stage.as_ref().ok_or(Error::NoDecoder)?.layout;
        Ok(Picture {
            texture: Texture::D3d11 {
                texture: surface.texture,
                subresource: surface.subresource,
            },
            clean: None,
            format: pixel_format(layout.format),
            size: layout.size,
            entry,
            slot: Arc::new(slot),
            fence: Fence::D3d11(self.fence.clone()),
            value,
            report: Report::None,
            lost: false,
            missing: false,
            unknown: false,
            used: Vec::new(),
        })
    }

    pub fn decode(
        &mut self,
        slot: Slot,
        entry: u8,
        request: &Request<'_>,
        listener: &Arc<Listener>,
    ) -> Result<Picture, Error> {
        let surface = self.surface(slot.index)?;
        let view = &surface.view;
        let stage = self.stage.as_ref().ok_or(Error::NoDecoder)?;
        let decoder = &stage.decoder;
        // The driver can be busy for a moment.
        let mut tries = 50;
        // SAFETY: the decoder and the view belong to this device.
        while let Err(error) = unsafe { self.context.DecoderBeginFrame(decoder, view, 0, None) } {
            tries -= 1;
            if tries == 0 || ![E_PENDING, STILL_DRAWING].contains(&error.code()) {
                return Err(failed("DecoderBeginFrame")(error).into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let submitted = self.submit(decoder, request);
        // SAFETY: the frame has begun.
        unsafe { self.context.DecoderEndFrame(decoder) }.map_err(failed("DecoderEndFrame"))?;
        submitted?;
        self.value += 1;
        let done = self.completed();
        let old = self.events.iter().position(|(value, _)| *value <= done);
        let mut event = match old {
            Some(at) => self.events.swap_remove(at).1,
            None => Event::new()?,
        };
        event.reset()?;
        let fence = Fence::D3d11(self.fence.clone());
        // SAFETY: the context and the fence belong to this device.
        unsafe {
            self.signals
                .Signal(&self.fence, self.value)
                .map_err(failed("Signal"))?;
            self.signals.Flush();
        }
        fence.signal(self.value, event.raw())?;
        event.notify(listener)?;
        self.events.push((self.value, event));
        self.picture(slot, surface, entry, self.value)
    }

    fn completed(&self) -> u64 {
        // SAFETY: the fence is live.
        unsafe { self.fence.GetCompletedValue() }
    }

    fn submit(&self, decoder: &ID3D11VideoDecoder, request: &Request<'_>) -> Result<(), Error> {
        let mut filled = Vec::with_capacity(4);
        for (kind, data) in [
            (
                D3D11_VIDEO_DECODER_BUFFER_PICTURE_PARAMETERS,
                request.parameters,
            ),
            (
                D3D11_VIDEO_DECODER_BUFFER_INVERSE_QUANTIZATION_MATRIX,
                request.matrices,
            ),
            (D3D11_VIDEO_DECODER_BUFFER_SLICE_CONTROL, request.slices),
            (D3D11_VIDEO_DECODER_BUFFER_BITSTREAM, request.bitstream),
        ] {
            if data.is_empty() {
                continue;
            }
            self.fill(decoder, kind, data)?;
            filled.push(D3D11_VIDEO_DECODER_BUFFER_DESC {
                BufferType: kind,
                DataSize: data.len() as u32,
                ..Default::default()
            });
        }
        // SAFETY: the buffers were filled and released.
        unsafe { self.context.SubmitDecoderBuffers(decoder, &filled) }
            .map_err(failed("SubmitDecoderBuffers"))?;
        Ok(())
    }

    /// Copy the data to a buffer of the driver. DXVA lets a picture arrive in
    /// several parts, but NVIDIA's driver then shows wrong samples.
    fn fill(
        &self,
        decoder: &ID3D11VideoDecoder,
        kind: D3D11_VIDEO_DECODER_BUFFER_TYPE,
        data: &[u8],
    ) -> Result<(), Error> {
        let (mut room, mut memory) = (0, std::ptr::null_mut());
        // SAFETY: the driver's buffer has `room` bytes until it is released.
        unsafe {
            self.context
                .GetDecoderBuffer(decoder, kind, &mut room, &mut memory)
                .map_err(failed("GetDecoderBuffer"))?;
            let fits = data.len() <= room as usize;
            if fits {
                std::ptr::copy_nonoverlapping(data.as_ptr(), memory.cast(), data.len());
            }
            self.context
                .ReleaseDecoderBuffer(decoder, kind)
                .map_err(failed("ReleaseDecoderBuffer"))?;
            if fits {
                Ok(())
            } else {
                Err(Error::PictureTooLarge)
            }
        }
    }
}
