fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-env-changed=VENUOS_BPF_LINKER_REAL");
    let linker = which::which("bpf-linker")?;
    println!("cargo:rerun-if-changed={}", linker.display());
    Ok(())
}
