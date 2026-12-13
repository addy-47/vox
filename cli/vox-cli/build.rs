fn main() {
    // vox-core dynamically links sherpa-onnx/onnxruntime shared libraries,
    // which the sherpa-onnx sys crate places beside the binary in the
    // target dir. Without an RPATH the loader only finds them via
    // LD_LIBRARY_PATH (cargo test sets it, real installs do not).
    // $ORIGIN makes the loader look beside the executable itself, so
    // `vox` runs from any PATH entry with the .so files shipped alongside.
    #[cfg(target_os = "linux")]
    println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN");
}
