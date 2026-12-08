use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use flate2::read::GzDecoder;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tar::Archive;
use tauri::{AppHandle, Emitter};
use zip::ZipArchive;

use crate::rpc_engine::{resolve_bun_binary, resolve_engine_cli};

const ENGINE_SETUP_EVENT: &str = "orion:engine-setup-progress";
const DEFAULT_ENGINE_ARCHIVE_URL: &str =
    "https://github.com/CodeCraftersTeam01/ORIONAI/archive/refs/heads/feat/cli-package.tar.gz";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DesktopEngineConfig {
    pub custom_bun_path: Option<String>,
    pub custom_engine_path: Option<String>,
}

pub struct EngineSetupManager {
    in_progress: Arc<AtomicBool>,
    last_status: Arc<Mutex<Option<Value>>>,
}

impl EngineSetupManager {
    pub fn new() -> Self {
        Self {
            in_progress: Arc::new(AtomicBool::new(false)),
            last_status: Arc::new(Mutex::new(None)),
        }
    }

    pub fn get_status(&self) -> Value {
        let bun_path = resolve_bun_binary();
        let engine_path = resolve_engine_cli();
        let config = read_desktop_engine_config();
        let running = self.in_progress.load(Ordering::SeqCst);
        let progress = self.last_status.lock().clone();

        json!({
            "success": true,
            "ready": bun_path.is_some() && engine_path.is_some(),
            "bunInstalled": bun_path.is_some(),
            "bunPath": bun_path.map(|p| p.to_string_lossy().to_string()),
            "engineInstalled": engine_path.is_some(),
            "enginePath": engine_path.map(|p| p.to_string_lossy().to_string()),
            "customEnginePath": config.custom_engine_path,
            "customBunPath": config.custom_bun_path,
            "platform": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "inProgress": running,
            "progress": progress,
        })
    }

    pub fn set_custom_paths(
        &self,
        engine_dir_or_file: Option<&str>,
        bun_path: Option<&str>,
    ) -> Value {
        let mut cfg = read_desktop_engine_config();

        if let Some(raw) = engine_dir_or_file {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                cfg.custom_engine_path = None;
            } else {
                let candidate = PathBuf::from(trimmed);
                let Some(cli_ts) = validate_engine_dir(&candidate) else {
                    return json!({
                        "success": false,
                        "error": format!(
                            "File cli.ts tidak ditemukan di '{}'. Pilih folder root ORIONAI atau file cli.ts.",
                            trimmed
                        )
                    });
                };
                cfg.custom_engine_path = Some(cli_ts.to_string_lossy().to_string());
            }
        }

        if let Some(raw_bun) = bun_path {
            let trimmed = raw_bun.trim();
            if trimmed.is_empty() {
                cfg.custom_bun_path = None;
            } else {
                let p = PathBuf::from(trimmed);
                if !p.exists() {
                    return json!({
                        "success": false,
                        "error": format!("Binary Bun tidak ditemukan di '{}'.", trimmed)
                    });
                }
                cfg.custom_bun_path = Some(p.to_string_lossy().to_string());
            }
        }

        if let Err(err) = write_desktop_engine_config(&cfg) {
            return json!({
                "success": false,
                "error": format!("Gagal menyimpan konfigurasi path: {}", err)
            });
        }

        self.get_status()
    }

    pub fn start_setup(&self, app: AppHandle, force_reinstall: bool) -> Value {
        if self
            .in_progress
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return json!({
                "success": true,
                "started": false,
                "alreadyRunning": true,
                "message": "Proses setup sedang berjalan."
            });
        }

        let in_progress = Arc::clone(&self.in_progress);
        let last_status = Arc::clone(&self.last_status);

        tauri::async_runtime::spawn(async move {
            let emit = |stage: &str, message: &str, percent: u8, done: bool, error: Option<&str>| {
                let payload = json!({
                    "stage": stage,
                    "message": message,
                    "percent": percent,
                    "done": done,
                    "error": error,
                });
                *last_status.lock() = Some(payload.clone());
                let _ = app.emit(ENGINE_SETUP_EVENT, payload);
            };

            emit("checking", "Memeriksa runtime & komponen engine...", 5, false, None);

            match run_setup_pipeline(force_reinstall, &emit).await {
                Ok(()) => {
                    emit(
                        "done",
                        "Runtime Bun & Orion Engine siap digunakan.",
                        100,
                        true,
                        None,
                    );
                }
                Err(err) => {
                    emit("error", &err, 0, true, Some(&err));
                }
            }

            in_progress.store(false, Ordering::SeqCst);
        });

        json!({
            "success": true,
            "started": true
        })
    }
}

