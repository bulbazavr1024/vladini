use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

const REPO: &str = "bulbazavr1024/vladini";
const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Check GitHub Releases and optionally self-update the running `vladini` binary.
pub fn run_update(check_only: bool) -> Result<()> {
    cleanup_stale_windows_backup();

    let asset_name = target_asset_name()?;
    let release = fetch_latest_release()?;
    let latest_version = release.tag_name.trim_start_matches('v');

    if !is_newer_version(CURRENT_VERSION, latest_version) {
        println!("vladini v{} is already up to date.", CURRENT_VERSION);
        return Ok(());
    }

    println!("Update available: v{} → v{}", CURRENT_VERSION, latest_version);
    if check_only {
        println!("Run `vladini update` to install it.");
        return Ok(());
    }

    let current_exe = std::env::current_exe().context("Failed to determine current executable path")?;
    let exe_str = current_exe.to_string_lossy();
    if exe_str.contains("/Cellar/vladini/") {
        bail!(
            "vladini is installed via Homebrew ({}). Run `brew upgrade vladini` instead.",
            current_exe.display()
        );
    }

    let asset_url = release
        .assets
        .iter()
        .find(|a| a.name == asset_name)
        .map(|a| a.download_url.as_str())
        .with_context(|| {
            format!(
                "Release {} does not contain asset '{}' for this platform",
                release.tag_name, asset_name
            )
        })?;

    let temp_dir = std::env::temp_dir().join(format!("vladini_update_{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).context("Failed to create temp directory for update")?;

    let result = (|| -> Result<()> {
        let archive_path = temp_dir.join(asset_name);
        println!("Downloading {}...", asset_name);
        curl_download(asset_url, &archive_path)?;

        // Verify SHA-256 if the release ships SHA256SUMS.txt
        if let Some(sums_asset) = release.assets.iter().find(|a| a.name == "SHA256SUMS.txt") {
            let sums_path = temp_dir.join("SHA256SUMS.txt");
            curl_download(&sums_asset.download_url, &sums_path)?;
            let sums_text = fs::read_to_string(&sums_path).context("Failed to read SHA256SUMS.txt")?;
            if let Some(expected) = parse_sha256_for_file(&sums_text, asset_name) {
                let archive_bytes = fs::read(&archive_path).context("Failed to read downloaded archive")?;
                let actual = sha256_hex(&archive_bytes);
                if !actual.eq_ignore_ascii_case(&expected) {
                    bail!(
                        "SHA-256 mismatch for {}: expected {}, got {}",
                        asset_name,
                        expected,
                        actual
                    );
                }
                log::debug!("Verified SHA-256 for {}: {}", asset_name, actual);
            }
        }

        let extract_dir = temp_dir.join("extracted");
        fs::create_dir_all(&extract_dir)?;
        extract_archive(&archive_path, &extract_dir)?;

        let bin_name = if cfg!(windows) { "vladini.exe" } else { "vladini" };
        let new_bin = extract_dir.join(bin_name);
        if !new_bin.is_file() {
            bail!("Archive '{}' did not contain '{}'", asset_name, bin_name);
        }

        replace_executable(&current_exe, &new_bin)?;
        println!("Updated vladini v{} → v{} ({})", CURRENT_VERSION, latest_version, current_exe.display());
        Ok(())
    })();

    let _ = fs::remove_dir_all(&temp_dir);
    result
}

struct ReleaseInfo {
    tag_name: String,
    assets: Vec<ReleaseAsset>,
}

struct ReleaseAsset {
    name: String,
    download_url: String,
}

fn target_asset_name() -> Result<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Ok("vladini-macos-arm64.tar.gz"),
        ("macos", "x86_64") => Ok("vladini-macos-x86_64.tar.gz"),
        ("windows", "x86_64") => Ok("vladini-windows-x86_64.zip"),
        ("linux", "x86_64") => Ok("vladini-linux-x86_64.tar.gz"),
        (os, arch) => bail!("No prebuilt release asset configured for {os}/{arch}"),
    }
}

fn github_token() -> Option<String> {
    std::env::var("GH_TOKEN")
        .or_else(|_| std::env::var("GITHUB_TOKEN"))
        .ok()
        .filter(|t| !t.trim().is_empty())
}

fn curl_base_cmd() -> Command {
    let mut cmd = Command::new("curl");
    cmd.args(["-fsSL", "-H", "User-Agent: vladini-updater"]);
    if let Some(token) = github_token() {
        cmd.arg("-H").arg(format!("Authorization: Bearer {}", token));
    }
    cmd
}

