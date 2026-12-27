//! Direct3D 11 and Direct3D 12 textures.
use super::session::{SMALL, small_encoder};
use super::*;
use ::windows::{
    Win32::Graphics::{Direct3D11::*, Direct3D12::*, Dxgi::Common::*},
    core::Interface as _,
};

fn pixels(n: u64) -> Vec<u8> {
    let (width, height) = SIZE;
    let luma = (0..height).flat_map(|y| (0..width).map(move |x| sample(x, y, n)));
    let chroma = (0..height / 2).flat_map(|_| (0..width).map(|x| 96 + (x % 2 * 64) as u8));
    luma.chain(chroma).collect()
}

fn texture11(device: &ID3D11Device, n: u64) -> Texture {
    filled11(device, DXGI_FORMAT_NV12, &pixels(n), SIZE.0)
}

fn filled11(device: &ID3D11Device, format: DXGI_FORMAT, pixels: &[u8], pitch: u32) -> Texture {
    sized11(device, format, SIZE, pixels, pitch)
}

fn sized11(
    device: &ID3D11Device,
    format: DXGI_FORMAT,
    size: (u32, u32),
    pixels: &[u8],
    pitch: u32,
) -> Texture {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: size.0,
        Height: size.1,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        ..Default::default()
    };
    let data = D3D11_SUBRESOURCE_DATA {
        pSysMem: pixels.as_ptr().cast(),
        SysMemPitch: pitch,
        SysMemSlicePitch: 0,
    };
    let mut texture = None;
    // SAFETY: the initial data covers all planes and outlives the call.
    unsafe { device.CreateTexture2D(&desc, Some(&data), Some(&mut texture)) }.unwrap();
    Texture::D3d11 {
        texture: texture.unwrap(),
        subresource: 0,
    }
}

#[test]
#[ignore = "requires an NVIDIA GPU and ffmpeg"]
fn direct3d11_textures_are_encoded_in_place() {
    let device = device();
    let Device::D3d11(d3d) = &device else {
        unreachable!()
    };
    let textures: Vec<_> = (0..12).map(|n| texture11(d3d, n)).collect();
    for api in ApiVersion::ALL {
        for tuning in [Tuning::LowLatency, Tuning::HighQuality] {
            let nvenc = Nvenc::open_with(device.clone(), api).unwrap();
            let config = nvenc.preset(Preset::P4, tuning, PixelFormat::Nv12).unwrap();
            let mut encoder = nvenc
                .encoder(config, size(SIZE.0, SIZE.1), rate(60), rate(60))
                .unwrap();
            let (packets, _) = run(&mut encoder, 12, |n| {
                Picture::new(textures[n as usize].clone(), at(n))
            });
            assert!(textures.iter().all(|t| !encoder.uses(t)));
            let error = luma_error(&decode(stream(&packets), "nv12"), 12);
            assert!(error < 30.0, "{api} {tuning:?} {error}");
        }
    }
}

#[test]
#[ignore = "requires an NVIDIA GPU"]
fn a_texture_can_be_repeated_while_it_is_in_use() {
    let device = device();
    let Device::D3d11(d3d) = &device else {
        unreachable!()
    };
    let texture = texture11(d3d, 0);
    let nvenc = Nvenc::open(device.clone()).unwrap();
    let config = nvenc
        .preset(Preset::P4, Tuning::HighQuality, PixelFormat::Nv12)
        .unwrap();
    let mut encoder = nvenc
        .encoder(config, size(SIZE.0, SIZE.1), rate(60), rate(60))
        .unwrap();
    for n in 0..3 {
        encoder.send(Picture::new(texture.clone(), at(n))).unwrap();
    }
    assert!(encoder.uses(&texture));
    encoder.finish().unwrap();
    let (mut packets, mut reports) = (Vec::new(), Vec::new());
    drain(&mut encoder, &mut packets, &mut reports);
    assert_eq!(packets.len(), 3);
    assert!(!encoder.uses(&texture));
}

