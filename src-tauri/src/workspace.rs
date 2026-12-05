use chrono::Utc;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};
use tauri::Emitter;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::oneshot;
use walkdir::WalkDir;

const MAX_FILE_READ_BYTES: usize = 512 * 1024;
const MAX_ONESHOT_OUT_BYTES: usize = 256 * 1024;
const MAX_WALK_FILES: usize = 3000;
const TERMINAL_STREAM_TIMEOUT_SECS: u64 = 3600;
const TERMINAL_ONESHOT_TIMEOUT_SECS: u64 = 60;
const GIT_TIMEOUT_SECS: u64 = 15;
const MAX_UNTRACKED_DIFF_BYTES: u64 = 64 * 1024;
const MAX_DIFF_CHARS_PER_FILE: usize = 120_000;

const IGNORED_DIRS: &[&str] = &[
    "node_modules",
    ".git",
    ".hg",
    ".svn",
    ".DS_Store",
    "$Recycle.Bin",
    "System Volume Information",
    ".Trash",
    "Library",
    ".cache",
    ".npm",
    ".yarn",
    ".vscode",
    ".idea",
];

const FILE_WALK_SKIP: &[&str] = &[
    "node_modules",
    ".git",
    ".hg",
    ".svn",
    ".DS_Store",
    "$Recycle.Bin",
    "System Volume Information",
    ".Trash",
    "Library",
    ".cache",
    ".npm",
    ".yarn",
    ".vscode",
    ".idea",
    "dist",
    "build",
    ".next",
    ".nuxt",
    "coverage",
    "__pycache__",
    "target",
    ".venv",
    "venv",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RecentWorkspace {
    path: String,
    name: String,
    #[serde(rename = "lastOpened")]
    last_opened: String,
}

#[derive(Debug)]
struct GitOutput {
    ok: bool,
    stdout: String,
    stderr: String,
}

#[derive(Debug, Clone, Copy, Default)]
struct NumStat {
    additions: usize,
    deletions: usize,
}

pub struct WorkspaceManager {
    running_streams: Arc<Mutex<HashMap<String, oneshot::Sender<()>>>>,
}

impl Default for WorkspaceManager {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkspaceManager {
    pub fn new() -> Self {
        let mgr = Self {
            running_streams: Arc::new(Mutex::new(HashMap::new())),
        };
        let _ = mgr.get_default_workspace();
        mgr
    }

    pub fn get_default_workspace(&self) -> String {
        let default_dir = home_dir().join(".orion").join("workspace");
        let _ = fs::create_dir_all(&default_dir);
        default_dir.to_string_lossy().into_owned()
    }

    pub fn get_info(&self) -> Value {
        let default_path = self.get_default_workspace();
        let home = home_dir().to_string_lossy().into_owned();
        let cwd = std::env::current_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| default_path.clone());

        json!({
            "success": true,
            "defaultWorkspace": default_path,
            "homedir": home,
            "cwd": cwd,
            "platform": platform_name(),
        })
    }

    pub fn list_recent(&self) -> Value {
        json!({
            "success": true,
            "recentWorkspaces": load_recent_workspaces(),
        })
    }

    pub fn add_recent(&self, folder: &str) -> Value {
        let trimmed = folder.trim();
        if trimmed.is_empty() {
            return json!({
                "success": false,
                "message": "Path wajib diisi.",
            });
        }

        let config_dir = orion_config_dir();
        if let Err(err) = fs::create_dir_all(&config_dir) {
            return json!({
                "success": false,
                "message": format!("Gagal membuat direktori konfigurasi: {}", err),
            });
        }

        let ws_path = trimmed.to_string();
        let ws_name = Path::new(&ws_path)
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&ws_path)
            .to_string();

        let mut list: Vec<RecentWorkspace> = load_recent_workspaces()
            .into_iter()
            .filter(|item| item.path != ws_path)
            .collect();

        list.insert(
            0,
            RecentWorkspace {
                path: ws_path,
                name: ws_name,
                last_opened: Utc::now().to_rfc3339(),
            },
        );
        list.truncate(10);

        if let Ok(serialized) = serde_json::to_string_pretty(&list) {
            let _ = fs::write(recent_workspaces_file(), serialized);
        }

        json!({
            "success": true,
            "recentWorkspaces": list,
        })
    }

    pub fn browse_directory(&self, target: Option<&str>) -> Value {
        let home = home_dir();
        let raw_target = target.map(str::trim).filter(|s| !s.is_empty());

        let mut resolved = match raw_target {
            Some(t) => normalize_path(Path::new(t)),
            None => home.clone(),
        };

        if !resolved.exists() {
            resolved = home.clone();
        }
        if !resolved.is_dir() {
            if let Some(parent) = resolved.parent() {
                resolved = parent.to_path_buf();
            }
        }

        let parent_path = resolved
            .parent()
            .filter(|p| *p != resolved.as_path())
            .map(|p| p.to_string_lossy().into_owned());

        let read_dir = match fs::read_dir(&resolved) {
            Ok(rd) => rd,
            Err(err) => {
                return json!({
                    "success": false,
                    "message": format!("Gagal membaca direktori: {}", err),
                });
            }
        };

        let mut directories: Vec<(bool, String, String, &'static str)> = Vec::new();
        for entry in read_dir.flatten() {
            let file_type = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };
            if !file_type.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') && name != ".orion" {
                continue;
            }
            if IGNORED_DIRS.contains(&name.as_str()) {
                continue;
            }
            let sub_path = entry.path();
            let (is_project, project_type) = detect_project_type(&sub_path);
            directories.push((
                is_project,
                name,
                sub_path.to_string_lossy().into_owned(),
                project_type,
            ));
        }

        directories.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
        });

        let dir_json: Vec<Value> = directories
            .into_iter()
            .map(|(is_project, name, path, project_type)| {
                json!({
                    "name": name,
                    "path": path,
                    "isProject": is_project,
                    "projectType": project_type,
                })
            })
            .collect();

        let (is_current_project, current_project_type) = detect_project_type(&resolved);
        let resolved_str = resolved.to_string_lossy().into_owned();
        let current_name = resolved
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&resolved_str)
            .to_string();

        json!({
            "success": true,
            "currentPath": resolved_str,
            "name": current_name,
            "parentPath": parent_path,
            "breadcrumbs": build_breadcrumbs(&resolved),
            "quickAccess": get_quick_access_list(&self.get_default_workspace()),
            "recentWorkspaces": load_recent_workspaces(),
            "isCurrentProject": is_current_project,
            "currentProjectType": current_project_type,
            "directories": dir_json,
        })
    }

    pub fn list_files(&self, root: Option<&str>, query: Option<&str>, limit: usize) -> Value {
        let Some(root_path) = self.resolve_workspace_root(root) else {
            return json!({
                "success": false,
                "message": "Workspace tidak ditemukan.",
            });
        };

        let effective_limit = if limit == 0 {
            80
        } else {
            limit.min(MAX_WALK_FILES)
        };
        let q = query.unwrap_or("").trim().to_lowercase();

        #[derive(Debug)]
        struct FileEntry {
            path: String,
            name: String,
            dir: String,
            ext: String,
            size: u64,
            mtime_ms: u64,
        }

        let mut collected: Vec<FileEntry> = Vec::new();

        let git_list = run_git_sync(
            &root_path,
            &["ls-files", "--cached", "--others", "--exclude-standard"],
        );

        if git_list.ok && !git_list.stdout.trim().is_empty() {
            for raw_rel in git_list.stdout.lines() {
                let rel_path = raw_rel.trim();
                if rel_path.is_empty() {
                    continue;
                }
                if should_skip_git_rel_path(rel_path) {
                    continue;
                }
                let normalized_rel = rel_path.replace('\\', "/");
                let path_obj = Path::new(&normalized_rel);
                let name = path_obj
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&normalized_rel)
                    .to_string();

                if !q.is_empty()
                    && !normalized_rel.to_lowercase().contains(&q)
                    && !name.to_lowercase().contains(&q)
                {
                    continue;
                }

                let full_path = root_path.join(rel_path);
                let meta = match fs::metadata(&full_path) {
                    Ok(m) if m.is_file() => m,
                    _ => continue,
                };

                let dir = path_obj
                    .parent()
                    .and_then(|p| p.to_str())
                    .filter(|s| !s.is_empty() && *s != ".")
                    .unwrap_or("")
                    .to_string();
                let ext = path_obj
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| format!(".{}", e.to_lowercase()))
                    .unwrap_or_default();

                collected.push(FileEntry {
                    path: normalized_rel,
                    name,
                    dir,
                    ext,
                    size: meta.len(),
                    mtime_ms: metadata_mtime_ms(&meta),
                });
            }
        } else {
            let mut scanned = 0usize;
            let walker = WalkDir::new(&root_path)
                .max_depth(8)
                .into_iter()
                .filter_entry(|e| {
                    if e.depth() == 0 {
                        return true;
                    }
                    let name = e.file_name().to_string_lossy();
                    if FILE_WALK_SKIP.contains(&name.as_ref()) {
                        return false;
                    }
                    if e.file_type().is_dir() && name.starts_with('.') && name != ".github" {
                        return false;
                    }
                    true
                });

            for entry in walker.flatten() {
                if scanned >= MAX_WALK_FILES {
                    break;
                }
                if !entry.file_type().is_file() {
                    continue;
                }
                scanned += 1;

                let rel = match entry.path().strip_prefix(&root_path) {
                    Ok(r) => r.to_string_lossy().replace('\\', "/"),
                    Err(_) => continue,
                };
                let name = entry.file_name().to_string_lossy().into_owned();
                if !q.is_empty()
                    && !rel.to_lowercase().contains(&q)
                    && !name.to_lowercase().contains(&q)
                {
                    continue;
                }

                let (size, mtime_ms) = match entry.metadata() {
                    Ok(m) => (m.len(), metadata_mtime_ms(&m)),
                    Err(_) => (0, 0),
                };

                let path_obj = Path::new(&rel);
                let dir = path_obj
                    .parent()
                    .and_then(|p| p.to_str())
                    .filter(|s| !s.is_empty() && *s != ".")
                    .unwrap_or("")
                    .to_string();
                let ext = path_obj
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| format!(".{}", e.to_lowercase()))
                    .unwrap_or_default();

                collected.push(FileEntry {
                    path: rel,
                    name,
                    dir,
                    ext,
                    size,
                    mtime_ms,
                });
            }
        }

        collected.sort_by(|a, b| {
            if !q.is_empty() {
                let a_rank = basename_match_rank(&a.name, &q);
                let b_rank = basename_match_rank(&b.name, &q);
                if a_rank != b_rank {
                    return b_rank.cmp(&a_rank);
                }
            }
            b.mtime_ms.cmp(&a.mtime_ms)
        });

        let total = collected.len();
        let files: Vec<Value> = collected
            .into_iter()
            .take(effective_limit)
            .map(|f| {
                json!({
                    "path": f.path,
                    "name": f.name,
                    "dir": f.dir,
                    "ext": f.ext,
                    "size": f.size,
                    "mtimeMs": f.mtime_ms,
                })
            })
            .collect();

        json!({
            "success": true,
            "root": root_path.to_string_lossy(),
            "total": total,
            "files": files,
        })
    }

    pub fn list_tree(&self, root: Option<&str>, dir: Option<&str>) -> Value {
        let Some(root_path) = self.resolve_workspace_root(root) else {
            return json!({
                "success": false,
                "message": "Workspace tidak ditemukan.",
            });
        };

        let rel_dir = dir
            .unwrap_or("")
            .trim()
            .trim_start_matches('/')
            .replace('\\', "/");

        if rel_dir.split('/').any(|part| part == "..") {
            return json!({
                "success": false,
                "message": "Path direktori tidak valid.",
            });
        }

        let target_dir = if rel_dir.is_empty() {
            root_path.clone()
        } else {
            root_path.join(&rel_dir)
        };

        let root_canon = fs::canonicalize(&root_path).unwrap_or_else(|_| root_path.clone());
        let target_canon = match fs::canonicalize(&target_dir) {
            Ok(p) if p.starts_with(&root_canon) && p.is_dir() => p,
            _ => {
                return json!({
                    "success": false,
                    "message": "Direktori tidak ditemukan di dalam workspace.",
                });
            }
        };

        let read_dir = match fs::read_dir(&target_canon) {
            Ok(rd) => rd,
            Err(err) => {
                return json!({
                    "success": false,
                    "message": format!("Gagal membaca direktori: {}", err),
                });
            }
        };

        let mut items: Vec<(bool, String, String, String)> = Vec::new();
        for entry in read_dir.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_dir = entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false);
            let rel_path = if rel_dir.is_empty() {
                name.clone()
            } else {
                format!("{}/{}", rel_dir, name)
            };
            let ext = if is_dir {
                String::new()
            } else {
                Path::new(&name)
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_lowercase()
            };
            items.push((is_dir, name, rel_path, ext));
        }

        items.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
        });

        let entries: Vec<Value> = items
            .into_iter()
            .map(|(is_dir, name, path, ext)| {
                json!({
                    "name": name,
                    "path": path,
                    "isDir": is_dir,
                    "ext": ext,
                })
            })
            .collect();

        let root_name = root_path
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Workspace")
            .to_string();

        json!({
            "success": true,
            "root": root_path.to_string_lossy(),
            "rootName": root_name,
            "dir": rel_dir,
            "entries": entries,
        })
    }

    pub fn read_file(&self, root: Option<&str>, file: &str) -> Value {
        let rel = strip_file_line_range(file.trim());
        if rel.is_empty() {
            return json!({
                "success": false,
                "message": "Parameter root dan file wajib diisi.",
            });
        }

        let target_path = if has_skill_scheme(rel) {
            match resolve_skill_uri_file(rel) {
                Ok(p) => p,
                Err(msg) => {
                    return json!({
                        "success": false,
                        "message": msg,
                    });
                }
            }
        } else {
            let candidate = if rel == "~" {
                home_dir()
            } else if let Some(rest) = rel.strip_prefix("~/") {
                home_dir().join(rest)
            } else if Path::new(rel).is_absolute() {
                PathBuf::from(rel)
            } else {
                let Some(root_path) = self.resolve_workspace_root(root) else {
                    return json!({
                        "success": false,
                        "message": "Workspace tidak ditemukan.",
                    });
                };
                let canon_root = match fs::canonicalize(&root_path) {
                    Ok(p) => p,
                    Err(_) => {
                        return json!({
                            "success": false,
                            "message": "Workspace tidak ditemukan.",
                        });
                    }
                };
                canon_root.join(rel)
            };

            match fs::canonicalize(&candidate) {
                Ok(canon_target) => canon_target,
                Err(_) => {
                    return json!({
                        "success": false,
                        "message": "File tidak ditemukan.",
                    });
                }
            }
        };

        let meta = match fs::metadata(&target_path) {
            Ok(m) if m.is_file() => m,
            _ => {
                return json!({
                    "success": false,
                    "message": "File tidak ditemukan.",
                });
            }
        };

        let file_size = meta.len();
        let file_name = target_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(rel)
            .to_string();

        let mut f = match fs::File::open(&target_path) {
            Ok(f) => f,
            Err(err) => {
                return json!({
                    "success": false,
                    "message": err.to_string(),
                });
            }
        };

        let mut buf = Vec::with_capacity((file_size as usize).min(MAX_FILE_READ_BYTES + 1));
        if let Err(err) = f
            .by_ref()
            .take((MAX_FILE_READ_BYTES + 1) as u64)
            .read_to_end(&mut buf)
        {
            return json!({
                "success": false,
                "message": err.to_string(),
            });
        }

        let truncated = file_size > MAX_FILE_READ_BYTES as u64 || buf.len() > MAX_FILE_READ_BYTES;
        if buf.len() > MAX_FILE_READ_BYTES {
            buf.truncate(MAX_FILE_READ_BYTES);
        }

        let probe_len = buf.len().min(8000);
        let is_binary = buf[..probe_len].contains(&0);

        let (content, line_count) = if is_binary {
            (String::new(), 0usize)
        } else {
            let text = String::from_utf8_lossy(&buf).into_owned();
            let count = if text.is_empty() {
                0
            } else {
                text.split('\n').count()
            };
            (text, count)
        };

        json!({
            "success": true,
            "path": rel,
            "name": file_name,
            "size": file_size,
            "isBinary": is_binary,
            "truncated": truncated,
            "lineCount": line_count,
            "content": content,
        })
    }

    pub fn open_external_url(&self, url: &str) -> Value {
        let trimmed = url.trim();
        if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
            return json!({
                "success": false,
                "message": "URL harus diawali http:// atau https://."
            });
        }

        #[cfg(target_os = "macos")]
        let spawn_res = std::process::Command::new("open").arg(trimmed).spawn();

        #[cfg(target_os = "linux")]
        let spawn_res = std::process::Command::new("xdg-open").arg(trimmed).spawn();

        #[cfg(target_os = "windows")]
        let spawn_res = {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            std::process::Command::new("cmd")
                .args(["/C", "start", "", trimmed])
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
        };

        match spawn_res {
            Ok(_) => json!({ "success": true, "url": trimmed }),
            Err(err) => json!({
                "success": false,
                "message": format!("Gagal membuka tautan di browser: {err}")
            }),
        }
    }

    pub async fn git_status(&self, root: Option<&str>) -> Value {
        let Some(root_path) = self.resolve_workspace_root(root) else {
            return json!({
                "success": false,
                "message": "Workspace tidak ditemukan.",
            });
        };
        let root_str = root_path.to_string_lossy().into_owned();

        let check = run_git(&root_path, &["rev-parse", "--is-inside-work-tree"]).await;
        if !check.ok || check.stdout.trim() != "true" {
            return json!({
                "success": true,
                "isGitRepo": false,
                "root": root_str,
                "branch": "",
                "insertions": 0,
                "deletions": 0,
                "files": [],
                "summary": { "additions": 0, "deletions": 0, "fileCount": 0 },
                "staged": [],
                "changes": [],
                "diffs": {},
            });
        }

        let (
            branch_res,
            status_res,
            unstaged_stat_res,
            staged_stat_res,
            unstaged_diff_res,
            staged_diff_res,
        ) = tokio::join!(
            run_git(&root_path, &["rev-parse", "--abbrev-ref", "HEAD"]),
            run_git(&root_path, &["status", "--porcelain=v1", "-uall"]),
            run_git(&root_path, &["diff", "--numstat"]),
            run_git(&root_path, &["diff", "--cached", "--numstat"]),
            run_git(&root_path, &["diff", "--no-color"]),
            run_git(&root_path, &["diff", "--cached", "--no-color"]),
        );

        let unstaged_stats = parse_numstat(&unstaged_stat_res.stdout);
        let staged_stats = parse_numstat(&staged_stat_res.stdout);
        let mut diffs = split_diff_by_file(&staged_diff_res.stdout);
        for (k, v) in split_diff_by_file(&unstaged_diff_res.stdout) {
            diffs.insert(k, v);
        }

        let mut staged: Vec<Value> = Vec::new();
        let mut changes: Vec<Value> = Vec::new();
        let mut files: Vec<Value> = Vec::new();
        let mut unique_files: HashSet<String> = HashSet::new();
        let mut total_additions = 0usize;
        let mut total_deletions = 0usize;

        for raw_line in status_res.stdout.lines() {
            if raw_line.len() < 4 {
                continue;
            }
            let bytes = raw_line.as_bytes();
            let x = bytes[0] as char;
            let y = bytes[1] as char;
            let mut rel_path = raw_line[3..].trim().to_string();
            if let Some((_, rhs)) = rel_path.rsplit_once(" -> ") {
                rel_path = rhs.trim().to_string();
            }
            rel_path = rel_path.trim_matches('"').to_string();

            let path_obj = Path::new(&rel_path);
            let name = path_obj
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&rel_path)
                .to_string();
            let dir = path_obj
                .parent()
                .and_then(|p| p.to_str())
                .filter(|s| !s.is_empty() && *s != ".")
                .unwrap_or("")
                .to_string();

            unique_files.insert(rel_path.clone());

            if x != ' ' && x != '?' {
                let st = staged_stats.get(&rel_path).copied().unwrap_or_default();
                total_additions += st.additions;
                total_deletions += st.deletions;
                let status_str = x.to_string();
                staged.push(json!({
                    "path": rel_path,
                    "name": name,
                    "dir": dir,
                    "status": status_str,
                    "additions": st.additions,
                    "deletions": st.deletions,
                }));
                files.push(json!({
                    "path": rel_path,
                    "name": name,
                    "dir": dir,
                    "status": status_str,
                    "staged": true,
                    "additions": st.additions,
                    "deletions": st.deletions,
                }));
            }

            if y != ' ' || x == '?' {
                let status_code = if x == '?' { 'U' } else { y };
                let mut st = unstaged_stats.get(&rel_path).copied().unwrap_or_default();
                if status_code == 'U' && !diffs.contains_key(&rel_path) {
                    if let Some((preview_diff, line_count)) =
                        build_untracked_diff(&root_path, &rel_path)
                    {
                        st = NumStat {
                            additions: line_count,
                            deletions: 0,
                        };
                        diffs.insert(rel_path.clone(), preview_diff);
                    }
                }
                total_additions += st.additions;
                total_deletions += st.deletions;
                let status_str = status_code.to_string();
                changes.push(json!({
                    "path": rel_path,
                    "name": name,
                    "dir": dir,
                    "status": status_str,
                    "additions": st.additions,
                    "deletions": st.deletions,
                }));
                files.push(json!({
                    "path": rel_path,
                    "name": name,
                    "dir": dir,
                    "status": status_str,
                    "staged": false,
                    "additions": st.additions,
                    "deletions": st.deletions,
                }));
            }
        }

        json!({
            "success": true,
            "isGitRepo": true,
            "root": root_str,
            "branch": branch_res.stdout.trim(),
            "insertions": total_additions,
            "deletions": total_deletions,
            "files": files,
            "summary": {
                "additions": total_additions,
                "deletions": total_deletions,
                "fileCount": unique_files.len(),
            },
            "staged": staged,
            "changes": changes,
            "diffs": diffs,
        })
    }

    pub async fn git_diff(&self, root: Option<&str>, file: Option<&str>) -> Value {
        let Some(root_path) = self.resolve_workspace_root(root) else {
            return json!({
                "success": false,
                "message": "Workspace tidak ditemukan.",
            });
        };
        let root_str = root_path.to_string_lossy().into_owned();

        let check = run_git(&root_path, &["rev-parse", "--is-inside-work-tree"]).await;
        if !check.ok || check.stdout.trim() != "true" {
            return json!({
                "success": false,
                "isGitRepo": false,
                "message": "Direktori bukan repository Git.",
            });
        }

        if let Some(target_file) = file.map(str::trim).filter(|s| !s.is_empty()) {
            let unstaged_args = ["diff", "--no-color", "--", target_file];
            let staged_args = ["diff", "--cached", "--no-color", "--", target_file];
            let (unstaged, staged) = tokio::join!(
                run_git(&root_path, &unstaged_args),
                run_git(&root_path, &staged_args),
            );

            let mut combined = String::new();
            if !staged.stdout.is_empty() {
                combined.push_str(&staged.stdout);
            }
            if !unstaged.stdout.is_empty() {
                if !combined.is_empty() && !combined.ends_with('\n') {
                    combined.push('\n');
                }
                combined.push_str(&unstaged.stdout);
            }

            if combined.trim().is_empty() {
                if let Some((preview, _)) = build_untracked_diff(&root_path, target_file) {
                    combined = preview;
                }
            }

            return json!({
                "success": true,
                "root": root_str,
                "file": target_file,
                "diff": truncate_chars(&combined, MAX_DIFF_CHARS_PER_FILE),
            });
        }

        let (unstaged, staged) = tokio::join!(
            run_git(&root_path, &["diff", "--no-color"]),
            run_git(&root_path, &["diff", "--cached", "--no-color"]),
        );

        let mut diffs = split_diff_by_file(&staged.stdout);
        for (k, v) in split_diff_by_file(&unstaged.stdout) {
            diffs.insert(k, v);
        }

        let mut combined = String::new();
        if !staged.stdout.is_empty() {
            combined.push_str(&staged.stdout);
        }
        if !unstaged.stdout.is_empty() {
            if !combined.is_empty() && !combined.ends_with('\n') {
                combined.push('\n');
            }
            combined.push_str(&unstaged.stdout);
        }

        json!({
            "success": true,
            "root": root_str,
            "diff": combined,
            "diffs": diffs,
        })
    }

    pub async fn git_commit(&self, root: Option<&str>, message: &str) -> Value {
        let Some(root_path) = self.resolve_workspace_root(root) else {
            return json!({
                "success": false,
                "message": "Workspace tidak ditemukan.",
            });
        };

        let msg = message.trim();
        if msg.is_empty() {
            return json!({
                "success": false,
                "message": "Pesan commit wajib diisi.",
            });
        }

        let add_res = run_git(&root_path, &["add", "-A"]).await;
        if !add_res.ok {
            let err_msg = if !add_res.stderr.trim().is_empty() {
                add_res.stderr.trim().to_string()
            } else {
                "Gagal git add.".to_string()
            };
            return json!({
                "success": false,
                "message": err_msg,
            });
        }

        let commit_res = run_git(&root_path, &["commit", "-m", msg]).await;
        if !commit_res.ok {
            let err_msg = if !commit_res.stderr.trim().is_empty() {
                commit_res.stderr.trim().to_string()
            } else if !commit_res.stdout.trim().is_empty() {
                commit_res.stdout.trim().to_string()
            } else {
                "Gagal commit.".to_string()
            };
            return json!({
                "success": false,
                "message": err_msg,
            });
        }

        let out = if !commit_res.stdout.trim().is_empty() {
            commit_res.stdout.trim()
        } else {
            commit_res.stderr.trim()
        };

        json!({
            "success": true,
            "output": out,
        })
    }

    fn resolve_terminal_cwd(&self, cwd: Option<&str>) -> Option<PathBuf> {
        if let Some(raw) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
            let expanded = if raw == "~" {
                home_dir()
            } else if let Some(rest) = raw.strip_prefix("~/") {
                home_dir().join(rest)
            } else {
                PathBuf::from(raw)
            };
            if expanded.is_dir() {
                return Some(fs::canonicalize(&expanded).unwrap_or(expanded));
            }
        }
        self.resolve_workspace_root(cwd)
    }

    pub async fn run_terminal_oneshot(&self, root: Option<&str>, command: &str) -> Value {
        let Some(root_path) = self.resolve_terminal_cwd(root) else {
            return json!({
                "success": false,
                "message": "Workspace tidak ditemukan.",
            });
        };
        let root_str = root_path.to_string_lossy().into_owned();
        let cmd_str = command.trim();

        if cmd_str.is_empty() {
            return json!({
                "success": true,
                "stdout": "",
                "stderr": "",
                "exitCode": 0,
                "cwd": root_str,
                "durationMs": 0,
            });
        }

        let pwd_file = make_pwd_capture_file("oneshot");
        let wrapped_cmd = wrap_command_with_pwd_capture(cmd_str, &pwd_file);

        let started = Instant::now();
        let mut cmd = build_shell_command(&wrapped_cmd, &root_path);
        cmd.stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let child = match cmd.spawn() {
            Ok(c) => c,
            Err(err) => {
                let _ = fs::remove_file(&pwd_file);
                return json!({
                    "success": false,
                    "message": err.to_string(),
                });
            }
        };

        let result = tokio::time::timeout(
            Duration::from_secs(TERMINAL_ONESHOT_TIMEOUT_SECS),
            child.wait_with_output(),
        )
        .await;

        let final_cwd = read_and_remove_pwd_capture(&pwd_file).unwrap_or(root_str);
        let duration_ms = started.elapsed().as_millis() as u64;

        match result {
            Ok(Ok(output)) => {
                let mut stdout = String::from_utf8_lossy(&output.stdout).into_owned();
                let mut stderr = String::from_utf8_lossy(&output.stderr).into_owned();
                if stdout.len() > MAX_ONESHOT_OUT_BYTES {
                    stdout = truncate_chars(&stdout, MAX_ONESHOT_OUT_BYTES);
                }
                if stderr.len() > MAX_ONESHOT_OUT_BYTES {
                    stderr = truncate_chars(&stderr, MAX_ONESHOT_OUT_BYTES);
                }
                let exit_code = output.status.code().unwrap_or(0);
                json!({
                    "success": true,
                    "stdout": stdout.trim_end_matches('\n'),
                    "stderr": stderr.trim_end_matches('\n'),
                    "exitCode": exit_code,
                    "cwd": final_cwd,
                    "durationMs": duration_ms,
                })
            }
            Ok(Err(err)) => json!({
                "success": false,
                "message": err.to_string(),
            }),
            Err(_) => json!({
                "success": false,
                "message": format!("Perintah timeout setelah {} detik.", TERMINAL_ONESHOT_TIMEOUT_SECS),
                "exitCode": 124,
                "cwd": final_cwd,
                "durationMs": duration_ms,
            }),
        }
    }

    pub async fn start_terminal_stream(
        &self,
        app: tauri::AppHandle,
        stream_id: String,
        root: Option<&str>,
        command: &str,
    ) -> Result<(), String> {
        let root_path = self
            .resolve_terminal_cwd(root)
            .ok_or_else(|| "Workspace tidak ditemukan.".to_string())?;
        let root_str = root_path.to_string_lossy().into_owned();
        let event_name = format!("orion:stream:{}", stream_id);
        let trimmed_cmd = command.trim().to_string();
        let prompt_user = std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .unwrap_or_default();

        let _ = app.emit(
            &event_name,
            json!({
                "type": "start",
                "runId": stream_id,
                "cwd": root_str,
                "promptUser": prompt_user,
                "command": trimmed_cmd,
            }),
        );

        if trimmed_cmd.is_empty() {
            let _ = app.emit(
                &event_name,
                json!({
                    "type": "done",
                    "exitCode": 0,
                    "durationMs": 0,
                    "cwd": root_str,
                }),
            );
            let _ = app.emit(&event_name, json!({ "type": "__sse_close__" }));
            return Ok(());
        }

        let pwd_file = make_pwd_capture_file(&stream_id);
        let wrapped_cmd = wrap_command_with_pwd_capture(&trimmed_cmd, &pwd_file);

        let mut cmd = build_shell_command(&wrapped_cmd, &root_path);
        cmd.stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(err) => {
                let _ = fs::remove_file(&pwd_file);
                let msg = err.to_string();
                let _ = app.emit(&event_name, json!({ "type": "stderr", "chunk": msg }));
                let _ = app.emit(
                    &event_name,
                    json!({
                        "type": "done",
                        "exitCode": 1,
                        "durationMs": 0,
                        "cwd": root_str,
                    }),
                );
                let _ = app.emit(&event_name, json!({ "type": "__sse_close__" }));
                return Err(msg);
            }
        };

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let (kill_tx, mut kill_rx) = oneshot::channel::<()>();
        {
            let mut map = self.running_streams.lock();
            if let Some(prev_tx) = map.insert(stream_id.clone(), kill_tx) {
                let _ = prev_tx.send(());
            }
        }

        let streams_ref = Arc::clone(&self.running_streams);
        let run_id_clone = stream_id.clone();

        tokio::spawn(async move {
            let started = Instant::now();

            let stdout_handle = stdout.map(|mut out| {
                let app_out = app.clone();
                let ev_out = event_name.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    loop {
                        match out.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                let chunk = String::from_utf8_lossy(&buf[..n]).into_owned();
                                let _ = app_out.emit(
                                    &ev_out,
                                    json!({
                                        "type": "stdout",
                                        "chunk": chunk,
                                    }),
                                );
                            }
                        }
                    }
                })
            });

            let stderr_handle = stderr.map(|mut err_stream| {
                let app_err = app.clone();
                let ev_err = event_name.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    loop {
                        match err_stream.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                let chunk = String::from_utf8_lossy(&buf[..n]).into_owned();
                                let _ = app_err.emit(
                                    &ev_err,
                                    json!({
                                        "type": "stderr",
                                        "chunk": chunk,
                                    }),
                                );
                            }
                        }
                    }
                })
            });

            let exit_code: i32 = tokio::select! {
                status = child.wait() => {
                    match status {
                        Ok(s) => s.code().unwrap_or(0),
                        Err(e) => {
                            let _ = app.emit(&event_name, json!({ "type": "stderr", "chunk": e.to_string() }));
                            1
                        }
                    }
                }
                _ = &mut kill_rx => {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    130
                }
                _ = tokio::time::sleep(Duration::from_secs(TERMINAL_STREAM_TIMEOUT_SECS)) => {
                    let _ = app.emit(
                        &event_name,
                        json!({
                            "type": "stderr",
                            "chunk": format!("\nCommand timed out after {}s\n", TERMINAL_STREAM_TIMEOUT_SECS),
                        }),
                    );
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    124
                }
            };

            if let Some(h) = stdout_handle {
                let _ = tokio::time::timeout(Duration::from_secs(2), h).await;
            }
            if let Some(h) = stderr_handle {
                let _ = tokio::time::timeout(Duration::from_secs(2), h).await;
            }

            {
                let mut map = streams_ref.lock();
                map.remove(&run_id_clone);
            }

            let final_cwd = read_and_remove_pwd_capture(&pwd_file).unwrap_or(root_str);
            let duration_ms = started.elapsed().as_millis() as u64;
            let _ = app.emit(
                &event_name,
                json!({
                    "type": "done",
                    "exitCode": exit_code,
                    "durationMs": duration_ms,
                    "cwd": final_cwd,
                }),
            );
            let _ = app.emit(&event_name, json!({ "type": "__sse_close__" }));
        });

        Ok(())
    }

    pub async fn stop_terminal_stream(&self, run_id: &str) -> Value {
        let key = run_id.trim();
        if key.is_empty() {
            return json!({
                "success": false,
                "message": "Tidak ada proses aktif.",
            });
        }

        let tx = {
            let mut map = self.running_streams.lock();
            map.remove(key)
        };

        if let Some(kill_tx) = tx {
            let _ = kill_tx.send(());
            json!({ "success": true })
        } else {
            json!({
                "success": false,
                "message": "Tidak ada proses aktif.",
            })
        }
    }

    pub fn shutdown_all(&self) {
        let senders: Vec<oneshot::Sender<()>> = {
            let mut map = self.running_streams.lock();
            map.drain().map(|(_, tx)| tx).collect()
        };
        for tx in senders {
            let _ = tx.send(());
        }
    }

    fn resolve_workspace_root(&self, raw_root: Option<&str>) -> Option<PathBuf> {
        let candidate = match raw_root.map(str::trim).filter(|s| !s.is_empty()) {
            Some(r) => PathBuf::from(r),
            None => PathBuf::from(self.get_default_workspace()),
        };
        let resolved = normalize_path(&candidate);
        if resolved.exists() && resolved.is_dir() {
            Some(resolved)
        } else {
            None
        }
    }
}