async fn run_setup_pipeline<F>(force_reinstall: bool, emit: &F) -> Result<(), String>
where
    F: Fn(&str, &str, u8, bool, Option<&str>),
{
    let home = dirs::home_dir().ok_or_else(|| "Direktori home pengguna tidak ditemukan.".to_string())?;
    let base_dir = home.join(".orion-cli");
    let runtime_bin_dir = base_dir.join("runtime").join("bin");
    let engine_root_dir = base_dir.join("engine");
    let temp_dir = base_dir.join("tmp-setup");

    fs::create_dir_all(&runtime_bin_dir)
        .map_err(|e| format!("Gagal membuat folder runtime: {}", e))?;
    fs::create_dir_all(&temp_dir)
        .map_err(|e| format!("Gagal membuat folder sementara: {}", e))?;

    let client = reqwest::Client::builder()
        .user_agent("Orion-Desktop-Setup/1.0")
        .build()
        .map_err(|e| format!("Gagal membuat HTTP client: {}", e))?;

    // Step 1: Ensure Bun runtime
    let existing_bun = if force_reinstall { None } else { resolve_bun_binary() };
    let bun_bin = if let Some(found) = existing_bun {
        emit(
            "checking",
            &format!("Runtime Bun sudah tersedia ({}).", found.display()),
            45,
            false,
            None,
        );
        found
    } else {
        let asset_name = bun_asset_name_for_platform(std::env::consts::OS, std::env::consts::ARCH)?;
        let bun_url = format!(
            "https://github.com/oven-sh/bun/releases/latest/download/{}",
            asset_name
        );
        let zip_path = temp_dir.join(asset_name);

        emit(
            "downloading_bun",
            &format!(
                "Mengunduh Bun runtime ({}/{})...",
                std::env::consts::OS,
                std::env::consts::ARCH
            ),
            12,
            false,
            None,
        );

        download_to_file(&client, &bun_url, &zip_path, |pct| {
            let scaled = 12 + ((pct as u16 * 33) / 100) as u8;
            emit(
                "downloading_bun",
                &format!("Mengunduh Bun runtime... {}%", pct),
                scaled,
                false,
                None,
            );
        })
        .await?;

        emit("extracting_bun", "Mengekstrak binary Bun...", 47, false, None);
        let dest_bin = extract_bun_from_zip(&zip_path, &runtime_bin_dir)?;
        let _ = fs::remove_file(&zip_path);
        dest_bin
    };

    // Step 2: Ensure Orion Engine CLI
    let existing_cli = if force_reinstall { None } else { resolve_engine_cli() };
    let cli_ts = if let Some(found) = existing_cli {
        emit(
            "checking",
            "Orion CLI Engine sudah tersedia.",
            92,
            false,
            None,
        );
        found
    } else {
        let archive_url = std::env::var("ORION_ENGINE_ARCHIVE_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_ENGINE_ARCHIVE_URL.to_string());
        let tar_path = temp_dir.join("orionai-engine.tar.gz");

        emit(
            "downloading_engine",
            "Mengunduh Orion CLI Engine...",
            52,
            false,
            None,
        );

        download_to_file(&client, &archive_url, &tar_path, |pct| {
            let scaled = 52 + ((pct as u16 * 23) / 100) as u8;
            emit(
                "downloading_engine",
                &format!("Mengunduh Orion CLI Engine... {}%", pct),
                scaled,
                false,
                None,
            );
        })
        .await
        .map_err(|err| {
            format!(
                "{} Jika repositori bersifat privat atau offline, gunakan tombol 'Pilih Folder' untuk mengarahkan ke folder ORIONAI lokal.",
                err
            )
        })?;

        emit(
            "extracting_engine",
            "Mengekstrak Orion CLI Engine...",
            78,
            false,
            None,
        );

        if engine_root_dir.exists() {
            let _ = fs::remove_dir_all(&engine_root_dir);
        }
        fs::create_dir_all(&engine_root_dir)
            .map_err(|e| format!("Gagal membuat folder engine: {}", e))?;

        extract_tar_gz_stripped(&tar_path, &engine_root_dir)?;
        let _ = fs::remove_file(&tar_path);

        let cli_ts = validate_engine_dir(&engine_root_dir).ok_or_else(|| {
            "Arsip engine berhasil diunduh, tetapi file cli.ts tidak ditemukan di dalamnya."
                .to_string()
        })?;

        // Step 3: Install npm/bun dependencies
        emit(
            "installing_deps",
            "Memasang dependensi Orion Engine (bun install)...",
            84,
            false,
            None,
        );

        install_engine_dependencies(&bun_bin, &engine_root_dir)?;
        cli_ts
    };

    // Step 4: Verify Bun + cli.ts
    emit(
        "verifying",
        "Memverifikasi runtime Bun & Orion Engine...",
        96,
        false,
        None,
    );
    verify_bun_binary(&bun_bin)?;
    if !cli_ts.exists() {
        return Err("File cli.ts tidak ditemukan setelah proses instalasi.".to_string());
    }

    let _ = fs::remove_dir_all(&temp_dir);
    Ok(())
}

async fn download_to_file<F>(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    on_progress: F,
) -> Result<(), String>
where
    F: Fn(u8),
{
    let mut res = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Gagal menghubungi server unduhan ({}): {}", url, e))?;

    if !res.status().is_success() {
        return Err(format!(
            "Unduhan gagal dengan status HTTP {} dari {}",
            res.status().as_u16(),
            url
        ));
    }

    let total_bytes = res.content_length();
    let mut file = File::create(dest)
        .map_err(|e| format!("Gagal membuat file unduhan '{}': {}", dest.display(), e))?;

    let mut downloaded: u64 = 0;
    let mut last_pct: u8 = 0;

    while let Some(chunk) = res
        .chunk()
        .await
        .map_err(|e| format!("Koneksi terputus saat mengunduh: {}", e))?
    {
        file.write_all(&chunk)
            .map_err(|e| format!("Gagal menulis file unduhan: {}", e))?;
        downloaded += chunk.len() as u64;
        if let Some(total) = total_bytes {
            if total > 0 {
                let pct = ((downloaded * 100) / total).min(100) as u8;
                if pct >= last_pct.saturating_add(2) || pct == 100 {
                    last_pct = pct;
                    on_progress(pct);
                }
            }
        }
    }

    file.flush()
        .map_err(|e| format!("Gagal menyelesaikan penulisan file: {}", e))?;
    Ok(())
}

fn extract_bun_from_zip(zip_path: &Path, dest_bin_dir: &Path) -> Result<PathBuf, String> {
    let file = File::open(zip_path)
        .map_err(|e| format!("Gagal membuka arsip Bun '{}': {}", zip_path.display(), e))?;
    let mut archive = ZipArchive::new(file)
        .map_err(|e| format!("Arsip Bun tidak valid: {}", e))?;

    let target_name = if cfg!(windows) { "bun.exe" } else { "bun" };
    let dest_path = dest_bin_dir.join(target_name);

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("Gagal membaca isi arsip Bun: {}", e))?;
        if entry.is_dir() {
            continue;
        }
        let Some(entry_name) = entry.enclosed_name().and_then(|p| p.file_name().map(|n| n.to_os_string())) else {
            continue;
        };
        if entry_name == target_name {
            let mut out = File::create(&dest_path)
                .map_err(|e| format!("Gagal menulis binary Bun '{}': {}", dest_path.display(), e))?;
            io::copy(&mut entry, &mut out)
                .map_err(|e| format!("Gagal mengekstrak binary Bun: {}", e))?;
            out.flush()
                .map_err(|e| format!("Gagal menyimpan binary Bun: {}", e))?;

            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&dest_path, fs::Permissions::from_mode(0o755))
                    .map_err(|e| format!("Gagal mengatur izin eksekusi Bun: {}", e))?;
            }

            return Ok(dest_path);
        }
    }

    Err(format!("Binary '{}' tidak ditemukan di dalam arsip Bun.", target_name))
}

