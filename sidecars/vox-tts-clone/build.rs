fn main() {
    let target = std::env::var("TARGET").unwrap_or_default();
    // chatterbox-rs vendored ggml references Accelerate (vDSP) symbols on
    // macOS; without the framework link the binary fails to link.
    if target.contains("apple-darwin") {
        println!("cargo:rustc-link-lib=framework=Accelerate");
    }
    // ggml CPU backend calls RegOpenKeyExA/RegQueryValueExA on Windows.
    if target.contains("windows") {
        println!("cargo:rustc-link-lib=advapi32");
    }
}
