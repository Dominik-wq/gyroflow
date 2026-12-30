// SPDX-License-Identifier: GPL-3.0-or-later
//! Thin C ABI around `gyroflow-core` for the Xbox UWP application.

use std::collections::HashSet;
use std::ffi::{c_char, c_int};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use gyroflow_core::gpu::wgpu::WgpuWrapper;
use gyroflow_core::gpu::{BufferDescription, BufferSource, Buffers};
use gyroflow_core::stabilization::distortion_models::DistortionModel;
use gyroflow_core::stabilization::{FrameTransform, KernelParams};
use gyroflow_core::{settings, stabilization, StabilizationManager};

type LogCallback = extern "C" fn(c_int, *const c_char);

static LOG_CALLBACK: AtomicUsize = AtomicUsize::new(0);
static LOGGER_INIT: std::sync::Once = std::sync::Once::new();

struct CallbackLogger;

impl log::Log for CallbackLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Debug
    }

    fn log(&self, record: &log::Record<'_>) {
        let ptr = LOG_CALLBACK.load(Ordering::Acquire);
        if ptr == 0 {
            return;
        }
        // SAFETY: only `gf_ffi_set_log_callback` stores non-zero values, always from `LogCallback`.
        let callback: LogCallback = unsafe { std::mem::transmute::<usize, LogCallback>(ptr) };
        let message = format!("[{}] {}: {}\0", record.level(), record.target(), record.args());
        callback(record.level() as c_int, message.as_ptr() as *const c_char);
    }

    fn flush(&self) {}
}

static LOGGER: CallbackLogger = CallbackLogger;

fn init_logger() {
    LOGGER_INIT.call_once(|| {
        let _ = log::set_logger(&LOGGER);
        // Keep release/Phase 0 reports readable. Naga/WGPU Debug output can be
        // hundreds of thousands of lines and push the useful FFI results out
        // of the 512 KB engine log buffer.
        log::set_max_level(log::LevelFilter::Info);
    });
}

fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_owned()
    }
}

static VERSION: &[u8] = b"gyroflow-xbox-ffi 0.1.0\0";

/// Version string of the FFI crate. Valid for the lifetime of the process.
#[no_mangle]
pub extern "C" fn gf_ffi_version() -> *const c_char {
    VERSION.as_ptr() as *const c_char
}

/// Registers the callback receiving every Rust log record. Passing `None` disables forwarding.
#[no_mangle]
pub extern "C" fn gf_ffi_set_log_callback(cb: Option<LogCallback>) {
    init_logger();
    let value = cb.map(|f| f as usize).unwrap_or(0);
    LOG_CALLBACK.store(value, Ordering::Release);
}

/// Initializes the Rust core: registers the package local data directory used for settings and
/// cached lens profiles. Returns 0 on success.
///
/// # Safety
/// `data_dir` must point to `data_dir_len` readable bytes of UTF-8.
#[no_mangle]
pub unsafe extern "C" fn gf_ffi_init(data_dir: *const u8, data_dir_len: usize) -> c_int {
    init_logger();
    if data_dir.is_null() || data_dir_len == 0 {
        log::error!("gf_ffi_init: null or empty data directory");
        return 1;
    }
    // SAFETY: the caller guarantees the pointer and length.
    let bytes = unsafe { std::slice::from_raw_parts(data_dir, data_dir_len) };
    let Ok(dir) = std::str::from_utf8(bytes) else {
        log::error!("gf_ffi_init: data directory is not valid UTF-8");
        return 2;
    };
    let path = PathBuf::from(dir);
    if let Err(e) = std::fs::create_dir_all(&path) {
        log::error!("gf_ffi_init: cannot create {}: {e}", path.display());
        return 3;
    }
    settings::set_data_dir(path.clone());
    log::info!("Rust core initialized, data dir: {}", path.display());
    0
}

