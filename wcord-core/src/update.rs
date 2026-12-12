//! Self-update: check GitHub Releases for a newer wcord, download the
//! binary asset, verify it, and let the UI swap it in place.
//!
//! Releases carry a raw ELF binary asset named `wcord-x86_64-linux`
//! (see `scripts/release.sh`). Downloading a bare binary — rather than an
//! archive — keeps the update path free of any unpacking dependency: the
//! file is verified by running it with `--version`, then atomically
//! renamed over the running executable and re-exec'd.

use std::io::Read;
use std::path::{Path, PathBuf};

/// This build's version (workspace version, shared by all crates).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Default GitHub repository checked for releases. Override with the
/// `WCORD_UPDATE_REPO` environment variable (`owner/repo`).
pub const DEFAULT_REPO: &str = "USER12mSD4C/wcord";

/// Asset name published by `scripts/release.sh` for Linux x86_64.
pub const ASSET_NAME: &str = "wcord-x86_64-linux";

/// What a newer release offers.
#[derive(Debug, Clone)]
pub struct UpdateInfo {
    /// Release tag, e.g. `v0.1.1`.
    pub tag: String,
    /// Version without the leading `v`, e.g. `0.1.1`.
    pub version: String,
    /// Release notes (may be empty).
    pub notes: String,
    /// Direct download URL of the binary asset.
    pub url: String,
    /// Asset file name.
    pub asset_name: String,
}

pub fn repo() -> String {
    std::env::var("WCORD_UPDATE_REPO")
        .ok()
        .filter(|s| s.contains('/'))
        .unwrap_or_else(|| DEFAULT_REPO.to_string())
}

/// Parse `v1.2.3` / `1.2` / `0.1.1-beta` into `(major, minor, patch)`.
/// Non-numeric suffixes on a component are ignored.
pub fn parse_version(text: &str) -> (u64, u64, u64) {
    let text = text.trim().trim_start_matches('v');
    let mut parts = [0u64; 3];
    for (i, part) in text.split('.').take(3).enumerate() {
        let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
        parts[i] = digits.parse().unwrap_or(0);
    }
    (parts[0], parts[1], parts[2])
}

/// Is `candidate` strictly newer than `current`?
pub fn is_newer(current: &str, candidate: &str) -> bool {
    parse_version(candidate) > parse_version(current)
}

/// Extract an update from a GitHub `releases/latest` JSON payload.
pub fn parse_latest_release(value: &serde_json::Value) -> Option<UpdateInfo> {
    let tag = value.get("tag_name")?.as_str()?.to_string();
    let version = tag.trim_start_matches('v').to_string();
    let notes = value.get("body").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let assets = value.get("assets")?.as_array()?;
    let pick = assets
        .iter()
        .find(|a| a.get("name").and_then(|v| v.as_str()) == Some(ASSET_NAME))
        .or_else(|| {
            assets.iter().find(|a| {
                a.get("name")
                    .and_then(|v| v.as_str())
                    .map(|name| name.starts_with("wcord") && !name.ends_with(".sha256"))
                    .unwrap_or(false)
            })
        })?;
    Some(UpdateInfo {
        tag,
        version,
        notes,
        url: pick.get("browser_download_url")?.as_str()?.to_string(),
        asset_name: pick.get("name").and_then(|v| v.as_str()).unwrap_or(ASSET_NAME).to_string(),
    })
}

/// Ask GitHub for the latest release; `Ok(None)` = no newer release
/// (or no release published yet).
pub fn check_for_update(current: &str, repo: &str) -> Result<Option<UpdateInfo>, String> {
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let agent = ureq::AgentBuilder::new().timeout(std::time::Duration::from_secs(15)).build();
    let response = agent
        .get(&url)
        .set("User-Agent", &format!("wcord/{VERSION}"))
        .set("Accept", "application/vnd.github+json")
        .call();
    let value = match response {
        Ok(resp) => resp
            .into_json::<serde_json::Value>()
            .map_err(|e| format!("update check: bad response: {e}"))?,
        Err(ureq::Error::Status(404, _)) => return Ok(None),
        Err(e) => return Err(format!("update check failed: {e}")),
    };
    Ok(match parse_latest_release(&value) {
        Some(info) if is_newer(current, &info.version) => Some(info),
        _ => None,
    })
}

/// Download the binary asset to `dest`, verifying it is a plausible ELF
/// executable. Returns the destination path.
pub fn download_update(info: &UpdateInfo, dest: &Path) -> Result<PathBuf, String> {
    let agent = ureq::AgentBuilder::new().timeout(std::time::Duration::from_secs(120)).build();
    let response = agent
        .get(&info.url)
        .set("User-Agent", &format!("wcord/{VERSION}"))
        .call()
        .map_err(|e| format!("update download failed: {e}"))?;
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(128 * 1024 * 1024)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("update download failed: {e}"))?;
    if bytes.len() < 1_000_000 {
        return Err(format!("update download too small ({} bytes) - refusing to install", bytes.len()));
    }
    if bytes.get(..4) != Some(b"\x7fELF") {
        return Err("update download is not an ELF binary - refusing to install".into());
    }
    std::fs::write(dest, &bytes).map_err(|e| format!("update write failed: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dest, std::fs::Permissions::from_mode(0o755));
    }
    Ok(dest.to_path_buf())
}

