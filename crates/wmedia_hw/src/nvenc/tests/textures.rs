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
    /// The GPU loses the device if one of these ends before its copy, also
    /// the texture, which a refused picture returns at once.
    kept: Vec<(
        ID3D12Resource,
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
        let planes = match format {
            DXGI_FORMAT_NV12 | DXGI_FORMAT_P010 => 2,
            _ => 1,
        };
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
            self.kept.push((texture.clone(), buffer, allocator, list));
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

/// The driver does not survive overlapping registrations on one device.
#[test]
#[ignore = "requires an NVIDIA GPU and ffmpeg"]
fn two_direct3d12_sessions_share_a_device() {
    const PICTURES: u64 = 48;
    let together = std::sync::Barrier::new(2);
    let session = |api, tuning| {
        let mut gpu = Direct3d12::new();
        let device = Device::D3d12(gpu.device.clone());
        let nvenc = Nvenc::open_with(device.clone(), api).unwrap();
        let mut config = nvenc.preset(Preset::P4, tuning, PixelFormat::Nv12).unwrap();
        config.rate.lookahead = (tuning == Tuning::HighQuality).then_some(8);
        let mut encoder = nvenc
            .encoder(config, size(SIZE.0, SIZE.1), rate(60), rate(60))
            .unwrap();
        // More than the encoder holds, so that each is free when its turn comes again.
        let textures: Vec<_> = (0..24)
            .map(|n| gpu.texture(DXGI_FORMAT_NV12, &pixels(n)))
            .collect();
        together.wait();
        let (mut packets, mut reports) = (Vec::new(), Vec::new());
        for n in 0..PICTURES {
            let texture = &textures[n as usize % textures.len()];
            assert!(!encoder.uses(texture));
            encoder.send(Picture::new(texture.clone(), at(n))).unwrap();
            drain(&mut encoder, &mut packets, &mut reports);
        }
        encoder.finish().unwrap();
        drain(&mut encoder, &mut packets, &mut reports);
        assert!(!device.lost());
        check_timing(&packets, tuning == Tuning::LowLatency);
        (gpu.device, stream(&packets))
    };
    // Without the lock a round can pass by luck.
    for api in ApiVersion::ALL {
        let results = std::thread::scope(|scope| {
            [Tuning::HighQuality, Tuning::LowLatency]
                .map(|tuning| scope.spawn(move || session(api, tuning)))
                .map(|lane| lane.join().unwrap())
        });
        assert!(results[0].0 == results[1].0, "not the same device");
        for (_, stream) in results {
            let pictures = decode(stream, "nv12");
            let one = pictures.len() / PICTURES as usize;
            for (first, half) in [(0, &pictures[..24 * one]), (24, &pictures[24 * one..])] {
                let error = luma_error(half, 24);
                assert!(error < 30.0, "{api} from picture {first}: {error}");
            }
        }
    }
}

/// A device of the interface and a function that makes textures on it.
fn with_device(interface: Interface, work: impl FnOnce(Device, &mut Make)) {
    match interface {
        Interface::D3d11 => {
            let device = device();
            let Device::D3d11(d3d) = &device else {
                unreachable!()
            };
            let mut make = |format, size: (u32, u32), pixels: &[u8]| {
                let pitch = match format {
                    DXGI_FORMAT_NV12 => size.0,
                    DXGI_FORMAT_P010 => size.0 * 2,
                    _ => size.0 * 4,
                };
                sized11(d3d, format, size, pixels, pitch)
            };
            work(device.clone(), &mut make);
        }
        Interface::D3d12 => {
            let mut gpu = Direct3d12::new();
            let device = Device::D3d12(gpu.device.clone());
            work(device, &mut |format, size, pixels| {
                gpu.sized(format, size, pixels)
            });
        }
    }
}

type Make<'a> = dyn FnMut(DXGI_FORMAT, (u32, u32), &[u8]) -> Texture + 'a;

const INTERFACES: [Interface; 2] = [Interface::D3d11, Interface::D3d12];

/// Like the test of the same name for host memory.
#[test]
#[ignore = "requires an NVIDIA GPU"]
fn small_textures_work_with_lookahead() {
    use super::session::samples;
    for interface in INTERFACES {
        for (input, format) in [
            (PixelFormat::Nv12, DXGI_FORMAT_NV12),
            (PixelFormat::Bgra, DXGI_FORMAT_B8G8R8A8_UNORM),
        ] {
            for small in SMALL {
                // A new device each time, so that nothing hides a lost one.
                with_device(interface, |device, make| {
                    let mut encoder = small_encoder(&device, input, small);
                    run(&mut encoder, 24, |n| {
                        let planes = samples(input, small, |x, y| [sample(x, y, n), 110, 140]);
                        Picture::new(make(format, small, &planes.concat()), at(n))
                    });
                    assert!(!device.lost(), "{interface:?} {input:?} {small:?}");
                });
            }
        }
    }
}

/// Desktop capture delivers BGRA. The GPU converts it as the tags say.
#[test]
#[ignore = "requires an NVIDIA GPU and ffmpeg"]
fn every_listed_texture_format_keeps_its_colors() {
    use super::session::{COLORS, convert, middles, quarter, samples};
    for interface in INTERFACES {
        with_device(interface, |device, make| {
            let listed = |device: &Device| {
                let nvenc = Nvenc::open(device.clone()).unwrap();
                nvenc.capabilities().textures(interface)
            };
            for (input, format) in listed(&device) {
                let planes = samples(input, SIZE, |x, y| COLORS[quarter(x, y)]);
                let texture = make(format, SIZE, &planes.concat());
                for tuning in [Tuning::LowLatency, Tuning::HighQuality] {
                    let nvenc = Nvenc::open(device.clone()).unwrap();
                    let mut config = nvenc.preset(Preset::P4, tuning, input).unwrap();
                    config.rate.mode = RateMode::ConstantQp;
                    config.rate.constant_qp = Qp::all(8);
                    config.vui.color = Some(wmedia_core::ColorTags::BT709);
                    config.coding.depth = BitDepth::Eight;
                    let mut encoder = nvenc
                        .encoder(config, size(SIZE.0, SIZE.1), rate(60), rate(60))
                        .unwrap();
                    // The same texture again and again.
                    let (packets, _) =
                        run(&mut encoder, 6, |n| Picture::new(texture.clone(), at(n)));
                    assert!(!encoder.uses(&texture));
                    let seen = middles(&decode(stream(&packets), "yuv444p"));
                    println!("{interface:?} {format:?} {tuning:?} {seen:?}");
                    for (color, seen) in COLORS.iter().zip(seen) {
                        let (want, limit) = match input.chroma() {
                            Some(_) => (color.map(f64::from), 2.5),
                            None => (convert(*color, 0.2126, 0.0722, false), 1.5),
                        };
                        for (want, seen) in want.iter().zip(seen) {
                            let error = (want - f64::from(seen)).abs();
                            assert!(error < limit, "{interface:?} {format:?} {want} {seen}");
                        }
                    }
                }
            }
        });
    }
}

#[test]
#[ignore = "requires an NVIDIA GPU"]
fn textures_that_the_driver_refuses_never_reach_it() {
    use wmedia_core::SubmitError;
    let pixels = vec![128; (SIZE.0 * SIZE.1 * 4) as usize];
    for interface in INTERFACES {
        with_device(interface, |device, make| {
            let open = |input| {
                let nvenc = Nvenc::open(device.clone()).unwrap();
                let mut config = nvenc.preset(Preset::P1, Tuning::LowLatency, input).unwrap();
                config.coding.depth = BitDepth::Eight;
                nvenc.encoder(config, size(SIZE.0, SIZE.1), rate(60), rate(60))
            };
            for (input, format) in [
                (PixelFormat::Bgra, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB),
                (PixelFormat::Bgra, DXGI_FORMAT_B8G8R8A8_TYPELESS),
                (PixelFormat::Rgba, DXGI_FORMAT_R8G8B8A8_TYPELESS),
                (PixelFormat::Rgb10A2, DXGI_FORMAT_R10G10B10A2_TYPELESS),
            ] {
                let Ok(mut encoder) = open(input) else {
                    assert_eq!(interface, Interface::D3d12);
                    continue;
                };
                let texture = make(format, SIZE, &pixels);
                let sent = encoder.send(Picture::new(texture, at(0)));
                assert!(matches!(sent, Err(SubmitError::Unsupported(_))), "{sent:?}");
            }
            if interface == Interface::D3d12 {
                let nvenc = Nvenc::open(device.clone()).unwrap();
                let taken = nvenc.capabilities().textures(interface);
                for input in PixelFormat::ALL {
                    if !taken.iter().any(|t| t.0 == input) && input != PixelFormat::P010 {
                        let refused = Error::TextureFormat {
                            format: input,
                            interface,
                        };
                        assert_eq!(open(input).err(), Some(refused));
                    }
                }
            }
            assert!(!device.lost());
        });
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