fn home_dir() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

fn orion_config_dir() -> PathBuf {
    home_dir().join(".orion")
}

fn recent_workspaces_file() -> PathBuf {
    orion_config_dir().join("recent_workspaces.json")
}

fn load_recent_workspaces() -> Vec<RecentWorkspace> {
    let file = recent_workspaces_file();
    let Ok(raw) = fs::read_to_string(file) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<RecentWorkspace>>(&raw).unwrap_or_default()
}

fn platform_name() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "darwin"
    }
    #[cfg(target_os = "windows")]
    {
        "win32"
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        "linux"
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };

    let mut out = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

fn detect_project_type(dir_path: &Path) -> (bool, &'static str) {
    let Ok(entries) = fs::read_dir(dir_path) else {
        return (false, "folder");
    };
    let mut names = HashSet::new();
    for ent in entries.flatten() {
        if let Some(name) = ent.file_name().to_str() {
            names.insert(name.to_string());
        }
    }
    if names.contains("package.json") {
        return (true, "node");
    }
    if names.contains("requirements.txt")
        || names.contains("pyproject.toml")
        || names.contains("Pipfile")
    {
        return (true, "python");
    }
    if names.contains("go.mod") {
        return (true, "go");
    }
    if names.contains("Cargo.toml") {
        return (true, "rust");
    }
    if names.contains("pom.xml") || names.contains("build.gradle") {
        return (true, "java");
    }
    if names.contains("composer.json") {
        return (true, "php");
    }
    if names.contains(".git") {
        return (true, "git");
    }
    (false, "folder")
}