fn extract_tar_gz_stripped(tar_gz_path: &Path, dest_dir: &Path) -> Result<(), String> {
    let file = File::open(tar_gz_path)
        .map_err(|e| format!("Gagal membuka arsip engine: {}", e))?;
    let decoder = GzDecoder::new(file);
    let mut archive = Archive::new(decoder);

    let entries = archive
        .entries()
        .map_err(|e| format!("Gagal membaca daftar file arsip engine: {}", e))?;

    for entry_res in entries {
        let mut entry = entry_res.map_err(|e| format!("Entri arsip rusak: {}", e))?;
        let raw_path = entry
            .path()
            .map_err(|e| format!("Path arsip tidak valid: {}", e))?
            .into_owned();
        let stripped = strip_archive_root(&raw_path);
        if stripped.as_os_str().is_empty() {
            continue;
        }
        let target = dest_dir.join(&stripped);
        if !target.starts_with(dest_dir) {
            continue;
        }

        if entry.header().entry_type().is_dir() {
            fs::create_dir_all(&target)
                .map_err(|e| format!("Gagal membuat folder '{}': {}", target.display(), e))?;
        } else if entry.header().entry_type().is_file() {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Gagal membuat folder induk: {}", e))?;
            }
            let mut out = File::create(&target)
                .map_err(|e| format!("Gagal membuat file '{}': {}", target.display(), e))?;
            io::copy(&mut entry, &mut out)
                .map_err(|e| format!("Gagal menulis file '{}': {}", target.display(), e))?;
        }
    }

    Ok(())
}

