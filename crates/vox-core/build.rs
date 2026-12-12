fn cfg_alias(alias: &str, has_feature: bool) {
    println!("cargo:rustc-check-cfg=cfg({alias})");
    if has_feature {
        println!("cargo:rustc-cfg={alias}");
    }
}

fn main() {
    // Mirror tauri-build's cfg aliases (desktop = not mobile) so moved
    // core code keeps its existing #[cfg(desktop)] / #[cfg(mobile)] arms.
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let mobile = target_os == "ios" || target_os == "android";
    cfg_alias("desktop", !mobile);
    cfg_alias("mobile", mobile);
}