fn build_breadcrumbs(target: &Path) -> Vec<Value> {
    let mut crumbs = Vec::new();
    let mut curr = PathBuf::new();

    for comp in target.components() {
        match comp {
            Component::Prefix(p) => {
                curr.push(p.as_os_str());
            }
            Component::RootDir => {
                curr.push(comp.as_os_str());
                #[cfg(not(windows))]
                crumbs.push(json!({
                    "name": "Root",
                    "path": curr.to_string_lossy(),
                }));
                #[cfg(windows)]
                crumbs.push(json!({
                    "name": curr.to_string_lossy().trim_end_matches('\\'),
                    "path": curr.to_string_lossy(),
                }));
            }
            Component::Normal(part) => {
                curr.push(part);
                crumbs.push(json!({
                    "name": part.to_string_lossy(),
                    "path": curr.to_string_lossy(),
                }));
            }
            _ => {}
        }
    }

    crumbs
}

fn get_quick_access_list(default_ws: &str) -> Vec<Value> {
    let home = home_dir();
    let mut candidates: Vec<Value> = Vec::new();

    #[cfg(windows)]
    candidates.push(json!({ "name": "C:\\ Drive", "path": "C:\\" }));

    candidates.push(json!({
        "name": "Orion Safe Workspace",
        "path": default_ws,
        "isDefault": true,
        "badge": "Aman",
    }));
    candidates.push(json!({ "name": "Home (~)", "path": home.to_string_lossy() }));

    for name in ["Herd", "Projects", "Documents", "Desktop", "Downloads"] {
        let p = home.join(name);
        candidates.push(json!({ "name": name, "path": p.to_string_lossy() }));
    }

    candidates
        .into_iter()
        .filter(|item| {
            item.get("path")
                .and_then(|v| v.as_str())
                .map(|p| Path::new(p).exists())
                .unwrap_or(false)
        })
        .collect()
}