#[test]
#[ignore = "requires an NVIDIA GPU"]
fn foreign_and_mismatched_textures_are_returned() {
    let (mine, other) = (device(), device());
    let Device::D3d11(d3d) = &other else {
        unreachable!()
    };
    let texture = texture11(d3d, 0);
    let mut pool = FramePool::new(size(SIZE.0, SIZE.1), 1).unwrap();
    for (device, format, image) in [
        (mine.clone(), PixelFormat::Nv12, Some(texture.clone())),
        (other.clone(), PixelFormat::Bgra, Some(texture.clone())),
        (mine, PixelFormat::Bgra, None),
    ] {
        let nvenc = Nvenc::open(device).unwrap();
        let config = nvenc
            .preset(Preset::P1, Tuning::LowLatency, format)
            .unwrap();
        let mut encoder = nvenc
            .encoder(config, size(SIZE.0, SIZE.1), rate(60), rate(60))
            .unwrap();
        let picture = match image {
            Some(texture) => Picture::new(texture, at(0)),
            None => nv12(&mut pool, 0),
        };
        assert!(matches!(
            encoder.send(picture),
            Err(wmedia_core::SubmitError::Unsupported(_))
        ));
    }
}

struct Direct3d12 {
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    value: u64,
    kept: Vec<(
        ID3D12Resource,
        ID3D12CommandAllocator,
        ID3D12GraphicsCommandList,
    )>,
}

impl Direct3d12 {
    fn new() -> Self {
        let luid = probe().unwrap()[0].adapter.luid;
        let Device::D3d12(device) = Device::on_adapter(luid, Interface::D3d12).unwrap() else {
            unreachable!()
        };
        // SAFETY: plain object creation with valid arguments.
        unsafe {
            let queue = device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })
                .unwrap();
            let fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            Self {
                device,
                queue,
                fence,
                value: 0,
                kept: Vec::new(),
            }
        }
    }

    fn resource(&self, desc: &D3D12_RESOURCE_DESC, upload: bool) -> ID3D12Resource {
        let heap = D3D12_HEAP_PROPERTIES {
            Type: if upload {
                D3D12_HEAP_TYPE_UPLOAD
            } else {
                D3D12_HEAP_TYPE_DEFAULT
            },
            CreationNodeMask: 1,
            VisibleNodeMask: 1,
            ..Default::default()
        };
        let state = if upload {
            D3D12_RESOURCE_STATE_GENERIC_READ
        } else {
            D3D12_RESOURCE_STATE_COPY_DEST
        };
        let mut resource = None;
        // SAFETY: all pointers refer to locals.
        unsafe {
            self.device
                .CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_NONE,
                    desc,
                    state,
                    None,
                    &mut resource,
                )
                .unwrap();
        }
        resource.unwrap()
    }

    /// Start copying `pixels` into a new texture and return without waiting.
    fn texture(&mut self, format: DXGI_FORMAT, pixels: &[u8]) -> Texture {
        self.sized(format, SIZE, pixels)
    }

    fn sized(&mut self, format: DXGI_FORMAT, size: (u32, u32), pixels: &[u8]) -> Texture {
        let sample = DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: size.0.into(),
            Height: size.1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: sample,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            ..Default::default()
        };
        let texture = self.resource(&desc, false);
        let planes = if format == DXGI_FORMAT_NV12 { 2 } else { 1 };
        let mut layouts = [D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); 2];
        let (mut rows, mut row_bytes, mut total) = ([0u32; 2], [0u64; 2], 0);
        // SAFETY: buffers have room for each plane as reported by the device,
        // and objects stay alive in self.kept until the test ends.
        unsafe {
            self.device.GetCopyableFootprints(
                &desc,
                0,
                planes,
                0,
                Some(layouts.as_mut_ptr()),
                Some(rows.as_mut_ptr()),
                Some(row_bytes.as_mut_ptr()),
                Some(&mut total),
            );
            let buffer = self.resource(
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Width: total,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    SampleDesc: sample,
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    ..Default::default()
                },
                true,
            );
            let mut target = std::ptr::null_mut();
            buffer.Map(0, None, Some(&mut target)).unwrap();
            let mut source = pixels;
            for plane in 0..planes as usize {
                let start = target.cast::<u8>().add(layouts[plane].Offset as usize);
                for row in 0..rows[plane] as usize {
                    let (line, rest) = source.split_at(row_bytes[plane] as usize);
                    let at = start.add(row * layouts[plane].Footprint.RowPitch as usize);
                    std::ptr::copy_nonoverlapping(line.as_ptr(), at, line.len());
                    source = rest;
                }
            }
            buffer.Unmap(0, None);
            let kind = D3D12_COMMAND_LIST_TYPE_DIRECT;
            let allocator: ID3D12CommandAllocator =
                self.device.CreateCommandAllocator(kind).unwrap();
            let list: ID3D12GraphicsCommandList = self
                .device
                .CreateCommandList(0, kind, &allocator, None)
                .unwrap();
            for plane in 0..planes {
                let from = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(&buffer),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                        PlacedFootprint: layouts[plane as usize],
                    },
                };
                let to = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(&texture),
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                        SubresourceIndex: plane,
                    },
                };
                list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
            }
            list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
                Anonymous: D3D12_RESOURCE_BARRIER_0 {
                    Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                        pResource: std::mem::transmute_copy(&texture),
                        Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                        StateBefore: D3D12_RESOURCE_STATE_COPY_DEST,
                        StateAfter: D3D12_RESOURCE_STATE_COMMON,
                    }),
                },
                ..Default::default()
            }]);
            list.Close().unwrap();
            self.queue
                .ExecuteCommandLists(&[Some(list.cast().unwrap())]);
            self.value += 1;
            self.queue.Signal(&self.fence, self.value).unwrap();
            self.kept.push((buffer, allocator, list));
        }
        Texture::D3d12 {
            texture,
            fence: self.fence.clone(),
            value: self.value,
        }
    }
}

