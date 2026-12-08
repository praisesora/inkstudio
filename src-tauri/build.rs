use std::path::{Path, PathBuf};

/// DXC files the engine loads from next to `ink-studio.exe` (see `GpuRenderer::bundled_dxc_path`).
const DXC_FILES: [&str; 2] = ["dxcompiler.dll", "dxil.dll"];

fn main() {
    stage_dxc();
    tauri_build::build()
}

/// Copies the redistributable DXC shader compiler (`dxcompiler.dll` + `dxil.dll`, v1.8.2502+)
/// into `src-tauri/dxc/`, which `tauri.conf.json` bundles next to the executable (and which
/// `tauri dev` copies into `target/<profile>/`). Source: `INK_DXC_DIR` if set, else the newest
/// Windows SDK `Redist\D3D\<arch>` folder. Without them the engine falls back to FXC, which works
/// but compiles shaders several times slower.
fn stage_dxc() {
    println!("cargo:rerun-if-env-changed=INK_DXC_DIR");
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let dest_dir = manifest_dir.join("dxc");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => "x64",
        Ok("aarch64") => "arm64",
        Ok("x86") => "x86",
        _ => return,
    };

    let source = std::env::var_os("INK_DXC_DIR")
        .map(PathBuf::from)
        .or_else(|| find_sdk_redist(arch))
        .filter(|dir| DXC_FILES.iter().all(|f| dir.join(f).is_file()));

    let Some(source) = source else {
        if !DXC_FILES.iter().all(|f| dest_dir.join(f).is_file()) {
            panic!(
                "DXC shader compiler not found. Install Windows SDK 10.0.26100 or newer (it ships \
                 Redist\\D3D\\{arch}\\dxcompiler.dll + dxil.dll), or set INK_DXC_DIR to a folder \
                 containing both files from https://github.com/microsoft/DirectXShaderCompiler/releases \
                 (v1.8.2502 or newer)."
            );
        }
        return;
    };

    std::fs::create_dir_all(&dest_dir).expect("create src-tauri/dxc");
    for file in DXC_FILES {
        let from = source.join(file);
        let to = dest_dir.join(file);
        println!("cargo:rerun-if-changed={}", from.display());
        if !up_to_date(&from, &to) {
            std::fs::copy(&from, &to)
                .unwrap_or_else(|e| panic!("copy {} -> {}: {e}", from.display(), to.display()));
        }
    }
}

/// Newest `Windows Kits\10\Redist\D3D\<arch>` (SDK 10.0.26100+ ships DXC 1.8.2502 there), else
/// the newest versioned `bin\<ver>\<arch>` folder that has both files.
fn find_sdk_redist(arch: &str) -> Option<PathBuf> {
    let kits = std::env::var_os("WindowsSdkDir")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("ProgramFiles(x86)")
                .map(|p| PathBuf::from(p).join("Windows Kits").join("10"))
        })?;
    let redist = kits.join("Redist").join("D3D").join(arch);
    if DXC_FILES.iter().all(|f| redist.join(f).is_file()) {
        return Some(redist);
    }
    let mut versions: Vec<PathBuf> = std::fs::read_dir(kits.join("bin"))
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path().join(arch)))
        .filter(|dir| DXC_FILES.iter().all(|f| dir.join(f).is_file()))
        .collect();
    versions.sort();
    versions.pop()
}

/// `true` when `copy` already matches `source` (same size, not older).
fn up_to_date(source: &Path, copy: &Path) -> bool {
    match (std::fs::metadata(source), std::fs::metadata(copy)) {
        (Ok(a), Ok(b)) => a.len() == b.len() && a.modified().ok() <= b.modified().ok(),
        _ => false,
    }
}