fn install_engine_dependencies(bun_bin: &Path, engine_root_dir: &Path) -> Result<(), String> {
    let mut install_dirs = Vec::new();
    let engine_pkg_dir = engine_root_dir.join("packages").join("cli").join("engine");
    if engine_pkg_dir.join("package.json").exists() {
        install_dirs.push(engine_pkg_dir);
    } else if engine_root_dir.join("package.json").exists() {
        install_dirs.push(engine_root_dir.to_path_buf());
    }

    for dir in install_dirs {
        let mut cmd = Command::new(bun_bin);
        cmd.arg("install")
            .arg("--production")
            .current_dir(&dir);

        // Ensure lifecycle/prepare scripts (e.g. `bun run ...`) can locate `bun` even inside a GUI .app
        if let Some(bun_dir) = bun_bin.parent() {
            let sep = if cfg!(windows) { ";" } else { ":" };
            let current_path = std::env::var("PATH").unwrap_or_default();
            let mut new_path = bun_dir.to_string_lossy().to_string();
            #[cfg(not(windows))]
            {
                new_path.push_str(":/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin");
            }
            if !current_path.is_empty() {
                new_path.push_str(sep);
                new_path.push_str(&current_path);
            }
            cmd.env("PATH", new_path);
        }

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }

        let output = cmd
            .output()
            .map_err(|e| format!("Gagal menjalankan bun install: {}", e))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!(
                "bun install gagal di {}: {}",
                dir.display(),
                stderr.trim()
            ));
        }
    }

    Ok(())
}

fn verify_bun_binary(bun_bin: &Path) -> Result<(), String> {
    let mut cmd = Command::new(bun_bin);
    cmd.arg("--version");

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }

    let output = cmd
        .output()
        .map_err(|e| format!("Gagal memverifikasi Bun '{}': {}", bun_bin.display(), e))?;

    if !output.status.success() {
        return Err("Binary Bun tidak dapat dieksekusi dengan benar.".to_string());
    }
    Ok(())
}

pub fn bun_asset_name_for_platform(os: &str, arch: &str) -> Result<&'static str, String> {
    match (os, arch) {
        ("macos", "aarch64") => Ok("bun-darwin-aarch64.zip"),
        ("macos", "x86_64") => Ok("bun-darwin-x64.zip"),
        ("linux", "x86_64") => Ok("bun-linux-x64.zip"),
        ("linux", "aarch64") => Ok("bun-linux-aarch64.zip"),
        ("windows", "x86_64") => Ok("bun-windows-x64.zip"),
        _ => Err(format!(
            "Platform {}/{} belum didukung untuk unduhan Bun otomatis. Silakan pasang Bun secara manual.",
            os, arch
        )),
    }
}

