use std::path::PathBuf;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(has_embedded_payload)");
    println!("cargo:rerun-if-env-changed=SNIPRS_EXE_PATH");
    println!("cargo:rerun-if-changed=../app.manifest");

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let workspace_root = manifest_dir.parent().unwrap_or(&manifest_dir);
    let default_exe = workspace_root
        .join("target")
        .join("release")
        .join("sniprs.exe");

    let payload_src = std::env::var_os("SNIPRS_EXE_PATH")
        .map(PathBuf::from)
        .unwrap_or(default_exe);

    println!("cargo:rerun-if-changed={}", payload_src.display());

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap_or_default());
    let payload_dst = out_dir.join("sniprs_payload.bin");

    if payload_src.is_file() {
        std::fs::copy(&payload_src, &payload_dst)
            .expect("failed to copy sniprs.exe payload into OUT_DIR");
        println!("cargo:rustc-cfg=has_embedded_payload");
    } else {
        std::fs::write(&payload_dst, []).expect("failed to write empty payload placeholder");
        println!(
            "cargo:warning=sniprs.exe not found at {}; building stub installer without embedded binary. Build `cargo build --release -p sniprs` first.",
            payload_src.display()
        );
    }

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        let manifest_path = workspace_root.join("app.manifest");
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!(
            "cargo:rustc-link-arg=/MANIFESTINPUT:{}",
            manifest_path.display()
        );
    }
}