fn metadata_mtime_ms(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn should_skip_git_rel_path(rel: &str) -> bool {
    for part in rel.split(['/', '\\']) {
        if matches!(part, ".git" | "node_modules" | "dist" | "target") {
            return true;
        }
    }
    false
}

fn basename_match_rank(name: &str, query_lower: &str) -> u8 {
    let lower = name.to_lowercase();
    if lower == query_lower {
        3
    } else if lower.starts_with(query_lower) {
        2
    } else if lower.contains(query_lower) {
        1
    } else {
        0
    }
}

fn has_skill_scheme(s: &str) -> bool {
    s.len() >= 8 && s[..8].eq_ignore_ascii_case("skill://")
}

fn resolve_skill_uri_file(skill_uri: &str) -> Result<PathBuf, String> {
    let raw = skill_uri[8..].trim();
    if raw.is_empty() {
        return Err(format!("Skill '{}' tidak ditemukan.", skill_uri));
    }

    let parts: Vec<&str> = raw.split('/').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return Err(format!("Skill '{}' tidak ditemukan.", skill_uri));
    }

    let skill_name = parts[0];
    if skill_name == "."
        || skill_name == ".."
        || skill_name.contains('\\')
        || skill_name.contains('\0')
    {
        return Err("Akses di luar skill ditolak.".to_string());
    }

    let sub_path = parts[1..].join("/");
    let home = home_dir();

    let mut search_roots = vec![
        home.join(".orion-cli").join("agent").join("skills"),
        home.join(".claude").join("skills"),
        home.join(".agents").join("skills"),
        home.join(".gemini").join("config").join("skills"),
        home.join(".gemini")
            .join("antigravity")
            .join("builtin")
            .join("skills"),
    ];

    let plugins_dir = home.join(".gemini").join("config").join("plugins");
    if let Ok(entries) = fs::read_dir(&plugins_dir) {
        for ent in entries.flatten() {
            if ent.file_type().map(|ft| ft.is_dir()).unwrap_or(false) {
                search_roots.push(ent.path().join("skills"));
            }
        }
    }

    let skill_name_lower = skill_name.to_lowercase();
    let mut folder_path: Option<PathBuf> = None;

    for root in &search_roots {
        let exact = root.join(skill_name);
        if exact.join("SKILL.md").is_file() {
            folder_path = Some(exact);
            break;
        }
        let lower = root.join(&skill_name_lower);
        if lower != exact && lower.join("SKILL.md").is_file() {
            folder_path = Some(lower);
            break;
        }
    }

    let Some(found_folder) = folder_path else {
        return Err(format!("Skill '{}' tidak ditemukan.", skill_uri));
    };

    let canon_folder = fs::canonicalize(&found_folder)
        .map_err(|_| format!("Skill '{}' tidak ditemukan.", skill_uri))?;

    let target = if sub_path.is_empty() {
        canon_folder.join("SKILL.md")
    } else {
        canon_folder.join(&sub_path)
    };

    match fs::canonicalize(&target) {
        Ok(canon_target) => {
            if !canon_target.starts_with(&canon_folder) {
                return Err("Akses di luar skill ditolak.".to_string());
            }
            if !canon_target.is_file() {
                return Err(format!("Skill '{}' tidak ditemukan.", skill_uri));
            }
            Ok(canon_target)
        }
        Err(_) => {
            let lexical = normalize_path(&target);
            if !lexical.starts_with(&canon_folder) {
                return Err("Akses di luar skill ditolak.".to_string());
            }
            Err(format!("Skill '{}' tidak ditemukan.", skill_uri))
        }
    }
}