pub fn strip_archive_root(path: &Path) -> PathBuf {
    let mut components = path.components();
    components.next();
    components.as_path().to_path_buf()
}

pub fn validate_engine_dir(path: &Path) -> Option<PathBuf> {
    if !path.exists() {
        return None;
    }
    if path.is_file() {
        let name = path.file_name().and_then(|n| n.to_str())?;
        return if name == "cli.ts" {
            Some(path.to_path_buf())
        } else {
            None
        };
    }

    let direct_suffix = Path::new("packages")
        .join("cli")
        .join("engine")
        .join("packages")
        .join("coding-agent")
        .join("src")
        .join("cli.ts");

    let candidates = [
        path.join(&direct_suffix),
        path.join("ORIONAI").join(&direct_suffix),
        path.join("packages").join("coding-agent").join("src").join("cli.ts"),
        path.join("src").join("cli.ts"),
        path.join("cli.ts"),
    ];

    candidates.into_iter().find(|p| p.is_file())
}

pub fn managed_bun_path() -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    let bin_name = if cfg!(windows) { "bun.exe" } else { "bun" };
    let path = home.join(".orion-cli").join("runtime").join("bin").join(bin_name);
    if path.is_file() {
        Some(path)
    } else {
        None
    }
}

pub fn managed_engine_cli_path() -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    let path = home
        .join(".orion-cli")
        .join("engine")
        .join("packages")
        .join("cli")
        .join("engine")
        .join("packages")
        .join("coding-agent")
        .join("src")
        .join("cli.ts");
    if path.is_file() {
        Some(path)
    } else {
        None
    }
}

fn config_file_path() -> Option<PathBuf> {
    Some(dirs::home_dir()?.join(".orion-cli").join("desktop-engine.json"))
}

pub fn read_desktop_engine_config() -> DesktopEngineConfig {
    let Some(path) = config_file_path() else {
        return DesktopEngineConfig::default();
    };
    let Ok(raw) = fs::read_to_string(path) else {
        return DesktopEngineConfig::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn write_desktop_engine_config(cfg: &DesktopEngineConfig) -> Result<(), String> {
    let path = config_file_path().ok_or_else(|| "Direktori home tidak tersedia.".to_string())?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let json = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    fs::write(path, json).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bun_asset_name_cross_platform() {
        assert_eq!(
            bun_asset_name_for_platform("macos", "aarch64").unwrap(),
            "bun-darwin-aarch64.zip"
        );
        assert_eq!(
            bun_asset_name_for_platform("macos", "x86_64").unwrap(),
            "bun-darwin-x64.zip"
        );
        assert_eq!(
            bun_asset_name_for_platform("linux", "x86_64").unwrap(),
            "bun-linux-x64.zip"
        );
        assert_eq!(
            bun_asset_name_for_platform("linux", "aarch64").unwrap(),
            "bun-linux-aarch64.zip"
        );
        assert_eq!(
            bun_asset_name_for_platform("windows", "x86_64").unwrap(),
            "bun-windows-x64.zip"
        );
        assert!(bun_asset_name_for_platform("freebsd", "x86_64").is_err());
    }

    #[test]
    fn test_strip_archive_root() {
        let input = Path::new("ORIONAI-feat-cli-package/packages/cli/engine/package.json");
        assert_eq!(
            strip_archive_root(input),
            PathBuf::from("packages/cli/engine/package.json")
        );
        assert_eq!(strip_archive_root(Path::new("ORIONAI-feat-cli-package")), PathBuf::new());
    }

    #[test]
    fn test_validate_engine_dir() {
        let tmp = std::env::temp_dir().join(format!("orion-test-{}", uuid::Uuid::new_v4()));
        let cli_path = tmp
            .join("packages")
            .join("cli")
            .join("engine")
            .join("packages")
            .join("coding-agent")
            .join("src")
            .join("cli.ts");
        fs::create_dir_all(cli_path.parent().unwrap()).unwrap();
        fs::write(&cli_path, "// cli").unwrap();

        assert_eq!(validate_engine_dir(&tmp), Some(cli_path.clone()));
        assert_eq!(validate_engine_dir(&cli_path), Some(cli_path.clone()));
        assert_eq!(validate_engine_dir(&tmp.join("nonexistent")), None);

        let _ = fs::remove_dir_all(&tmp);
    }
}
