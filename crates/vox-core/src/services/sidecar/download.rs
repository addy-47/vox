use std::{fs::create_dir_all, path::PathBuf, time::Duration};

use anyhow::{anyhow, Context, Result};
use sha2::{Digest, Sha256};

use super::types::SidecarKind;

const SIDECARS_MANIFEST_URL: &str =
    "https://addy-47.github.io/vox/manifests/sidecars_manifest.json";

#[derive(serde::Deserialize)]
struct SidecarsManifest {
    sidecars: std::collections::HashMap<String, std::collections::HashMap<String, SidecarAsset>>,
}

#[derive(serde::Deserialize)]
struct SidecarAsset {
    url: String,
    #[serde(default)]
    sha256: String,
}

fn platform_key() -> &'static str {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    return "linux-x86_64";
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    return "linux-aarch64";
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    return "macos-aarch64";
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    return "macos-x86_64";
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    return "windows-x86_64";

    #[allow(unreachable_code)]
    "unsupported"
}

pub fn get_sidecar_binary_path(kind: SidecarKind, paths: &crate::utils::paths::VoxPaths) -> Result<PathBuf> {
    // 1. Check local environment variable override
    let env_var = format!(
        "VOX_SIDECAR_BIN_OVERRIDE_{}",
        kind.binary_name().replace('-', "_")
    );
    if let Ok(val) = std::env::var(&env_var) {
        let p = PathBuf::from(val);
        if p.exists() {
            log::info!(
                "[Sidecar] Using override binary for {}: {:?}",
                kind.binary_name(),
                p
            );
            return Ok(p);
        }
    }

    // 2. Check ~/.vox/bin/<name>
    let bin_dir = paths.root.join("bin");
    create_dir_all(&bin_dir)?;

    let bin_name = if cfg!(windows) {
        format!("{}.exe", kind.binary_name())
    } else {
        kind.binary_name().to_string()
    };
    let bin_path = bin_dir.join(&bin_name);

    if bin_path.exists() {
        return Ok(bin_path);
    }

    // 3. Fallback: check workspace target directory in debug/dev builds
    let candidate = PathBuf::from("target/release").join(&bin_name);
    if candidate.exists() {
        return Ok(candidate);
    }
    let candidate_dbg = PathBuf::from("target/debug").join(&bin_name);
    if candidate_dbg.exists() {
        return Ok(candidate_dbg);
    }

    anyhow::bail!(
        "Sidecar binary {} not found on disk at {:?}. Run cargo build -p {} or download it.",
        kind.binary_name(),
        bin_path,
        kind.binary_name()
    )
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn file_sha256_hex(path: &std::path::Path) -> Result<String> {
    let bytes = std::fs::read(path).context("Failed to read installed sidecar binary")?;
    Ok(sha256_hex(&bytes))
}

async fn fetch_manifest() -> Result<SidecarsManifest> {
    log::info!(
        "[Sidecar] Downloading manifest from {}",
        SIDECARS_MANIFEST_URL
    );
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()?;

    let manifest: SidecarsManifest = client
        .get(SIDECARS_MANIFEST_URL)
        .send()
        .await
        .context("Failed to fetch sidecars manifest")?
        .json()
        .await
        .context("Failed to parse sidecars manifest")?;
    Ok(manifest)
}

pub async fn ensure_sidecar_binary(kind: SidecarKind, paths: &crate::utils::paths::VoxPaths) -> Result<PathBuf> {
    let bin_dir = paths.root.join("bin");
    create_dir_all(&bin_dir)?;
    let bin_name = if cfg!(windows) {
        format!("{}.exe", kind.binary_name())
    } else {
        kind.binary_name().to_string()
    };
    let dest_bin = bin_dir.join(&bin_name);

    // Installed-binary fast path: keep it only while its hash matches the
    // published manifest. A mismatch means a newer sidecar release superseded
    // it, so re-download. If the manifest is unreachable, use the local copy
    // (offline resilience). Env overrides and dev fallbacks
    // (target/{release,debug}) are never hash-checked.
    if dest_bin.exists() {
        match fetch_manifest().await {
            Ok(manifest) => {
                let expected = manifest
                    .sidecars
                    .get(kind.binary_name())
                    .and_then(|m| m.get(platform_key()))
                    .map(|a| a.sha256.clone())
                    .unwrap_or_default();
                if expected.is_empty() {
                    return Ok(dest_bin);
                }
                match file_sha256_hex(&dest_bin) {
                    Ok(actual) if actual == expected => return Ok(dest_bin),
                    Ok(actual) => log::info!(
                        "[Sidecar] {} is stale (sha256 {} != {}); re-downloading",
                        kind.binary_name(),
                        actual,
                        expected
                    ),
                    Err(e) => log::warn!(
                        "[Sidecar] Could not hash {}; re-downloading ({e})",
                        dest_bin.display()
                    ),
                }
                return download_sidecar(kind, &manifest, &bin_dir, &dest_bin).await;
            }
            Err(e) => {
                log::warn!(
                    "[Sidecar] Manifest fetch failed ({e}); using installed {}",
                    kind.binary_name()
                );
                return Ok(dest_bin);
            }
        }
    }

    if let Ok(p) = get_sidecar_binary_path(kind, paths) {
        return Ok(p);
    }

    let manifest = fetch_manifest().await?;
    download_sidecar(kind, &manifest, &bin_dir, &dest_bin).await
}

async fn download_sidecar(
    kind: SidecarKind,
    manifest: &SidecarsManifest,
    bin_dir: &std::path::Path,
    dest_bin: &std::path::Path,
) -> Result<PathBuf> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(600))
        .build()?;

    let pkey = platform_key();
    let asset = manifest
        .sidecars
        .get(kind.binary_name())
        .and_then(|m| m.get(pkey))
        .ok_or_else(|| {
            anyhow!(
                "No sidecar asset for {} on platform {}",
                kind.binary_name(),
                pkey
            )
        })?;

    log::info!(
        "[Sidecar] Downloading {} from {}",
        kind.binary_name(),
        asset.url
    );
    let resp = client
        .get(&asset.url)
        .send()
        .await
        .context("Failed to download sidecar archive")?;

    let bytes = resp.bytes().await?;

    // Verify SHA-256 if provided in manifest
    if !asset.sha256.is_empty() {
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        let hash = format!("{:x}", hasher.finalize());
        if hash != asset.sha256 {
            anyhow::bail!(
                "SHA-256 mismatch for {}: expected {}, got {}",
                kind.binary_name(),
                asset.sha256,
                hash
            );
        }
    }

    // Extract archive
    if asset.url.ends_with(".tar.gz") {
        let tar_gz = flate2::read::GzDecoder::new(&bytes[..]);
        let mut archive = tar::Archive::new(tar_gz);
        archive.unpack(bin_dir)?;
    } else if asset.url.ends_with(".zip") {
        let cursor = std::io::Cursor::new(&bytes);
        let mut zip = zip::ZipArchive::new(cursor)?;
        zip.extract(bin_dir)?;
    } else {
        std::fs::write(dest_bin, &bytes)?;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if dest_bin.exists() {
            let mut perms = std::fs::metadata(dest_bin)?.permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(dest_bin, perms)?;
        }
    }

    if !dest_bin.exists() {
        anyhow::bail!("Failed to locate extracted binary at {:?}", dest_bin);
    }

    Ok(dest_bin.to_path_buf())
}