/// Run `<path> --version` (with a hard timeout) and check it reports
/// `expected`. A binary that ignores `--version` would launch the GUI,
/// so the child is killed after 5 s and reported as a mismatch.
pub fn verify_binary(path: &Path, expected: &str) -> Result<(), String> {
    let mut child = std::process::Command::new(path)
        .arg("--version")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("update verify: cannot run downloaded binary: {e}"))?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("update verify: downloaded binary did not exit on --version".into());
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(e) => return Err(format!("update verify failed: {e}")),
        }
    }
    let mut out = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        let _ = stdout.read_to_string(&mut out);
    }
    let reported = out.trim().trim_start_matches("wcord ").trim();
    if reported == expected {
        Ok(())
    } else {
        Err(format!("update verify: binary reports version '{reported}', expected '{expected}'"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn version_parsing_and_comparison() {
        assert_eq!(parse_version("v1.2.3"), (1, 2, 3));
        assert_eq!(parse_version("0.1.0"), (0, 1, 0));
        assert_eq!(parse_version("2"), (2, 0, 0));
        assert_eq!(parse_version("v0.1.1-beta.2"), (0, 1, 1));
        assert!(is_newer("0.1.0", "v0.1.1"));
        assert!(is_newer("0.1.0", "0.2.0"));
        assert!(is_newer("1.9.9", "2.0.0"));
        assert!(!is_newer("0.1.1", "v0.1.1"));
        assert!(!is_newer("0.2.0", "v0.1.9"));
        assert!(!is_newer("0.1.1", "0.1.0"));
    }

    #[test]
    fn latest_release_json_parses() {
        let value = json!({
            "tag_name": "v0.2.0",
            "body": "shiny",
            "assets": [
                {"name": "wcord-x86_64-linux.sha256", "browser_download_url": "https://x/sum"},
                {"name": "wcord-x86_64-linux", "browser_download_url": "https://x/wcord"},
                {"name": "other.tar.gz", "browser_download_url": "https://x/other"},
            ]
        });
        let info = parse_latest_release(&value).expect("release parses");
        assert_eq!(info.version, "0.2.0");
        assert_eq!(info.url, "https://x/wcord");
        assert_eq!(info.asset_name, "wcord-x86_64-linux");
        assert_eq!(info.notes, "shiny");
        // No usable asset: no update.
        let bare = json!({"tag_name": "v0.2.0", "assets": []});
        assert!(parse_latest_release(&bare).is_none());
        assert!(parse_latest_release(&json!({})).is_none());
    }

    #[test]
    #[ignore = "talks to api.github.com"]
    fn live_check_against_github() {
        // No release published yet (404) and up-to-date both yield Ok(_);
        // a transport/parse failure must surface as Err.
        let result = check_for_update(VERSION, DEFAULT_REPO).expect("check completes");
        if let Some(info) = &result {
            assert!(is_newer(VERSION, &info.version));
        }
    }

    /// Serve `payload` once over a throwaway HTTP server; returns the URL.
    fn serve_once(payload: Vec<u8>) -> String {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            use std::io::Read;
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
                // Drain the request headers first so closing never RSTs
                // with unread receive data.
                let mut req = [0u8; 4096];
                let _ = stream.read(&mut req);
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&payload);
                let _ = stream.flush();
                // Half-close, then wait for the client to finish/close
                // instead of dropping into unread data (RST).
                let _ = stream.shutdown(std::net::Shutdown::Write);
                let mut sink = [0u8; 4096];
                loop {
                    match stream.read(&mut sink) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => continue,
                    }
                }
            }
        });
        format!("http://127.0.0.1:{port}/wcord-x86_64-linux")
    }

    fn test_info(url: String) -> UpdateInfo {
        UpdateInfo {
            tag: "v9.9.9".into(),
            version: "9.9.9".into(),
            notes: String::new(),
            url,
            asset_name: ASSET_NAME.into(),
        }
    }

    #[test]
    fn download_writes_elf_and_rejects_bad_payloads() {
        let dest = std::env::temp_dir().join(format!("wcord-dl-test-{}", std::process::id()));
        // Valid-looking ELF payload over the minimum size.
        let mut payload = b"\x7fELF".to_vec();
        payload.resize(1_100_000, 0xAB);
        let info = test_info(serve_once(payload.clone()));
        let got = download_update(&info, &dest).expect("download succeeds");
        assert_eq!(std::fs::read(&got).unwrap(), payload);
        let _ = std::fs::remove_file(&dest);

        // Too small: refused even with ELF magic.
        let small = test_info(serve_once(b"\x7fELFtiny".to_vec()));
        let err = download_update(&small, &dest).unwrap_err();
        assert!(err.contains("too small"), "{err}");

        // Big enough but not ELF: refused.
        let mut junk = vec![b'J'; 1_100_000];
        junk[0] = b'J';
        let junk_info = test_info(serve_once(junk));
        let err = download_update(&junk_info, &dest).unwrap_err();
        assert!(err.contains("not an ELF"), "{err}");
    }

    #[test]
    fn verify_rejects_non_executable_files() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("wcord-verify-test-{}", std::process::id()));
        std::fs::write(&path, b"not a binary").unwrap();
        assert!(verify_binary(&path, VERSION).is_err());
        let _ = std::fs::remove_file(&path);
        assert!(verify_binary(&dir.join("wcord-definitely-missing-binary"), VERSION).is_err());
    }
}
