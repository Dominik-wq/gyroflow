// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright © 2023 Adrian <adrian.eddy at gmail>

fn main() {
    println!("cargo:rustc-check-cfg=cfg(gyroflow_uwp)");
    if std::env::var("CARGO_CFG_TARGET_VENDOR").as_deref() == Ok("uwp") {
        println!("cargo:rustc-cfg=gyroflow_uwp");
    }

    // Download lens profiles if not already present
    let project_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let db_path = std::path::PathBuf::from(format!("{project_dir}/../../resources/camera_presets/profiles.cbor.gz"));
    let target_vendor = std::env::var("CARGO_CFG_TARGET_VENDOR").unwrap_or_default();
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    // Platforms/features that embed the archive with include_bytes! in lens_profile_database.rs
    let needs_bundled = target_vendor == "uwp"
        || std::env::var_os("CARGO_FEATURE_BUNDLE_LENS_PROFILES").is_some()
        || matches!(target_os.as_str(), "android" | "ios");

    let valid_archive = |path: &std::path::Path| -> bool {
        std::fs::read(path).map(|data| data.len() > 2 && data[0] == 0x1f && data[1] == 0x8b).unwrap_or(false)
    };

    if !valid_archive(&db_path) {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let url = "https://github.com/gyroflow/lens_profiles/releases/latest/download/profiles.cbor.gz";
        let download = || -> Result<(), String> {
            let response = ureq::get(url).call().map_err(|e| format!("HTTP request failed: {e}"))?;
            let mut body = response.into_body().into_reader();
            let tmp_path = db_path.with_extension("gz.tmp");
            {
                let mut file = std::fs::File::create(&tmp_path).map_err(|e| format!("cannot create {}: {e}", tmp_path.display()))?;
                std::io::copy(&mut body, &mut file).map_err(|e| format!("download failed: {e}"))?;
            }
            if !valid_archive(&tmp_path) {
                let _ = std::fs::remove_file(&tmp_path);
                return Err("downloaded file is not a gzip archive".into());
            }
            let _ = std::fs::remove_file(&db_path);
            std::fs::rename(&tmp_path, &db_path).map_err(|e| format!("cannot move downloaded archive to {}: {e}", db_path.display()))?;
            Ok(())
        };
        if let Err(e) = download() {
            if needs_bundled {
                panic!("Failed to download bundled lens profiles from {url}: {e}. Download the file manually to {}", db_path.display());
            } else {
                println!("cargo:warning=Failed to download lens profiles from {url}: {e}");
            }
        }
    }

    if needs_bundled {
        if !valid_archive(&db_path) {
            panic!("Bundled lens profiles archive is missing or invalid at {}. Download it from https://github.com/gyroflow/lens_profiles/releases/latest/download/profiles.cbor.gz", db_path.display());
        }
        println!("cargo:rerun-if-changed={}", db_path.display());
    }
}
