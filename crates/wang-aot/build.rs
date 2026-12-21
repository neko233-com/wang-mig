//! Build the runtime-object table for the in-tree AOT linker.
//!
//! All four freestanding Win64 runtime COFF objects are tracked so the
//! host-independent in-tree PE linker works from macOS/Linux cross builds as
//! well as Windows. `scripts/build-aot-runtime.ps1` (MSVC) and
//! `scripts/build-aot-runtime-cross.sh` (clang cross) regenerate them; the
//! manifest still tolerates partial checkouts without falling back to the VM.

#[path = "build_support/asset_manifest.rs"]
mod asset_manifest;
#[path = "build_support/windows_pair.rs"]
mod windows_pair;
#[path = "build_support/win64_deadline_production_assets.rs"]
mod win64_deadline_production_assets;

use std::{env, fs, path::PathBuf};

fn main() {
    let package = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let assets = package.join("assets");
    println!("cargo:rerun-if-changed={}", assets.display());
    let names = asset_manifest::discover(&assets)
        .unwrap_or_else(|e| panic!("cannot enumerate AOT assets in {}: {e}", assets.display()));

    if env::var("TARGET").is_ok_and(|t| t.starts_with("x86_64-pc-windows-")) {
        windows_pair::validate(&assets, &names).unwrap_or_else(|e| {
            panic!(
                "Incompatible Windows AOT runtime: {e}. Run pwsh -NoProfile -File \
                 scripts/build-aot-runtime.ps1 and rebuild wang-cli. For just a stale types \
                 marker, pass -TypesOnly to the script."
            )
        });
        let missing = asset_manifest::missing_windows_objects(&names);
        if !missing.is_empty() {
            println!(
                "cargo:warning=Incomplete Windows AOT runtime: missing {}. Native linking may fail; \
                 run pwsh -NoProfile -File scripts/build-aot-runtime.ps1 and rebuild wang-cli.",
                missing.join(", ")
            );
        }
    }

    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("wang_aot_assets.rs"), asset_manifest::render(&names))
        .expect("cannot write AOT asset manifest");

    if env::var_os("CARGO_FEATURE_WIN64_DEADLINE_PRODUCTION_ASSETS").is_some() {
        let host = env::var("HOST").expect("Cargo HOST is required");
        let target = env::var("TARGET").expect("Cargo TARGET is required");
        win64_deadline_production_assets::checked_build_snapshot(&package, &out, &host, &target)
            .unwrap_or_else(|e| panic!("Cannot qualify Win64 deadline production assets: {e}"));
    }
}