#[test]
#[ignore = "requires an NVIDIA GPU and ffmpeg"]
fn direct3d12_textures_wait_for_their_fence() {
    let mut gpu = Direct3d12::new();
    for api in ApiVersion::ALL {
        for tuning in [Tuning::LowLatency, Tuning::HighQuality] {
            let nvenc = Nvenc::open_with(Device::D3d12(gpu.device.clone()), api).unwrap();
            let config = nvenc.preset(Preset::P4, tuning, PixelFormat::Nv12).unwrap();
            let mut encoder = nvenc
                .encoder(config, size(SIZE.0, SIZE.1), rate(60), rate(60))
                .unwrap();
            let mut used = Vec::new();
            let (packets, _) = run(&mut encoder, 12, |n| {
                let texture = gpu.texture(DXGI_FORMAT_NV12, &pixels(n));
                used.push(texture.clone());
                Picture::new(texture, at(n))
            });
            check_timing(&packets, tuning == Tuning::LowLatency);
            assert!(used.iter().all(|t| !encoder.uses(t)));
            let error = luma_error(&decode(stream(&packets), "nv12"), 12);
            assert!(error < 30.0, "{api} {tuning:?} {error}");
        }
    }
}

/// Like the test of the same name for host memory.
#[test]
#[ignore = "requires an NVIDIA GPU"]
fn small_textures_work_with_lookahead() {
    let mut gpu = Direct3d12::new();
    for small in SMALL {
        let (width, height) = small;
        let nv12 = |n: u64| {
            let luma = (0..height).flat_map(|y| (0..width).map(move |x| sample(x, y, n)));
            let chroma = std::iter::repeat_n(128, (width * height / 2) as usize);
            luma.chain(chroma).collect::<Vec<_>>()
        };
        let device = device();
        let Device::D3d11(d3d) = &device else {
            unreachable!()
        };
        run(
            &mut small_encoder(&device, PixelFormat::Nv12, small),
            24,
            |n| {
                Picture::new(
                    sized11(d3d, DXGI_FORMAT_NV12, small, &nv12(n), width),
                    at(n),
                )
            },
        );
        let device = Device::D3d12(gpu.device.clone());
        run(
            &mut small_encoder(&device, PixelFormat::Nv12, small),
            24,
            |n| Picture::new(gpu.sized(DXGI_FORMAT_NV12, small, &nv12(n)), at(n)),
        );
    }
}

