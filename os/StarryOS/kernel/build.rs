fn main() {
    println!("cargo:rerun-if-changed=linker.ld");
    println!("cargo:rerun-if-env-changed=CARGO_CFG_TARGET_ARCH");
    println!("cargo:rustc-check-cfg=cfg(axtest)");

    if std::env::var_os("CARGO_CFG_TARGET_OS").is_some_and(|target_os| target_os == "linux") {
        // Host tests use the native linker rather than Starry's linker script,
        // which keeps the scope-local registry section for kernel images.
        println!("cargo::rustc-link-arg=-Wl,-z,nostart-stop-gc");
        // The scripts that delimit the recovery tables, and the boot template
        // that publishes the TSS offset, are linker input for a kernel image
        // and are absent here. Name the symbols they would have defined so the
        // code that reads them still links: the host registers no recovery
        // entry, and the trap entry that reads the offset never runs.
        for symbol in [
            "_ex_table_start",
            "_ex_table_end",
            "_nofault_ex_table_start",
            "_nofault_ex_table_end",
            "__CPU_LOCAL_TSS_OFFSET",
        ] {
            println!("cargo::rustc-link-arg=-Wl,--defsym={symbol}=0");
        }
    }

    let out_dir = std::env::var("OUT_DIR").unwrap();
    // Other builds keep the original BusyBox-only image.
    println!("cargo:rerun-if-env-changed=VENUOS_LTP_RUNNER");
    let runner = std::path::Path::new(&out_dir).join("ltp-runner");
    if let Some(path) = std::env::var_os("VENUOS_LTP_RUNNER") {
        println!("cargo:rerun-if-changed={}", path.to_string_lossy());
        std::fs::copy(path, runner).expect("failed to embed the guest LTP supervisor");
    } else {
        std::fs::write(runner, []).unwrap();
    }
    let arch =
        std::env::var("CARGO_CFG_TARGET_ARCH").expect("CARGO_CFG_TARGET_ARCH must be set by Cargo");
    std::fs::write(
        std::path::Path::new(&out_dir).join("build_info.rs"),
        format!("pub const ARCH: &str = {arch:?};"),
    )
    .unwrap();
    // Publish the Linux ABI features implemented by this kernel. This
    // partial manifest is independent of the host kernel's configuration.
    println!("cargo:rerun-if-changed=linux.config");
    let output = std::process::Command::new("gzip")
        .args(["-nc", "linux.config"])
        .output()
        .expect("gzip is required to generate /proc/config.gz");
    assert!(output.status.success(), "failed to compress linux.config");
    std::fs::write(
        std::path::Path::new(&out_dir).join("config.gz"),
        output.stdout,
    )
    .unwrap();

    let linker = format!("{out_dir}/linker.x");

    std::fs::write(&linker, include_str!("linker.ld")).unwrap();
    println!("cargo:rustc-link-search={out_dir}");

    let target_dir = std::path::Path::new(&out_dir).join("../../..");
    std::fs::write(target_dir.join("linker.x"), include_str!("linker.ld")).unwrap();
}