/// Runs the Phase 0 diagnostics: core init, wgpu/DX12 adapter creation, bundled lens profile
/// loading and one GPU frame pass. Returns 0 when every step succeeds.
#[no_mangle]
pub extern "C" fn gf_ffi_run_self_test() -> c_int {
    init_logger();
    match std::panic::catch_unwind(run_self_test) {
        Ok(Ok(())) => 0,
        Ok(Err(e)) => {
            log::error!("SELF-TEST FAILED: {e}");
            1
        }
        Err(payload) => {
            log::error!("SELF-TEST PANICKED: {}", panic_message(payload));
            2
        }
    }
}

fn run_self_test() -> Result<(), String> {
    let data_dir = settings::data_dir();
    log::info!("=== Gyroflow Xbox FFI self-test ===");
    log::info!("core data dir: {}", data_dir.display());
    std::fs::create_dir_all(&data_dir).map_err(|e| format!("cannot create data dir: {e}"))?;

    let probe = data_dir.join(".write_probe");
    std::fs::write(&probe, b"ok").map_err(|e| format!("data dir is not writable: {e}"))?;
    let _ = std::fs::remove_file(&probe);
    log::info!("data dir writable: ok");

    // wgpu / DX12 adapter
    let ctx = gyroflow_core::gpu::initialize_contexts();
    match &ctx {
        Some((name, list)) => log::info!("GPU context: {name} | {list}"),
        None => log::warn!("GPU context not initialized (initialize_contexts returned None)"),
    }
    let devices = WgpuWrapper::list_devices();
    log::info!("wgpu adapters ({}): {:?}", devices.len(), devices);

    // Bundled lens profiles
    let manager = StabilizationManager::default();
    {
        let mut db = manager.lens_profile_db.write();
        db.load_all();
        db.prepare_list_for_ui();
        let empty = HashSet::new();
        let matches = db.search("RunCam Thumb 2", &empty, 0, 0);
        log::info!(
            "lens profile database: version {}, RunCam Thumb 2 matches: {}{}",
            db.version,
            matches.len(),
            matches
                .first()
                .map(|m| format!(" (best: {})", m.0))
                .unwrap_or_default()
        );
        if matches.is_empty() {
            return Err("RunCam Thumb 2 profile not found in bundled database".into());
        }
    }

    // Isolate DX12 render-target/readback and RGBA8 texture upload first.
    run_wgpu_minimal_render_test()?;
    run_wgpu_minimal_texture_test()?;

    // One synthetic frame through the Gyroflow wgpu compute/render kernel.
    run_wgpu_frame_test()?;
    log::info!("=== SELF-TEST OK ===");
    Ok(())
}

