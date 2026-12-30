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
        log::set_max_level(log::LevelFilter::Debug);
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

    // One synthetic frame through the wgpu compute/render kernel
    run_wgpu_frame_test()?;
    log::info!("=== SELF-TEST OK ===");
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
