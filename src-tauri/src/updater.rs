use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::UpdaterExt;

const GITHUB_OWNER: &str = "CodeCraftersTeam01";
const GITHUB_REPO: &str = "ORION-DESKTOP";
const CACHE_TTL: Duration = Duration::from_secs(300);

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    tag_name: String,
    name: Option<String>,
    body: Option<String>,
    html_url: String,
    published_at: Option<String>,
    draft: bool,
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
}

pub struct UpdateManager {
    client: reqwest::Client,
    cache: Mutex<Option<(Instant, Value)>>,
}

impl UpdateManager {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .user_agent(format!("Orion-Desktop/{}", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Self {
            client,
            cache: Mutex::new(None),
        }
    }

    pub async fn check_updates(&self, app: &AppHandle, force: bool) -> Value {
        if !force {
            let guard = self.cache.lock();
            if let Some((ts, cached)) = guard.as_ref() {
                if ts.elapsed() < CACHE_TTL {
                    return cached.clone();
                }
            }
        }

        let current_version = env!("CARGO_PKG_VERSION").to_string();
        let repo_url = format!("https://github.com/{}/{}", GITHUB_OWNER, GITHUB_REPO);
        let releases_url = format!("{}/releases", repo_url);

        let api_url = format!(
            "https://api.github.com/repos/{}/{}/releases?per_page=10",
            GITHUB_OWNER, GITHUB_REPO
        );

        let gh_releases: Result<Vec<GitHubRelease>, String> = match self
            .client
            .get(&api_url)
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => resp
                .json::<Vec<GitHubRelease>>()
                .await
                .map_err(|e| format!("Gagal membaca data rilis GitHub: {}", e)),
            Ok(resp) if resp.status().as_u16() == 404 => Err(
                "Repositori rilis tidak dapat diakses (HTTP 404). Pastikan repositori GitHub bersifat Public."
                    .to_string(),
            ),
            Ok(resp) => Err(format!(
                "GitHub API mengembalikan status {}",
                resp.status().as_u16()
            )),
            Err(e) => Err(format!("Tidak dapat terhubung ke GitHub: {}", e)),
        };

        // Also probe Tauri native signed updater (latest.json)
        let native_update_version = match app.updater() {
            Ok(updater) => match updater.check().await {
                Ok(Some(upd)) => Some(upd.version),
                _ => None,
            },
            Err(_) => None,
        };

        let result = match gh_releases {
            Ok(releases) => {
                let stable: Vec<&GitHubRelease> = releases
                    .iter()
                    .filter(|r| !r.draft && !r.prerelease)
                    .collect();

                let latest = stable.first().copied();
                let latest_tag = latest
                    .map(|r| r.tag_name.clone())
                    .unwrap_or_else(|| format!("v{}", current_version));

                let gh_has_update = is_newer_version(&current_version, &latest_tag);
                let has_update = gh_has_update || native_update_version.is_some();

                let effective_latest = native_update_version
                    .as_ref()
                    .map(|v| format!("v{}", v.trim_start_matches('v')))
                    .unwrap_or_else(|| latest_tag.clone());

                let has_latest_json = latest
                    .map(|r| r.assets.iter().any(|a| a.name == "latest.json"))
                    .unwrap_or(false);

                let can_auto_install = native_update_version.is_some() || has_latest_json;

                let release_url = latest
                    .map(|r| r.html_url.clone())
                    .unwrap_or_else(|| releases_url.clone());

                let download_url = latest
                    .and_then(|r| pick_platform_asset(&r.assets))
                    .unwrap_or_else(|| release_url.clone());

                let update_reason = if has_update {
                    latest
                        .and_then(|r| first_summary_line(r.body.as_deref()))
                        .unwrap_or_else(|| {
                            format!(
                                "Rilis baru {} tersedia di GitHub Releases.",
                                effective_latest
                            )
                        })
                } else {
                    "Aplikasi telah menggunakan versi terbaru.".to_string()
                };

                let changelog: Vec<Value> = stable.iter().take(6).map(|r| build_changelog_entry(r)).collect();

                json!({
                    "success": true,
                    "hasUpdate": has_update,
                    "currentVersion": current_version,
                    "latestVersion": effective_latest,
                    "activeBranch": "GitHub Releases",
                    "repoUrl": repo_url,
                    "releaseUrl": release_url,
                    "downloadUrl": download_url,
                    "canAutoInstall": can_auto_install,
                    "publishedAt": latest.and_then(|r| r.published_at.clone()),
                    "updateReason": update_reason,
                    "checkedAt": Utc::now().to_rfc3339(),
                    "changelog": changelog
                })
            }
            Err(err_msg) => {
                // Fallback to native updater result if GitHub API was rate-limited
                if let Some(ref nv) = native_update_version {
                    let latest_v = format!("v{}", nv.trim_start_matches('v'));
                    json!({
                        "success": true,
                        "hasUpdate": true,
                        "currentVersion": current_version,
                        "latestVersion": latest_v,
                        "activeBranch": "GitHub Releases",
                        "repoUrl": repo_url,
                        "releaseUrl": releases_url,
                        "downloadUrl": releases_url,
                        "canAutoInstall": true,
                        "updateReason": format!("Rilis baru {} siap dipasang otomatis.", latest_v),
                        "checkedAt": Utc::now().to_rfc3339(),
                        "changelog": []
                    })
                } else {
                    json!({
                        "success": false,
                        "hasUpdate": false,
                        "currentVersion": current_version,
                        "latestVersion": format!("v{}", current_version),
                        "activeBranch": "GitHub Releases",
                        "repoUrl": repo_url,
                        "releaseUrl": releases_url,
                        "canAutoInstall": false,
                        "error": err_msg,
                        "checkedAt": Utc::now().to_rfc3339(),
                        "changelog": []
                    })
                }
            }
        };

        if result.get("success").and_then(|v| v.as_bool()).unwrap_or(false) {
            let mut guard = self.cache.lock();
            *guard = Some((Instant::now(), result.clone()));
        }

        result
    }