fn run_wgpu_minimal_render_test() -> Result<(), String> {
    use wgpu::{
        Backends, BufferUsages, Color, ColorTargetState, ColorWrites,
        CommandEncoderDescriptor, InstanceDescriptor,
        Instance, LoadOp, MapMode, MultisampleState, Operations,
        Origin3d, PrimitiveState, PrimitiveTopology,
        RenderPassDescriptor, ShaderModuleDescriptor, ShaderSource,
        StoreOp, TexelCopyBufferInfo, TexelCopyBufferLayout,
        TexelCopyTextureInfo, TextureAspect, TextureDescriptor,
        TextureDimension, TextureFormat, TextureUsages, TextureViewDescriptor,
        VertexState,
    };

    let mut instance_desc = InstanceDescriptor::new_without_display_handle();
    instance_desc.backends = Backends::DX12;
    let instance = Instance::new(instance_desc);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .map_err(|e| format!("minimal DX12 test: no adapter: {e:?}"))?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("gyroflow-xbox-minimal-test"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::default(),
        memory_hints: wgpu::MemoryHints::Performance,
        default_queue: wgpu::QueueDescriptor { label: Some("gyroflow-xbox-minimal-test") },
        trace: wgpu::Trace::Off,
        experimental_features: wgpu::ExperimentalFeatures::disabled(),
    }))
    .map_err(|e| format!("minimal DX12 test: request_device failed: {e:?}"))?;

    const W: u32 = 64;
    const H: u32 = 64;
    let target = device.create_texture(&TextureDescriptor {
        label: Some("minimal-render-target"),
        size: wgpu::Extent3d { width: W, height: H, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Rgba8Unorm,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        texture_binding_view_dimension: None,
        view_formats: &[],
    });
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("minimal-readback"),
        size: (W * H * 4) as u64,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let shader = device.create_shader_module(ShaderModuleDescriptor {
        label: Some("minimal-red-shader"),
        source: ShaderSource::Wgsl(std::borrow::Cow::Borrowed(r#"
            @vertex
            fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
                let p = array<vec2<f32>, 3>(
                    vec2<f32>(-1.0, -3.0),
                    vec2<f32>(3.0, 1.0),
                    vec2<f32>(-1.0, 1.0)
                );
                return vec4<f32>(p[i], 0.0, 1.0);
            }

            @fragment
            fn fs() -> @location(0) vec4<f32> {
                return vec4<f32>(1.0, 0.0, 0.0, 1.0);
            }
        "#)),
    });

    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("minimal-pipeline-layout"),
        bind_group_layouts: &[],
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("minimal-render-pipeline"),
        layout: Some(&pipeline_layout),
        vertex: VertexState {
            module: &shader,
            entry_point: Some("vs"),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs"),
            targets: &[Some(ColorTargetState {
                format: TextureFormat::Rgba8Unorm,
                blend: None,
                write_mask: ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: PrimitiveState {
            topology: PrimitiveTopology::TriangleList,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });

    let view = target.create_view(&TextureViewDescriptor::default());
    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
        label: Some("minimal-render-encoder"),
    });
    {
        let mut rpass = encoder.begin_render_pass(&RenderPassDescriptor {
            label: Some("minimal-render-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Color::BLACK),
                    store: StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        rpass.set_pipeline(&pipeline);
        rpass.draw(0..3, 0..1);
    }
    encoder.copy_texture_to_buffer(
        TexelCopyTextureInfo {
            texture: &target,
            mip_level: 0,
            origin: Origin3d::ZERO,
            aspect: TextureAspect::All,
        },
        TexelCopyBufferInfo {
            buffer: &staging,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(W * 4),
                rows_per_image: Some(H),
            },
        },
        wgpu::Extent3d { width: W, height: H, depth_or_array_layers: 1 },
    );

    let submission = queue.submit([encoder.finish()]);
    let slice = staging.slice(..);
    let (sender, receiver) = futures_intrusive::channel::shared::oneshot_channel();
    slice.map_async(MapMode::Read, move |result| {
        let _ = sender.send(result);
    });
    let poll_result = device.poll(wgpu::PollType::Wait { submission_index: submission.into(), timeout: None });
    log::info!("minimal DX12 render/readback poll: {:?}", poll_result);

    let mut pixel = [0u8; 4];
    let red_bytes;
    match pollster::block_on(receiver.receive()) {
        Some(Ok(())) => {
            let data = slice.get_mapped_range().map_err(|e| format!("minimal DX12 test: get_mapped_range failed: {e:?}"))?;
            red_bytes = data.chunks_exact(4).filter(|p| p[0] > 200 && p[1] < 20 && p[2] < 20 && p[3] > 200).count();
            let i = ((H as usize / 2) * (W as usize * 4)) + (W as usize / 2) * 4;
            pixel.copy_from_slice(&data[i..i + 4]);
            drop(data);
            staging.unmap();
        }
        result => {
            return Err(format!("minimal DX12 render/readback mapping failed: {result:?}"));
        }
    }

    let total_pixels = (W * H) as usize;
    log::info!(
        "minimal DX12 render/readback: center={pixel:?}, red_pixels={red_bytes}/{total_pixels}",
    );
    if red_bytes == 0 {
        return Err("minimal DX12 render/readback produced no red pixels".to_string());
    }
    Ok(())
}

fn run_wgpu_minimal_texture_test() -> Result<(), String> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::DX12,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .map_err(|e| format!("minimal texture test: no adapter: {e:?}"))?;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("gyroflow-xbox-minimal-texture-test"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::default(),
        memory_hints: wgpu::MemoryHints::Performance,
        trace: wgpu::Trace::Off,
        experimental_features: wgpu::ExperimentalFeatures::disabled(),
        default_queue: wgpu::QueueDescriptor { label: Some("gyroflow-xbox-minimal-texture-test") },
    }))
    .map_err(|e| format!("minimal texture test: request_device failed: {e:?}"))?;

    const W: u32 = 64;
    const H: u32 = 64;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("minimal-input-texture"),
        size: wgpu::Extent3d { width: W, height: H, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
        texture_binding_view_dimension: None,
        view_formats: &[],
    });
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("minimal-texture-readback"),
        size: (W * H * 4) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    let pixels = vec![200u8; (W * H * 4) as usize];
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(W * 4),
            rows_per_image: Some(H),
        },
        wgpu::Extent3d { width: W, height: H, depth_or_array_layers: 1 },
    );

    let output = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("minimal-sampled-output"),
        size: wgpu::Extent3d { width: W, height: H, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        texture_binding_view_dimension: None,
        view_formats: &[],
    });

    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("minimal-texture-sampling-shader"),
        source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(r#"
            @group(0) @binding(0) var input: texture_2d<f32>;

            @vertex
            fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
                let p = array<vec2<f32>, 3>(
                    vec2<f32>(-1.0, -3.0),
                    vec2<f32>(3.0, 1.0),
                    vec2<f32>(-1.0, 1.0)
                );
                return vec4<f32>(p[i], 0.0, 1.0);
            }

            @fragment
            fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
                let p = vec2<i32>(i32(pos.x), i32(pos.y));
                return textureLoad(input, p, 0);
            }
        "#)),
    });

    let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("minimal-texture-bind-layout"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        }],
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("minimal-texture-pipeline-layout"),
        bind_group_layouts: &[Some(&bind_group_layout)],
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("minimal-texture-sampling-pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs"),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs"),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba8Unorm,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("minimal-texture-bind-group"),
        layout: &bind_group_layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::TextureView(&texture.create_view(&wgpu::TextureViewDescriptor::default())),
        }],
    });

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("minimal-texture-sampling-copy"),
    });
    {
        let view = output.create_view(&wgpu::TextureViewDescriptor::default());
        let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("minimal-texture-sampling-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        rpass.set_pipeline(&pipeline);
        rpass.set_bind_group(0, &bind_group, &[]);
        rpass.draw(0..3, 0..1);
    }
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &output,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(W * 4),
                rows_per_image: Some(H),
            },
        },
        wgpu::Extent3d { width: W, height: H, depth_or_array_layers: 1 },
    );
    let submission = queue.submit([encoder.finish()]);

    let slice = staging.slice(..);
    let (sender, receiver) = futures_intrusive::channel::shared::oneshot_channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = sender.send(result);
    });
    let poll_result = device.poll(wgpu::PollType::Wait { submission_index: submission.into(), timeout: None });

    let mut first = [0u8; 4];
    let mut center = [0u8; 4];
    let nonzero;
    match pollster::block_on(receiver.receive()) {
        Some(Ok(())) => {
            let data = slice.get_mapped_range()
                .map_err(|e| format!("minimal texture test: get_mapped_range failed: {e:?}"))?;
            first.copy_from_slice(&data[0..4]);
            let i = ((H as usize / 2) * (W as usize * 4)) + (W as usize / 2) * 4;
            center.copy_from_slice(&data[i..i + 4]);
            nonzero = data.iter().filter(|&&b| b != 0).count();
            drop(data);
            staging.unmap();
        }
        result => {
            return Err(format!("minimal texture test: mapping failed: {result:?}"));
        }
    }

    let total = (W * H * 4) as usize;
    log::info!(
        "minimal DX12 texture sampling/upload/readback poll: {:?}; first={first:?}, center={center:?}, nonzero={nonzero}/{total}",
        poll_result
    );
    if nonzero == 0 || center != [200, 200, 200, 200] {
        return Err("minimal DX12 texture upload/readback produced invalid RGBA".to_string());
    }
    Ok(())
}