/// Desktop capture delivers BGRA. The GPU converts it as the tags say.
#[test]
#[ignore = "requires an NVIDIA GPU and ffmpeg"]
fn bgra_textures_are_converted_as_tagged() {
    use super::session::{COLORS, convert, middles, quarter};
    let pixels: Vec<u8> = (0..SIZE.1)
        .flat_map(|y| (0..SIZE.0).map(move |x| COLORS[quarter(x, y)]))
        .flat_map(|[r, g, b]| [b, g, r, 255])
        .collect();
    let mut gpu = Direct3d12::new();
    for direct3d12 in [false, true] {
        let device = if direct3d12 {
            Device::D3d12(gpu.device.clone())
        } else {
            device()
        };
        let nvenc = Nvenc::open(device.clone()).unwrap();
        let mut config = nvenc
            .preset(Preset::P4, Tuning::LowLatency, PixelFormat::Bgra)
            .unwrap();
        config.rate.mode = RateMode::ConstantQp;
        config.rate.constant_qp = Qp::all(8);
        config.vui.color = Some(wmedia_core::ColorTags::BT709);
        let mut encoder = nvenc
            .encoder(config, size(SIZE.0, SIZE.1), rate(60), rate(60))
            .unwrap();
        let (packets, _) = run(&mut encoder, 4, |n| {
            let texture = if let Device::D3d11(d3d) = &device {
                filled11(d3d, DXGI_FORMAT_B8G8R8A8_UNORM, &pixels, SIZE.0 * 4)
            } else {
                gpu.texture(DXGI_FORMAT_B8G8R8A8_UNORM, &pixels)
            };
            Picture::new(texture, at(n))
        });
        let seen = middles(&decode(stream(&packets), "yuv444p"));
        for (rgb, seen) in COLORS.iter().zip(seen) {
            for (want, seen) in convert(*rgb, 0.2126, 0.0722, false).iter().zip(seen) {
                assert!((want - f64::from(seen)).abs() < 1.5, "{want} {seen}");
            }
        }
    }
}

fn on_new_thread<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| scope.spawn(work).join().unwrap())
}

/// Each step runs on a thread of its own, which ends before the next begins.
#[test]
#[ignore = "requires an NVIDIA GPU and ffmpeg"]
fn an_encoder_moves_between_threads() {
    #[derive(Clone, Copy, Debug)]
    enum Source {
        Host,
        D3d11,
        D3d12,
    }
    let device11 = device();
    let Device::D3d11(d3d) = &device11 else {
        unreachable!()
    };
    let mut gpu = Direct3d12::new();
    let device12 = Device::D3d12(gpu.device.clone());
    let mut pool = FramePool::new(size(SIZE.0, SIZE.1), 1).unwrap();
    for (api, tuning, source) in ApiVersion::ALL.into_iter().flat_map(|api| {
        [Tuning::LowLatency, Tuning::HighQuality]
            .into_iter()
            .flat_map(move |tuning| {
                [Source::Host, Source::D3d11, Source::D3d12].map(|source| (api, tuning, source))
            })
    }) {
        let mut picture = |n| match source {
            Source::Host => nv12(&mut pool, n),
            Source::D3d11 => Picture::new(texture11(d3d, n), at(n)),
            Source::D3d12 => Picture::new(gpu.texture(DXGI_FORMAT_NV12, &pixels(n)), at(n)),
        };
        let open = || {
            let device = match source {
                Source::D3d12 => &device12,
                _ => &device11,
            };
            let nvenc = Nvenc::open_with(device.clone(), api).unwrap();
            let mut config = nvenc.preset(Preset::P4, tuning, PixelFormat::Nv12).unwrap();
            config.queue = 8;
            nvenc
                .encoder(config, size(SIZE.0, SIZE.1), rate(60), rate(60))
                .unwrap()
        };

        let mut encoder = on_new_thread(open);
        let mut encoder = on_new_thread(|| {
            for n in 0..6 {
                encoder.send(picture(n)).unwrap();
            }
            encoder
        });
        let (encoder, packets) = on_new_thread(|| {
            let (mut packets, mut reports) = (Vec::new(), Vec::new());
            drain(&mut encoder, &mut packets, &mut reports);
            for n in 6..12 {
                encoder.send(picture(n)).unwrap();
                drain(&mut encoder, &mut packets, &mut reports);
            }
            encoder.finish().unwrap();
            drain(&mut encoder, &mut packets, &mut reports);
            assert!(matches!(encoder.receive(), Ok(Output::End)));
            (encoder, packets)
        });
        on_new_thread(|| drop(encoder));
        assert_eq!(packets.len(), 12, "{api} {tuning:?} {source:?}");
        check_timing(&packets, tuning == Tuning::LowLatency);
        let error = luma_error(&decode(stream(&packets), "nv12"), 12);
        assert!(error < 30.0, "{api} {tuning:?} {source:?} {error}");

        // Release with pictures in flight.
        let mut encoder = on_new_thread(open);
        for n in 0..4 {
            encoder.send(picture(n)).unwrap();
        }
        on_new_thread(|| drop(encoder));
    }
}