fn run_git_sync(cwd: &Path, args: &[&str]) -> GitOutput {
    let mut cmd = std::process::Command::new("git");
    cmd.args(args)
        .current_dir(cwd)
        .env("PATH", enriched_path_env())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    match cmd.output() {
        Ok(output) => GitOutput {
            ok: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        },
        Err(err) => GitOutput {
            ok: false,
            stdout: String::new(),
            stderr: err.to_string(),
        },
    }
}

async fn run_git(cwd: &Path, args: &[&str]) -> GitOutput {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(cwd)
        .env("PATH", enriched_path_env())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let spawned = match cmd.spawn() {
        Ok(c) => c,
        Err(err) => {
            return GitOutput {
                ok: false,
                stdout: String::new(),
                stderr: err.to_string(),
            };
        }
    };

    match tokio::time::timeout(
        Duration::from_secs(GIT_TIMEOUT_SECS),
        spawned.wait_with_output(),
    )
    .await
    {
        Ok(Ok(output)) => GitOutput {
            ok: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        },
        Ok(Err(err)) => GitOutput {
            ok: false,
            stdout: String::new(),
            stderr: err.to_string(),
        },
        Err(_) => GitOutput {
            ok: false,
            stdout: String::new(),
            stderr: "git command timed out".to_string(),
        },
    }
}