fn fetch_latest_release() -> Result<ReleaseInfo> {
    let url = format!("https://api.github.com/repos/{}/releases/latest", REPO);
    let mut cmd = curl_base_cmd();
    cmd.args(["-H", "Accept: application/vnd.github+json", &url]);

    let output = cmd
        .output()
        .context("Failed to execute `curl` (required for `vladini update`)")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("Failed to query GitHub Releases ({}): {}", url, stderr.trim());
    }

    let json: serde_json::Value =
        serde_json::from_slice(&output.stdout).context("Invalid JSON from GitHub Releases API")?;

    let tag_name = json
        .get("tag_name")
        .and_then(|v| v.as_str())
        .context("GitHub release response missing `tag_name`")?
        .to_string();

    let assets = json
        .get("assets")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    Some(ReleaseAsset {
                        name: item.get("name")?.as_str()?.to_string(),
                        download_url: item.get("browser_download_url")?.as_str()?.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    Ok(ReleaseInfo { tag_name, assets })
}

fn curl_download(url: &str, dest: &Path) -> Result<()> {
    let mut cmd = curl_base_cmd();
    cmd.arg("-o").arg(dest).arg(url);
    let output = cmd
        .output()
        .context("Failed to execute `curl` for download")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("Download failed ({}): {}", url, stderr.trim());
    }
    Ok(())
}

fn extract_archive(archive: &Path, dest_dir: &Path) -> Result<()> {
    // System `tar` handles .tar.gz on macOS/Linux and .zip on Windows 10/11 (bsdtar).
    let output = Command::new("tar")
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(dest_dir)
        .output()
        .context("Failed to execute `tar` to extract release archive")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("Failed to extract archive {}: {}", archive.display(), stderr.trim());
    }
    Ok(())
}

fn replace_executable(current_exe: &Path, new_bin: &Path) -> Result<()> {
    let parent = current_exe
        .parent()
        .context("Executable has no parent directory")?;
    let staged = parent.join(format!(
        ".vladini.new.{}",
        std::process::id()
    ));

    fs::copy(new_bin, &staged).with_context(|| {
        format!(
            "Failed to write new binary next to {} (check directory permissions)",
            current_exe.display()
        )
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))
            .context("Failed to set executable permissions on new binary")?;
        if let Err(e) = fs::rename(&staged, current_exe) {
            let _ = fs::remove_file(&staged);
            return Err(e).with_context(|| {
                format!("Failed to replace {}", current_exe.display())
            });
        }
    }

    #[cfg(windows)]
    {
        // Windows locks running .exe files against deletion/overwrite, but allows renaming them.
        let backup = backup_path(current_exe);
        let _ = fs::remove_file(&backup);
        if let Err(e) = fs::rename(current_exe, &backup) {
            let _ = fs::remove_file(&staged);
            return Err(e).with_context(|| {
                format!("Failed to move running executable {} aside", current_exe.display())
            });
        }
        if let Err(e) = fs::rename(&staged, current_exe) {
            let _ = fs::rename(&backup, current_exe);
            let _ = fs::remove_file(&staged);
            return Err(e).with_context(|| {
                format!("Failed to move new binary into {}", current_exe.display())
            });
        }
    }

    Ok(())
}

fn backup_path(exe: &Path) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(".old");
    exe.with_file_name(name)
}

fn cleanup_stale_windows_backup() {
    if cfg!(windows) {
        if let Ok(exe) = std::env::current_exe() {
            let _ = fs::remove_file(backup_path(&exe));
        }
    }
}

/// Compare two semver strings (`major.minor.patch`); returns true if `candidate > current`.
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (parse_semver(current), parse_semver(candidate)) {
        (Some(c), Some(n)) => n > c,
        _ => false,
    }
}

fn parse_semver(s: &str) -> Option<(u64, u64, u64)> {
    let clean = s.trim().trim_start_matches('v').split('-').next()?;
    let mut parts = clean.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Parse standard `sha256sum` / `shasum -a 256` output (`<hex>  <filename>`) for `target`.
pub fn parse_sha256_for_file(contents: &str, target: &str) -> Option<String> {
    for line in contents.lines() {
        let mut parts = line.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        if name == target && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

/// Minimal FIPS 180-4 SHA-256 implementation (avoids extra crypto crate dependencies).
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(((data.len() + 9 + 63) / 64) * 64);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        let vals = [a, b, c, d, e, f, g, hh];
        for (slot, delta) in h.iter_mut().zip(vals) {
            *slot = slot.wrapping_add(delta);
        }
    }

    h.iter().map(|word| format!("{word:08x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison() {
        assert!(is_newer_version("0.2.0", "0.2.1"));
        assert!(is_newer_version("0.2.0", "v0.3.0"));
        assert!(is_newer_version("0.9.9", "1.0.0"));
        assert!(!is_newer_version("0.2.0", "0.2.0"));
        assert!(!is_newer_version("0.2.1", "0.2.0"));
        assert!(!is_newer_version("0.2.0", "not-a-version"));
    }

    #[test]
    fn sha256_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn parse_checksum_file() {
        let sums = "\
183a74d3c6bd73547fefb3b78ffa3f1e5c890bed895e7d70303503df0b616336  vladini-macos-arm64.tar.gz
aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa *vladini-windows-x86_64.zip
";
        assert_eq!(
            parse_sha256_for_file(sums, "vladini-macos-arm64.tar.gz").as_deref(),
            Some("183a74d3c6bd73547fefb3b78ffa3f1e5c890bed895e7d70303503df0b616336")
        );
        assert_eq!(
            parse_sha256_for_file(sums, "vladini-windows-x86_64.zip").as_deref(),
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        assert_eq!(parse_sha256_for_file(sums, "missing.zip"), None);
    }
}