fn run_wgpu_frame_test() -> Result<(), String> {
    let width = 64usize;
    let height = 64usize;
    let stride = width * 4;
    let mut input = vec![200u8; stride * height];
    let mut output = vec![0u8; stride * height];

    let mut params = KernelParams::default();
    params.width = width as i32;
    params.height = height as i32;
    params.stride = stride as i32;
    params.output_width = width as i32;
    params.output_height = height as i32;
    params.output_stride = stride as i32;
    params.matrix_count = 1;
    params.interpolation = 2;
    params.bytes_per_pixel = 4;
    params.pix_element_count = 4;
    params.fov = 1.0;
    params.f = [width as f32, width as f32];
    params.c = [width as f32 / 2.0, height as f32 / 2.0];
    params.k[0] = 0.0;
    params.k[1] = 0.0;
    params.k[2] = 0.0;
    params.k[3] = 0.0;
    params.source_rect = [0, 0, width as i32, height as i32];
    params.output_rect = [0, 0, width as i32, height as i32];
    params.max_pixel_value = 1.0;
    params.pixel_value_limit = 1.0;
    params.safe_area_rect = [0.0, 0.0, width as f32, height as f32];
    params.canvas_scale = 1.0;
    params.lens_correction_amount = 1.0;
    params.field_limit = std::f32::consts::FRAC_PI_2;

    let mut buffers = Buffers {
        input: BufferDescription {
            size: (width, height, stride),
            data: BufferSource::Cpu { buffer: &mut input },
            ..Default::default()
        },
        output: BufferDescription {
            size: (width, height, stride),
            data: BufferSource::Cpu { buffer: &mut output },
            ..Default::default()
        },
    };

    let wrapper = WgpuWrapper::new(
        &params,
        (gyroflow_core::wgpu::TextureFormat::Rgba8Unorm, "f32", true),
        DistortionModel::default(),
        None,
        &buffers,
        16,
    )
    .map_err(|e| format!("WgpuWrapper::new failed: {e:?}"))?;

    let mut transform = FrameTransform::default();
    transform.matrices = vec![[
        1.0, 0.0, 0.0, 0.0,
        0.0, 1.0, 0.0, 0.0,
        0.0, 0.0, 1.0, 0.0,
        0.0, 0.0, 0.0, 1.0,
    ]];
    transform.kernel_params = params;
    transform.kernel_params.flags = 0;
    transform.fov = 1.0;
    transform.minimal_fov = 1.0;

    let ok = wrapper.undistort_image(&mut buffers, &transform, &[]);
    drop(buffers);
    if !ok {
        return Err("WgpuWrapper::undistort_image returned false".into());
    }
    let nonzero = output.iter().filter(|&&b| b != 0).count();
    let sample_pixels: Vec<[u8; 4]> = [0, 1, 31, 32, 63]
        .iter()
        .flat_map(|&y| [0, 1, 31, 32, 63].map(|x| {
            let i = y * stride + x * 4;
            [output[i], output[i + 1], output[i + 2], output[i + 3]]
        }))
        .collect();
    log::info!(
        "wgpu frame test: {width}x{height}, nonzero output bytes: {}/{}, samples: {:?}",
        nonzero,
        output.len(),
        sample_pixels
    );
    if nonzero == 0 {
        return Err("wgpu frame output is all zeros (shader/render/readback gave no data)".into());
    }
    Ok(())
}

/// Initializes the core and returns the list of available GPU devices as a newline separated
/// string. Kept small for Phase 0; the full job API is added in later phases.
#[no_mangle]
pub extern "C" fn gf_ffi_list_gpu_devices() -> c_int {
    init_logger();
    let devices = stabilization::GPU_LIST.read().clone();
    log::info!("GPU devices: {:?}", devices);
    0
}