fn parse_numstat(output: &str) -> HashMap<String, NumStat> {
    let mut map = HashMap::new();
    for line in output.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() >= 3 {
            let additions = if parts[0] == "-" {
                0
            } else {
                parts[0].parse::<usize>().unwrap_or(0)
            };
            let deletions = if parts[1] == "-" {
                0
            } else {
                parts[1].parse::<usize>().unwrap_or(0)
            };
            let file_path = parts[2..].join("\t").trim().to_string();
            map.insert(
                file_path,
                NumStat {
                    additions,
                    deletions,
                },
            );
        }
    }
    map
}

fn split_diff_by_file(raw_diff: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if raw_diff.is_empty() {
        return map;
    }

    let mut current_file: Option<String> = None;
    let mut current_chunk = String::new();

    for line in raw_diff.split_inclusive('\n') {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            if let Some(prev_file) = current_file.take() {
                map.insert(
                    prev_file,
                    truncate_chars(&current_chunk, MAX_DIFF_CHARS_PER_FILE),
                );
                current_chunk.clear();
            }
            if let Some(b_path) = parse_diff_git_b_path(rest) {
                current_file = Some(b_path);
            }
            current_chunk.push_str(line);
        } else if current_file.is_some() {
            current_chunk.push_str(line);
        }
    }

    if let Some(last_file) = current_file {
        map.insert(
            last_file,
            truncate_chars(&current_chunk, MAX_DIFF_CHARS_PER_FILE),
        );
    }

    map
}