    pub async fn perform_update(&self, app: &AppHandle) -> Value {
        let updater = match app.updater() {
            Ok(u) => u,
            Err(e) => {
                return json!({
                    "success": false,
                    "error": format!("Updater tidak tersedia: {}", e)
                });
            }
        };

        let _ = app.emit(
            "orion-update-progress",
            json!({ "stage": "checking", "percent": 0 }),
        );

        let update = match updater.check().await {
            Ok(Some(upd)) => upd,
            Ok(None) => {
                return json!({
                    "success": false,
                    "error": "Tidak ditemukan paket auto-update yang lebih baru di GitHub Releases."
                });
            }
            Err(e) => {
                return json!({
                    "success": false,
                    "error": format!(
                        "Paket auto-update (latest.json) belum tersedia pada rilis ini: {}. Silakan unduh installer langsung dari GitHub Releases.",
                        e
                    )
                });
            }
        };

        let target_version = update.version.clone();
        let downloaded_acc = Arc::new(AtomicU64::new(0));
        let downloaded_cb = downloaded_acc.clone();
        let app_dl = app.clone();
        let app_inst = app.clone();

        let install_res = update
            .download_and_install(
                move |chunk_length, content_length| {
                    let prev = downloaded_cb.fetch_add(chunk_length as u64, Ordering::Relaxed);
                    let total_dl = prev + chunk_length as u64;
                    let percent = content_length
                        .filter(|&len| len > 0)
                        .map(|len| ((total_dl as f64 / len as f64) * 100.0).min(100.0).round() as u64)
                        .unwrap_or(0);
                    let _ = app_dl.emit(
                        "orion-update-progress",
                        json!({
                            "stage": "downloading",
                            "downloaded": total_dl,
                            "total": content_length,
                            "percent": percent
                        }),
                    );
                },
                move || {
                    let _ = app_inst.emit(
                        "orion-update-progress",
                        json!({ "stage": "installing", "percent": 100 }),
                    );
                },
            )
            .await;

        match install_res {
            Ok(()) => {
                // Invalidate cache and schedule clean restart so response reaches UI first
                {
                    let mut guard = self.cache.lock();
                    *guard = None;
                }
                let _ = app.emit(
                    "orion-update-progress",
                    json!({ "stage": "restarting", "percent": 100 }),
                );

                let app_restart = app.clone();
                tauri::async_runtime::spawn(async move {
                    if let Some(state) = app_restart.try_state::<crate::AppState>() {
                        state.workspace.shutdown_all();
                        let _ = tokio::time::timeout(
                            Duration::from_millis(500),
                            state.rpc.shutdown_all(),
                        )
                        .await;
                    }
                    // On Windows, the MSI/NSIS passive installer closes and relaunches the app itself.
                    // Calling app.restart() on Windows can race with the installer replacing the executable.
                    #[cfg(not(target_os = "windows"))]
                    {
                        tokio::time::sleep(Duration::from_millis(450)).await;
                        let app_main = app_restart.clone();
                        let _ = app_restart.run_on_main_thread(move || {
                            app_main.restart();
                        });
                    }
                });

                json!({
                    "success": true,
                    "restarting": true,
                    "currentVersion": target_version
                })
            }
            Err(e) => json!({
                "success": false,
                "error": format!("Gagal memasang pembaruan: {}", e)
            }),
        }
    }
}

fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let clean = raw
        .trim()
        .trim_start_matches(|c| c == 'v' || c == 'V')
        .split(['-', '+'])
        .next()?;
    let mut parts = clean.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}

fn pick_platform_asset(assets: &[GitHubAsset]) -> Option<String> {
    let preferred_exts: &[&str] = if cfg!(target_os = "macos") {
        if cfg!(target_arch = "aarch64") {
            &["aarch64.dmg", "aarch64.app.tar.gz", ".dmg"]
        } else {
            &["x64.dmg", "x64.app.tar.gz", ".dmg"]
        }
    } else if cfg!(target_os = "windows") {
        &["-setup.exe", ".msi", ".exe"]
    } else {
        &[".AppImage", ".deb", ".rpm"]
    };

    for ext in preferred_exts {
        if let Some(asset) = assets.iter().find(|a| a.name.ends_with(ext)) {
            return Some(asset.browser_download_url.clone());
        }
    }
    None
}

fn first_summary_line(body: Option<&str>) -> Option<String> {
    let text = body?;
    for line in text.lines() {
        let trimmed = line.trim().trim_start_matches(['#', '-', '*', ' ']);
        if !trimmed.is_empty() {
            return Some(trimmed.replace("**", ""));
        }
    }
    None
}

fn build_changelog_entry(r: &GitHubRelease) -> Value {
    let date_str = r
        .published_at
        .as_deref()
        .and_then(|s| s.split('T').next())
        .unwrap_or("")
        .to_string();

    let mut highlights: Vec<Value> = Vec::new();
    if let Some(body) = r.body.as_deref() {
        for line in body.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let clean = trimmed
                .trim_start_matches(['-', '*', '•', ' '])
                .replace("**", "");
            if clean.is_empty() {
                continue;
            }
            let lower = clean.to_lowercase();
            let item_type = if lower.contains("fix") || lower.contains("perbaik") || lower.contains("bug") {
                "fix"
            } else if lower.contains("ui") || lower.contains("tampilan") || lower.contains("style") {
                "style"
            } else if lower.contains("feat") || lower.contains("fitur") || lower.contains("tambah") {
                "feature"
            } else {
                "improvement"
            };
            highlights.push(json!({
                "type": item_type,
                "text": clean,
                "url": r.html_url
            }));
            if highlights.len() >= 8 {
                break;
            }
        }
    }

    if highlights.is_empty() {
        highlights.push(json!({
            "type": "improvement",
            "text": format!("Rilis resmi {} untuk macOS, Windows, dan Linux.", r.tag_name),
            "url": r.html_url
        }));
    }

    json!({
        "version": r.tag_name,
        "title": r.name.clone().unwrap_or_else(|| format!("Orion Desktop {}", r.tag_name)),
        "date": date_str,
        "url": r.html_url,
        "highlights": highlights
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_handles_v_prefix_and_prerelease() {
        assert!(is_newer_version("1.0.0", "v1.0.1"));
        assert!(is_newer_version("1.0.0", "v1.1.0"));
        assert!(is_newer_version("1.0.0", "2.0.0"));
        assert!(!is_newer_version("1.0.0", "v1.0.0"));
        assert!(!is_newer_version("1.2.0", "v1.1.9"));
    }
}
