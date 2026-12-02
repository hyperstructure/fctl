//! Finding the fctl-agent binary that goes into sandboxes.
//!
//! VM and container sandboxes run Linux, so a macOS host needs a Linux build
//! of fctl-agent of its own version. In order: `agent_bin` from the config;
//! `fctl-agent-linux-<arch>` next to the fctl executable; a cached download;
//! a fresh download from `download_base` (checked against its `.sha256`).
//! A Linux host with the same architecture uses its own `fctl-agent`.

use crate::config::HostConfig;
use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn arch() -> &'static str {
    std::env::consts::ARCH
}

pub fn asset_name(arch: &str) -> String {
    format!("fctl-agent-{arch}-linux")
}

/// [`linux_agent`] where it is on this machine already, without
/// downloading it: for what the host does by itself, in the background.
pub fn linux_agent_here(cfg: &HostConfig) -> Option<PathBuf> {
    if let Some(p) = &cfg.agent_bin {
        return p.is_file().then(|| p.clone());
    }
    let exe = std::env::current_exe().ok()?;
    let bundled = exe.with_file_name(asset_name(arch()));
    if bundled.is_file() {
        return Some(bundled);
    }
    if cfg!(target_os = "linux") {
        let native = exe.with_file_name("fctl-agent");
        if native.is_file() {
            return Some(native);
        }
    }
    Some(cached(cfg)).filter(|c| c.is_file())
}

/// Where a download of fctl-agent of this version is kept.
fn cached(cfg: &HostConfig) -> PathBuf {
    cached_for(cfg, arch())
}

fn cached_for(cfg: &HostConfig, arch: &str) -> PathBuf {
    cfg.data_dir()
        .join("bin")
        .join(format!("fctl-agent-{VERSION}-{arch}-linux"))
}

/// [`linux_agent`] for a sandbox of CPU architecture `arch` (`aarch64`,
/// `x86_64`), which may not be this machine's: an AWS Lambda microVM's,
/// say. Another architecture's is the release's, downloaded.
pub async fn linux_agent_for(cfg: &HostConfig, arch: &str) -> Result<PathBuf> {
    if arch == self::arch() {
        return linux_agent(cfg).await;
    }
    let exe = std::env::current_exe()?;
    let bundled = exe.with_file_name(asset_name(arch));
    if bundled.is_file() {
        return Ok(bundled);
    }
    let cached = cached_for(cfg, arch);
    if cached.is_file() {
        return Ok(cached);
    }
    download(cfg, arch, &cached).await?;
    Ok(cached)
}

pub async fn linux_agent(cfg: &HostConfig) -> Result<PathBuf> {
    if let Some(p) = &cfg.agent_bin {
        if p.is_file() {
            return Ok(p.clone());
        }
        bail!("agent_bin {} does not exist", p.display());
    }
    if let Some(here) = linux_agent_here(cfg) {
        return Ok(here);
    }
    let cached = cached(cfg);
    download(cfg, arch(), &cached).await?;
    Ok(cached)
}

/// Downloads the release's fctl-agent for `arch` to `cached`, checked
/// against its `.sha256`.
async fn download(cfg: &HostConfig, arch: &str, cached: &std::path::Path) -> Result<()> {
    if let Some(dir) = cached.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let base = cfg.download_base.trim_end_matches('/');
    let url = format!("{base}/v{VERSION}/{}", asset_name(arch));
    tracing::info!("downloading {url}");
    let http = fctl_client::HttpClient::new(std::time::Duration::from_secs(300));
    let bytes = http
        .download(&url)
        .await
        .with_context(|| format!("downloading {url}"))?;
    let sums = http
        .download(&format!("{url}.sha256"))
        .await
        .with_context(|| format!("downloading {url}.sha256"))?;
    let expected = String::from_utf8_lossy(&sums)
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_lowercase();
    let actual = hex::encode(Sha256::digest(&bytes));
    if expected != actual {
        bail!("checksum mismatch for {url}: expected {expected}, got {actual}");
    }
    // Beside it, its whole name kept (with_extension would cut it at the
    // version's last dot, the same for every architecture), and its own to
    // this download: two at once write a file each.
    let mut tmp = cached.as_os_str().to_owned();
    tmp.push(format!(
        ".{}.tmp",
        hex::encode(fctl_domain::random_bytes::<4>())
    ));
    let tmp = PathBuf::from(tmp);
    let put = || -> std::io::Result<()> {
        std::fs::write(&tmp, &bytes)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
        }
        std::fs::rename(&tmp, cached)
    };
    // Named for this download alone, nothing else would remove it.
    put().inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })?;
    Ok(())
}