fn parse_diff_git_b_path(header_rest: &str) -> Option<String> {
    let trimmed = header_rest.trim();
    let (_, rhs) = trimmed.split_once(" b/")?;
    Some(rhs.trim_matches('"').to_string())
}

fn build_untracked_diff(root: &Path, rel_path: &str) -> Option<(String, usize)> {
    let canon_root = fs::canonicalize(root).ok()?;
    let abs = fs::canonicalize(canon_root.join(rel_path)).ok()?;
    if !abs.starts_with(&canon_root) {
        return None;
    }
    let meta = fs::metadata(&abs).ok()?;
    if !meta.is_file() || meta.len() > MAX_UNTRACKED_DIFF_BYTES {
        return None;
    }
    let buf = fs::read(&abs).ok()?;
    if buf.contains(&0) {
        return None;
    }
    let text = String::from_utf8_lossy(&buf);
    let lines: Vec<&str> = text.split('\n').take(300).collect();
    let count = lines.len();
    let body = lines
        .iter()
        .map(|l| format!("+{}", l))
        .collect::<Vec<_>>()
        .join("\n");
    let diff = format!(
        "diff --git a/{0} b/{0}\nnew file\n@@ -0,0 +1,{1} @@\n{2}",
        rel_path, count, body
    );
    Some((diff, count))
}

/// Build an enriched PATH so macOS/Linux GUI launches include Homebrew, Bun, Node, Herd, Cargo, etc.
pub fn enriched_path_env() -> &'static str {
    static ENRICHED: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ENRICHED.get_or_init(|| {
        let mut dirs_list: Vec<PathBuf> = Vec::new();
        let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();

        let mut push_dir = |p: PathBuf| {
            if !p.as_os_str().is_empty() && p.is_dir() && seen.insert(p.clone()) {
                dirs_list.push(p);
            }
        };

        #[cfg(not(windows))]
        {
            if let Some(home) = dirs::home_dir() {
                push_dir(home.join(".bun").join("bin"));
                push_dir(home.join("Library").join("Application Support").join("Herd").join("bin"));
                push_dir(home.join(".volta").join("bin"));
                push_dir(home.join(".fnm").join("current").join("bin"));
                push_dir(home.join(".asdf").join("shims"));
                push_dir(home.join(".mise").join("shims"));
                push_dir(home.join(".local").join("share").join("mise").join("shims"));
                push_dir(home.join("Library").join("pnpm"));
                push_dir(home.join(".local").join("share").join("pnpm"));
                push_dir(home.join(".npm-global").join("bin"));
                push_dir(home.join(".cargo").join("bin"));
                push_dir(home.join(".local").join("bin"));

                // Include latest NVM node bin if installed
                let nvm_versions = home.join(".nvm").join("versions").join("node");
                if let Ok(entries) = fs::read_dir(&nvm_versions) {
                    let mut versions: Vec<PathBuf> = entries
                        .flatten()
                        .map(|e| e.path())
                        .filter(|p| p.join("bin").is_dir())
                        .collect();
                    versions.sort();
                    if let Some(latest) = versions.pop() {
                        push_dir(latest.join("bin"));
                    }
                }
            }

            for sys_dir in [
                "/opt/homebrew/bin",
                "/opt/homebrew/sbin",
                "/usr/local/bin",
                "/usr/local/sbin",
            ] {
                push_dir(PathBuf::from(sys_dir));
            }
        }

        #[cfg(windows)]
        {
            if let Some(home) = dirs::home_dir() {
                push_dir(home.join(".bun").join("bin"));
                push_dir(home.join(".cargo").join("bin"));
            }
        }

        if let Some(existing) = std::env::var_os("PATH") {
            for p in std::env::split_paths(&existing) {
                if !p.as_os_str().is_empty() && seen.insert(p.clone()) {
                    dirs_list.push(p);
                }
            }
        }

        #[cfg(not(windows))]
        {
            for fallback in ["/usr/bin", "/bin", "/usr/sbin", "/sbin"] {
                let p = PathBuf::from(fallback);
                if seen.insert(p.clone()) {
                    dirs_list.push(p);
                }
            }
        }

        std::env::join_paths(&dirs_list)
            .map(|os| os.to_string_lossy().into_owned())
            .unwrap_or_else(|_| std::env::var("PATH").unwrap_or_default())
    })
}

fn make_pwd_capture_file(tag: &str) -> PathBuf {
    let safe_tag: String = tag
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(24)
        .collect();
    let nanos = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("orion-term-pwd-{}-{}.txt", safe_tag, nanos))
}

fn wrap_command_with_pwd_capture(command: &str, pwd_file: &Path) -> String {
    #[cfg(not(windows))]
    {
        let escaped = pwd_file.to_string_lossy().replace('\'', "'\\''");
        format!(
            "{}\n__orion_ec=$?\npwd -P > '{}' 2>/dev/null || pwd > '{}' 2>/dev/null\nexit $__orion_ec",
            command, escaped, escaped
        )
    }

    #[cfg(windows)]
    {
        let escaped = pwd_file.to_string_lossy().replace('\'', "''");
        format!(
            "{}; $__ec = if ($null -eq $LASTEXITCODE) {{ 0 }} else {{ $LASTEXITCODE }}; (Get-Location).Path | Set-Content -NoNewline -Path '{}'; exit $__ec",
            command, escaped
        )
    }
}

fn read_and_remove_pwd_capture(pwd_file: &Path) -> Option<String> {
    let raw = fs::read_to_string(pwd_file).ok();
    let _ = fs::remove_file(pwd_file);
    let trimmed = raw?.trim().to_string();
    if !trimmed.is_empty() && Path::new(&trimmed).is_dir() {
        Some(trimmed)
    } else {
        None
    }
}

fn build_shell_command(command: &str, cwd: &Path) -> Command {
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = Command::new("zsh");
        c.args(["-lc", command]);
        c
    };

    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = {
        let mut c = Command::new("sh");
        c.args(["-c", command]);
        c
    };

    #[cfg(windows)]
    let mut cmd = {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-Command", command]);
        c.creation_flags(CREATE_NO_WINDOW);
        c
    };

    cmd.current_dir(cwd)
        .env("PATH", enriched_path_env())
        .env("TERM", "dumb")
        .env("FORCE_COLOR", "0");
    cmd
}

fn is_line_range_token(part: &str) -> bool {
    if part.is_empty() {
        return false;
    }
    let mut parts = part.splitn(2, '-');
    let start = parts.next().unwrap_or("");
    if start.is_empty() || !start.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    if let Some(end) = parts.next() {
        !end.is_empty() && end.chars().all(|c| c.is_ascii_digit())
    } else {
        true
    }
}

fn strip_file_line_range(raw: &str) -> &str {
    let without_hash = if let Some((prefix, frag)) = raw.rsplit_once('#') {
        let frag_no_l = frag.strip_prefix(['L', 'l']).unwrap_or(frag);
        let mut parts = frag_no_l.splitn(2, '-');
        let start = parts.next().unwrap_or("");
        let valid_hash = !prefix.is_empty()
            && !start.is_empty()
            && start.chars().all(|c| c.is_ascii_digit())
            && match parts.next() {
                Some(end) => {
                    let end_no_l = end.strip_prefix(['L', 'l']).unwrap_or(end);
                    !end_no_l.is_empty() && end_no_l.chars().all(|c| c.is_ascii_digit())
                }
                None => true,
            };
        if valid_hash {
            prefix
        } else {
            raw
        }
    } else {
        raw
    };

    if let Some((prefix, tail)) = without_hash.rsplit_once(':') {
        let is_drive_letter =
            prefix.len() == 1 && prefix.as_bytes()[0].is_ascii_alphabetic();
        if !prefix.is_empty()
            && !is_drive_letter
            && !tail.is_empty()
            && tail.split(',').all(is_line_range_token)
        {
            return prefix;
        }
    }

    without_hash
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.len() <= max_chars {
        return s.to_string();
    }
    s.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::{strip_file_line_range, WorkspaceManager};
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn strip_file_line_range_handles_colon_and_hash_suffixes() {
        assert_eq!(
            strip_file_line_range("../orion-studio/src/StudioApp.jsx:1-65"),
            "../orion-studio/src/StudioApp.jsx"
        );
        assert_eq!(
            strip_file_line_range("index.js:1-45,380-404"),
            "index.js"
        );
        assert_eq!(
            strip_file_line_range("/tmp/notes.md#L10-L20"),
            "/tmp/notes.md"
        );
        assert_eq!(
            strip_file_line_range("src/App.jsx"),
            "src/App.jsx"
        );
    }

    #[test]
    fn read_file_allows_outside_workspace_paths_and_line_ranges() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("orion-ws-test-{nanos}"));
        let ws = base.join("ws");
        let sibling = base.join("orion-studio");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&sibling).unwrap();
        let sibling_file = sibling.join("StudioApp.jsx");
        fs::write(&sibling_file, "export default function StudioApp() {}\n").unwrap();

        let mgr = WorkspaceManager::new();
        let root_str = ws.to_string_lossy().to_string();

        let rel_res = mgr.read_file(Some(&root_str), "../orion-studio/StudioApp.jsx");
        assert_eq!(rel_res["success"], true);
        assert!(rel_res["content"]
            .as_str()
            .unwrap()
            .contains("StudioApp"));

        let ranged_res = mgr.read_file(Some(&root_str), "../orion-studio/StudioApp.jsx:1-65");
        assert_eq!(ranged_res["success"], true);

        let abs_res = mgr.read_file(None, sibling_file.to_str().unwrap());
        assert_eq!(abs_res["success"], true);

        let _ = fs::remove_dir_all(&base);
    }
}
