use chrono::{DateTime, Utc};
use notify::{Event, EventKind, RecursiveMode, Watcher};
use parking_lot::{Mutex, RwLock};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, UNIX_EPOCH};
use tauri::Emitter;
use uuid::Uuid;
use walkdir::WalkDir;

const MAX_TOOL_RESULT_CHARS: usize = 12_000;
const MAX_TITLE_CHARS: usize = 60;
const MAX_PREVIEW_CHARS: usize = 140;
const MAX_CLI_SESSIONS: usize = 60;
const WATCHER_DEBOUNCE_MS: u64 = 300;

#[derive(Clone)]
struct CachedJsonlSession {
    mtime_ms: i64,
    file_size: u64,
    session: Option<Value>,
}

pub struct SessionStore {
    jsonl_cache: RwLock<HashMap<PathBuf, CachedJsonlSession>>,
    write_lock: Mutex<()>,
}

impl Default for SessionStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionStore {
    pub fn new() -> Self {
        Self {
            jsonl_cache: RwLock::new(HashMap::new()),
            write_lock: Mutex::new(()),
        }
    }

    pub fn list_sessions(&self, summary_only: bool) -> Value {
        let state = self.load_merged_state();
        let sessions = if summary_only {
            state
                .sessions
                .iter()
                .map(session_to_summary)
                .collect::<Vec<Value>>()
        } else {
            state.sessions
        };

        json!({
            "success": true,
            "activeSessionId": state.active_session_id,
            "updatedAt": state.updated_at,
            "sessions": sessions,
        })
    }

    pub fn get_session(&self, id: &str) -> Option<Value> {
        if id.trim().is_empty() {
            return None;
        }
        let state = self.load_merged_state();
        state
            .sessions
            .into_iter()
            .find(|s| s.get("id").and_then(Value::as_str) == Some(id))
    }

    pub fn create_session(&self, body: &Value) -> Value {
        let _guard = self.write_lock.lock();
        let mut stored = read_sessions_file();

        let now = Utc::now().to_rfc3339();
        let id = body
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("session-{}", Utc::now().timestamp_millis()));

        let title = body
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Percakapan Baru");

        let project_path = body
            .get("projectPath")
            .or_else(|| body.get("workspaceRoot"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        let project_name = body
            .get("projectName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                project_path
                    .as_deref()
                    .and_then(|p| Path::new(p).file_name())
                    .map(|n| n.to_string_lossy().into_owned())
            });

        let source = body
            .get("source")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("desktop");

        let new_session = json!({
            "id": id,
            "title": title,
            "createdAt": now,
            "updatedAt": now,
            "workspaceRoot": project_path,
            "projectPath": project_path,
            "projectName": project_name,
            "source": source,
            "cliSessionPath": Value::Null,
            "messages": [],
        });

        stored
            .sessions
            .retain(|s| s.get("id").and_then(Value::as_str) != Some(id.as_str()));
        stored.sessions.insert(0, new_session.clone());
        stored.active_session_id = Some(id.clone());
        stored.updated_at = Utc::now().timestamp_millis();

        if let Err(err) = write_sessions_file(&stored) {
            return json!({
                "success": false,
                "message": format!("Gagal menyimpan sesi baru: {}", err),
            });
        }

        json!({
            "success": true,
            "session": new_session,
            "activeSessionId": id,
            "message": "Sesi baru berhasil dibuat.",
        })
    }

    pub fn rename_session(&self, id: &str, title: &str) -> Value {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return json!({
                "success": false,
                "message": "Judul tidak boleh kosong.",
            });
        }

        let _guard = self.write_lock.lock();
        let mut stored = read_sessions_file();

        if let Some(session) = stored
            .sessions
            .iter_mut()
            .find(|s| s.get("id").and_then(Value::as_str) == Some(id))
        {
            if let Some(obj) = session.as_object_mut() {
                obj.insert("title".to_string(), Value::String(trimmed.to_string()));
                obj.insert("updatedAt".to_string(), Value::String(Utc::now().to_rfc3339()));
            }
            stored.updated_at = Utc::now().timestamp_millis();
            if let Err(err) = write_sessions_file(&stored) {
                return json!({
                    "success": false,
                    "message": format!("Gagal memperbarui judul sesi: {}", err),
                });
            }
            return json!({
                "success": true,
                "message": "Judul sesi berhasil diperbarui.",
            });
        }

        if id.starts_with("cli-") {
            if let Some(cli_path) = self.find_cli_session_path(id) {
                let record = json!({
                    "type": "title",
                    "title": trimmed,
                    "timestamp": Utc::now().to_rfc3339(),
                });
                if let Ok(mut file) = OpenOptions::new().append(true).open(&cli_path) {
                    if writeln!(file, "{}", record).is_ok() {
                        self.jsonl_cache.write().remove(&cli_path);
                        return json!({
                            "success": true,
                            "message": "Judul sesi berhasil diperbarui.",
                        });
                    }
                }
            }
        }

        json!({
            "success": false,
            "message": "Sesi tidak ditemukan.",
        })
    }

    pub fn delete_session(&self, id: &str) -> Value {
        let _guard = self.write_lock.lock();

        if id.starts_with("cli-") {
            if let Some(cli_path) = self.find_cli_session_path(id) {
                let _ = fs::remove_file(&cli_path);
                self.jsonl_cache.write().remove(&cli_path);
            }
        }

        let mut stored = read_sessions_file();
        stored
            .sessions
            .retain(|s| s.get("id").and_then(Value::as_str) != Some(id));

        let cli_sessions = self.load_cli_sessions(MAX_CLI_SESSIONS);
        let mut merged = merge_sessions(&stored.sessions, &cli_sessions);

        let next_active_id = if merged.is_empty() {
            let fresh = create_default_session("Percakapan Perdana");
            let fresh_id = fresh
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            stored.sessions.push(fresh.clone());
            merged.push(fresh);
            Some(fresh_id)
        } else if stored.active_session_id.as_deref() == Some(id)
            || stored.active_session_id.is_none()
            || !merged.iter().any(|s| {
                s.get("id").and_then(Value::as_str) == stored.active_session_id.as_deref()
            })
        {
            merged
                .first()
                .and_then(|s| s.get("id").and_then(Value::as_str))
                .map(ToOwned::to_owned)
        } else {
            stored.active_session_id.clone()
        };

        stored.active_session_id = next_active_id.clone();
        stored.updated_at = Utc::now().timestamp_millis();

        if let Err(err) = write_sessions_file(&stored) {
            return json!({
                "success": false,
                "message": format!("Gagal menghapus sesi: {}", err),
            });
        }

        json!({
            "success": true,
            "activeSessionId": next_active_id,
            "message": "Sesi berhasil dihapus.",
        })
    }

    pub fn set_active_session(&self, id: &str) -> Value {
        if id.trim().is_empty() {
            return json!({
                "success": false,
                "message": "sessionId wajib diisi.",
            });
        }

        let _guard = self.write_lock.lock();
        let mut stored = read_sessions_file();
        let cli_sessions = self.load_cli_sessions(MAX_CLI_SESSIONS);
        let merged = merge_sessions(&stored.sessions, &cli_sessions);

        let exists = merged
            .iter()
            .any(|s| s.get("id").and_then(Value::as_str) == Some(id));
        if !exists {
            return json!({
                "success": false,
                "message": "Sesi tidak ditemukan.",
            });
        }

        let now_ms = Utc::now().timestamp_millis();
        stored.active_session_id = Some(id.to_string());
        stored.updated_at = now_ms;

        if let Err(err) = write_sessions_file(&stored) {
            return json!({
                "success": false,
                "message": format!("Gagal mengatur sesi aktif: {}", err),
            });
        }

        json!({
            "success": true,
            "activeSessionId": id,
            "updatedAt": now_ms,
        })
    }

    pub fn clear_messages(&self, id: &str) -> Value {
        let _guard = self.write_lock.lock();
        let mut stored = read_sessions_file();

        if let Some(session) = stored
            .sessions
            .iter_mut()
            .find(|s| s.get("id").and_then(Value::as_str) == Some(id))
        {
            if let Some(obj) = session.as_object_mut() {
                obj.insert("messages".to_string(), Value::Array(Vec::new()));
                obj.insert("updatedAt".to_string(), Value::String(Utc::now().to_rfc3339()));
            }
            stored.updated_at = Utc::now().timestamp_millis();
            if let Err(err) = write_sessions_file(&stored) {
                return json!({
                    "success": false,
                    "message": format!("Gagal membersihkan pesan sesi: {}", err),
                });
            }
            return json!({
                "success": true,
                "message": "Pesan dalam sesi berhasil dibersihkan.",
            });
        }

        let cli_sessions = self.load_cli_sessions(MAX_CLI_SESSIONS);
        if cli_sessions
            .iter()
            .any(|s| s.get("id").and_then(Value::as_str) == Some(id))
        {
            return json!({
                "success": true,
                "message": "Pesan dalam sesi berhasil dibersihkan.",
            });
        }

        json!({
            "success": false,
            "message": "Sesi tidak ditemukan.",
        })
    }

    pub fn append_message(&self, id: &str, msg: Value) -> Value {
        let _guard = self.write_lock.lock();
        let mut stored = read_sessions_file();

        let raw_msg = msg
            .get("message")
            .filter(|v| v.is_object())
            .cloned()
            .unwrap_or(msg);

        let now = Utc::now().to_rfc3339();
        let role = raw_msg
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("user")
            .to_string();
        let content = raw_msg
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let msg_id = raw_msg
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("msg-{}", Uuid::new_v4()));
        let timestamp = raw_msg
            .get("timestamp")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&now)
            .to_string();

        let mut msg_obj = Map::new();
        msg_obj.insert("id".to_string(), Value::String(msg_id));
        msg_obj.insert("role".to_string(), Value::String(role.clone()));
        msg_obj.insert("content".to_string(), Value::String(content.clone()));
        msg_obj.insert("timestamp".to_string(), Value::String(timestamp));

        for opt_key in ["model", "thinking", "toolCalls", "timeline", "attachments"] {
            if let Some(val) = raw_msg.get(opt_key) {
                if !val.is_null() {
                    msg_obj.insert(opt_key.to_string(), val.clone());
                }
            }
        }
        let msg_value = Value::Object(msg_obj);

        let existing_idx = stored
            .sessions
            .iter()
            .position(|s| s.get("id").and_then(Value::as_str) == Some(id));

        let mut session = if let Some(idx) = existing_idx {
            stored.sessions.remove(idx)
        } else {
            let mut created = create_default_session("Percakapan Baru");
            if let Some(obj) = created.as_object_mut() {
                obj.insert("id".to_string(), Value::String(id.to_string()));
            }
            created
        };

        if let Some(obj) = session.as_object_mut() {
            let current_title = obj.get("title").and_then(Value::as_str).unwrap_or("");
            let is_generic = current_title.is_empty()
                || current_title == "Percakapan Baru"
                || current_title == "Percakapan Perdana"
                || current_title == "Sesi Terminal";

            if is_generic && role == "user" && !content.trim().is_empty() {
                obj.insert(
                    "title".to_string(),
                    Value::String(truncate_title(&content, MAX_TITLE_CHARS)),
                );
            }

            let messages = obj
                .entry("messages".to_string())
                .or_insert_with(|| Value::Array(Vec::new()));
            if let Some(arr) = messages.as_array_mut() {
                arr.push(msg_value.clone());
            } else {
                *messages = Value::Array(vec![msg_value.clone()]);
            }

            obj.insert("updatedAt".to_string(), Value::String(now));
        }

        stored.sessions.insert(0, session.clone());
        stored.active_session_id = Some(id.to_string());
        stored.updated_at = Utc::now().timestamp_millis();

        if let Err(err) = write_sessions_file(&stored) {
            return json!({
                "success": false,
                "message": format!("Gagal menambahkan pesan ke sesi: {}", err),
            });
        }

        json!({
            "success": true,
            "session": session,
            "message": msg_value,
        })
    }

    pub fn sync_sessions(&self, body: &Value) -> Value {
        let _guard = self.write_lock.lock();
        let existing = read_sessions_file();
        let incoming_sessions = body
            .get("sessions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let incoming_active = body
            .get("activeSessionId")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);

        let cli_sessions = self.load_cli_sessions(MAX_CLI_SESSIONS);

        let non_cli_sessions: Vec<Value> = if incoming_sessions.is_empty() {
            existing.sessions
        } else {
            incoming_sessions
                .into_iter()
                .filter(|s| !is_cli_session(s))
                .collect()
        };

        let mut merged = merge_sessions(&non_cli_sessions, &cli_sessions);
        let mut stored_sessions = non_cli_sessions;

        if merged.is_empty() {
            let fresh = create_default_session("Percakapan Perdana");
            stored_sessions.push(fresh.clone());
            merged.push(fresh);
        }

        let final_active_id = incoming_active
            .filter(|aid| {
                merged
                    .iter()
                    .any(|s| s.get("id").and_then(Value::as_str) == Some(aid.as_str()))
            })
            .or_else(|| {
                existing.active_session_id.filter(|aid| {
                    merged
                        .iter()
                        .any(|s| s.get("id").and_then(Value::as_str) == Some(aid.as_str()))
                })
            })
            .or_else(|| {
                merged
                    .first()
                    .and_then(|s| s.get("id").and_then(Value::as_str))
                    .map(ToOwned::to_owned)
            });

        let now_ms = Utc::now().timestamp_millis();
        let to_store = StoredSessions {
            active_session_id: final_active_id.clone(),
            updated_at: now_ms,
            sessions: stored_sessions,
        };

        if let Err(err) = write_sessions_file(&to_store) {
            return json!({
                "success": false,
                "message": format!("Gagal menyinkronkan sesi: {}", err),
            });
        }

        json!({
            "success": true,
            "sessions": merged,
            "activeSessionId": final_active_id,
            "updatedAt": now_ms,
            "message": "Sesi berhasil disinkronkan.",
        })
    }

    fn load_merged_state(&self) -> StoredSessions {
        let mut stored = read_sessions_file();
        let cli_sessions = self.load_cli_sessions(MAX_CLI_SESSIONS);
        let mut merged = merge_sessions(&stored.sessions, &cli_sessions);

        if merged.is_empty() {
            let _guard = self.write_lock.lock();
            let default_session = create_default_session("Percakapan Perdana");
            let default_id = default_session
                .get("id")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            stored.sessions = vec![default_session.clone()];
            stored.active_session_id = default_id.clone();
            stored.updated_at = Utc::now().timestamp_millis();
            let _ = write_sessions_file(&stored);
            merged.push(default_session);
            return StoredSessions {
                active_session_id: default_id,
                updated_at: stored.updated_at,
                sessions: merged,
            };
        }

        let active_id = stored
            .active_session_id
            .filter(|aid| {
                merged
                    .iter()
                    .any(|s| s.get("id").and_then(Value::as_str) == Some(aid.as_str()))
            })
            .or_else(|| {
                merged
                    .first()
                    .and_then(|s| s.get("id").and_then(Value::as_str))
                    .map(ToOwned::to_owned)
            });

        StoredSessions {
            active_session_id: active_id,
            updated_at: stored.updated_at,
            sessions: merged,
        }
    }

    fn load_cli_sessions(&self, limit: usize) -> Vec<Value> {
        let Some(cli_dir) = cli_sessions_dir() else {
            return Vec::new();
        };
        if !cli_dir.exists() {
            return Vec::new();
        }

        let mut files: Vec<(PathBuf, i64, u64)> = Vec::new();
        let mut active_paths: HashSet<PathBuf> = HashSet::new();

        for entry in WalkDir::new(&cli_dir)
            .max_depth(2)
            .into_iter()
            .filter_entry(|e| {
                e.depth() == 0 || !e.file_name().to_string_lossy().starts_with('.')
            })
            .flatten()
        {
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            if let Ok(meta) = entry.metadata() {
                let mtime_ms = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                let size = meta.len();
                let owned = path.to_path_buf();
                active_paths.insert(owned.clone());
                files.push((owned, mtime_ms, size));
            }
        }

        // Prune deleted files from cache
        {
            let mut cache = self.jsonl_cache.write();
            cache.retain(|k, _| active_paths.contains(k));
        }

        // Most recently modified first
        files.sort_by(|a, b| b.1.cmp(&a.1));

        let scan_limit = (limit * 3).max(120);
        let mut parsed: Vec<Value> = Vec::new();

        for (path, mtime_ms, file_size) in files.into_iter().take(scan_limit) {
            if let Some(session) = self.get_or_parse_jsonl(&path, mtime_ms, file_size) {
                parsed.push(session);
            }
        }

        let superseded: HashSet<String> = parsed
            .iter()
            .filter_map(|s| s.get("continuationOf").and_then(Value::as_str))
            .map(ToOwned::to_owned)
            .collect();

        parsed
            .into_iter()
            .filter(|s| {
                let cli_id = s.get("cliSessionId").and_then(Value::as_str).unwrap_or("");
                !superseded.contains(cli_id)
            })
            .take(limit)
            .collect()
    }

    fn get_or_parse_jsonl(&self, path: &Path, mtime_ms: i64, file_size: u64) -> Option<Value> {
        {
            let cache = self.jsonl_cache.read();
            if let Some(entry) = cache.get(path) {
                if entry.mtime_ms == mtime_ms && entry.file_size == file_size {
                    return entry.session.clone();
                }
            }
        }

        let session = parse_cli_session_file(path, mtime_ms);
        self.jsonl_cache.write().insert(
            path.to_path_buf(),
            CachedJsonlSession {
                mtime_ms,
                file_size,
                session: session.clone(),
            },
        );
        session
    }

    fn find_cli_session_path(&self, session_id: &str) -> Option<PathBuf> {
        let raw_id = session_id.strip_prefix("cli-").unwrap_or(session_id);
        if raw_id.is_empty() {
            return None;
        }

        // Check cache first
        {
            let cache = self.jsonl_cache.read();
            for (path, entry) in cache.iter() {
                if let Some(sess) = &entry.session {
                    if sess.get("id").and_then(Value::as_str) == Some(session_id)
                        || sess.get("cliSessionId").and_then(Value::as_str) == Some(raw_id)
                    {
                        return Some(path.clone());
                    }
                }
            }
        }

        // Fallback to scanning disk
        let cli_dir = cli_sessions_dir()?;
        if !cli_dir.exists() {
            return None;
        }
        for entry in WalkDir::new(&cli_dir)
            .max_depth(2)
            .into_iter()
            .filter_entry(|e| {
                e.depth() == 0 || !e.file_name().to_string_lossy().starts_with('.')
            })
            .flatten()
        {
            if !entry.file_type().is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy();
            if name.ends_with(".jsonl") && name.contains(raw_id) {
                return Some(entry.path().to_path_buf());
            }
        }
        None
    }
}

pub fn start_session_watcher(app: tauri::AppHandle) {
    let _ = thread::Builder::new()
        .name("orion-session-watcher".to_string())
        .spawn(move || {
            let (tx, rx) = mpsc::channel::<()>();

            let mut watcher = match notify::recommended_watcher(move |res: notify::Result<Event>| {
                if let Ok(event) = res {
                    if is_relevant_fs_event(&event) {
                        let _ = tx.send(());
                    }
                }
            }) {
                Ok(w) => w,
                Err(_) => return,
            };

            let mut watching_any = false;

            if let Some(cli_dir) = cli_sessions_dir() {
                if cli_dir.exists() && watcher.watch(&cli_dir, RecursiveMode::Recursive).is_ok() {
                    watching_any = true;
                }
            }

            if let Some(orion_dir) = orion_config_dir() {
                if orion_dir.exists()
                    && watcher.watch(&orion_dir, RecursiveMode::NonRecursive).is_ok()
                {
                    watching_any = true;
                }
            }

            if !watching_any {
                return;
            }

            let debounce = Duration::from_millis(WATCHER_DEBOUNCE_MS);
            while rx.recv().is_ok() {
                // Coalesce burst events until 300ms of quiet
                loop {
                    match rx.recv_timeout(debounce) {
                        Ok(()) => continue,
                        Err(mpsc::RecvTimeoutError::Timeout) => break,
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    }
                }

                let _ = app.emit(
                    "orion:sessions_updated",
                    json!({
                        "type": "sessions_updated",
                        "ts": Utc::now().timestamp_millis(),
                    }),
                );
            }

            drop(watcher);
        });
}

fn is_relevant_fs_event(event: &Event) -> bool {
    let is_mutation = matches!(
        event.kind,
        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
    );
    if !is_mutation {
        return false;
    }

    if event.paths.is_empty() {
        return true;
    }

    event.paths.iter().any(|p| {
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default();
        name == "sessions.json" || name.ends_with(".jsonl")
    })
}

struct StoredSessions {
    active_session_id: Option<String>,
    updated_at: i64,
    sessions: Vec<Value>,
}

fn orion_config_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".orion"))
}

fn sessions_json_path() -> Option<PathBuf> {
    orion_config_dir().map(|d| d.join("sessions.json"))
}

fn cli_sessions_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".orion-cli").join("agent").join("sessions"))
}

fn read_sessions_file() -> StoredSessions {
    let now_ms = Utc::now().timestamp_millis();
    let Some(path) = sessions_json_path() else {
        return StoredSessions {
            active_session_id: None,
            updated_at: now_ms,
            sessions: Vec::new(),
        };
    };

    if !path.exists() {
        return StoredSessions {
            active_session_id: None,
            updated_at: now_ms,
            sessions: Vec::new(),
        };
    }

    let raw = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(_) => {
            return StoredSessions {
                active_session_id: None,
                updated_at: now_ms,
                sessions: Vec::new(),
            };
        }
    };

    let parsed: Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(_) => {
            return StoredSessions {
                active_session_id: None,
                updated_at: now_ms,
                sessions: Vec::new(),
            };
        }
    };

    let active_session_id = parsed
        .get("activeSessionId")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let updated_at = parsed
        .get("updatedAt")
        .and_then(Value::as_i64)
        .unwrap_or(now_ms);
    let sessions = parsed
        .get("sessions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    StoredSessions {
        active_session_id,
        updated_at,
        sessions,
    }
}

fn write_sessions_file(data: &StoredSessions) -> std::io::Result<()> {
    let Some(dir) = orion_config_dir() else {
        return Ok(());
    };
    if !dir.exists() {
        fs::create_dir_all(&dir)?;
    }

    let path = dir.join("sessions.json");
    let non_cli: Vec<&Value> = data
        .sessions
        .iter()
        .filter(|s| !is_cli_session(s))
        .collect();

    let payload = json!({
        "activeSessionId": data.active_session_id,
        "updatedAt": data.updated_at,
        "sessions": non_cli,
    });

    let serialized = serde_json::to_string_pretty(&payload)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;

    let tmp_path = dir.join(format!("sessions.json.tmp.{}", Uuid::new_v4()));
    match fs::write(&tmp_path, &serialized).and_then(|_| fs::rename(&tmp_path, &path)) {
        Ok(()) => Ok(()),
        Err(_) => {
            let _ = fs::remove_file(&tmp_path);
            fs::write(&path, serialized)
        }
    }
}

fn is_cli_session(session: &Value) -> bool {
    let source_cli = session.get("source").and_then(Value::as_str) == Some("cli");
    let id_cli = session
        .get("id")
        .and_then(Value::as_str)
        .map(|id| id.starts_with("cli-"))
        .unwrap_or(false);
    source_cli || id_cli
}

fn create_default_session(title: &str) -> Value {
    let now = Utc::now().to_rfc3339();
    json!({
        "id": format!("session-{}", Utc::now().timestamp_millis()),
        "title": title,
        "createdAt": now,
        "updatedAt": now,
        "workspaceRoot": Value::Null,
        "projectPath": Value::Null,
        "projectName": Value::Null,
        "source": "desktop",
        "cliSessionPath": Value::Null,
        "messages": [],
    })
}

fn merge_sessions(stored_sessions: &[Value], cli_sessions: &[Value]) -> Vec<Value> {
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut merged: Vec<Value> = Vec::with_capacity(stored_sessions.len() + cli_sessions.len());

    // CLI sessions are authoritative for `cli-*` IDs
    for s in cli_sessions {
        if let Some(id) = s.get("id").and_then(Value::as_str) {
            if seen_ids.insert(id.to_string()) {
                merged.push(s.clone());
            }
        }
    }

    for s in stored_sessions {
        if is_cli_session(s) {
            continue;
        }
        if let Some(id) = s.get("id").and_then(Value::as_str) {
            if seen_ids.insert(id.to_string()) {
                merged.push(s.clone());
            }
        }
    }

    merged.sort_by(|a, b| session_sort_ts(b).cmp(&session_sort_ts(a)));
    merged
}

fn session_sort_ts(session: &Value) -> i64 {
    let raw = session
        .get("updatedAt")
        .or_else(|| session.get("createdAt"));
    match raw {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        Some(Value::String(s)) => DateTime::parse_from_rfc3339(s)
            .map(|dt| dt.timestamp_millis())
            .unwrap_or(0),
        _ => 0,
    }
}

fn session_to_summary(session: &Value) -> Value {
    let msgs = session
        .get("messages")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let last_preview_raw = msgs
        .last()
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let collapsed = collapse_whitespace(last_preview_raw);
    let last_message_preview = truncate_with_suffix(&collapsed, MAX_PREVIEW_CHARS, "…");

    let workspace_root = session
        .get("workspaceRoot")
        .filter(|v| !v.is_null())
        .or_else(|| session.get("projectPath").filter(|v| !v.is_null()))
        .cloned()
        .unwrap_or(Value::Null);
    let project_path = session
        .get("projectPath")
        .filter(|v| !v.is_null())
        .or_else(|| session.get("workspaceRoot").filter(|v| !v.is_null()))
        .cloned()
        .unwrap_or(Value::Null);
    let project_name = session
        .get("projectName")
        .cloned()
        .unwrap_or(Value::Null);
    let cli_session_path = session
        .get("cliSessionPath")
        .filter(|v| !v.is_null())
        .or_else(|| session.get("cliSessionFile").filter(|v| !v.is_null()))
        .cloned()
        .unwrap_or(Value::Null);

    json!({
        "id": session.get("id").cloned().unwrap_or(Value::Null),
        "title": session.get("title").cloned().unwrap_or_else(|| Value::String("Percakapan Baru".to_string())),
        "createdAt": session.get("createdAt").cloned().unwrap_or(Value::Null),
        "updatedAt": session.get("updatedAt").cloned().unwrap_or(Value::Null),
        "workspaceRoot": workspace_root,
        "projectPath": project_path,
        "projectName": project_name,
        "source": session.get("source").and_then(Value::as_str).unwrap_or("desktop"),
        "cliSessionPath": cli_session_path,
        "messageCount": msgs.len(),
        "lastMessagePreview": last_message_preview,
    })
}

fn parse_cli_session_file(path: &Path, mtime_ms: i64) -> Option<Value> {
    let raw = fs::read_to_string(path).ok()?;
    let mtime_iso = DateTime::<Utc>::from_timestamp_millis(mtime_ms)
        .unwrap_or_else(Utc::now)
        .to_rfc3339();

    let mut header_id: Option<String> = None;
    let mut continuation_of: Option<String> = None;
    let mut cwd: Option<String> = None;
    let mut created_at: Option<String> = None;
    let mut explicit_title = String::new();
    let mut last_model: Option<String> = None;
    let mut messages: Vec<Value> = Vec::new();

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(rec) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };

        let rec_type = rec.get("type").and_then(Value::as_str).unwrap_or("");
        match rec_type {
            "title" => {
                if let Some(t) = rec.get("title").and_then(Value::as_str) {
                    let t = t.trim();
                    if !t.is_empty() {
                        explicit_title = t.to_string();
                    }
                }
            }
            "session" => {
                if let Some(id) = rec.get("id").and_then(Value::as_str) {
                    if !id.is_empty() {
                        header_id = Some(id.to_string());
                    }
                }
                if let Some(cont) = rec.get("continuationOf").and_then(Value::as_str) {
                    if !cont.is_empty() {
                        continuation_of = Some(cont.to_string());
                    }
                }
                if let Some(c) = rec.get("cwd").and_then(Value::as_str) {
                    if !c.is_empty() {
                        cwd = Some(c.to_string());
                    }
                }
                if let Some(ts) = rec.get("timestamp").and_then(Value::as_str) {
                    if !ts.is_empty() {
                        created_at = Some(ts.to_string());
                    }
                }
                if explicit_title.is_empty() {
                    if let Some(name) = rec
                        .get("name")
                        .or_else(|| rec.get("title"))
                        .and_then(Value::as_str)
                    {
                        let n = name.trim();
                        if !n.is_empty() {
                            explicit_title = n.to_string();
                        }
                    }
                }
            }
            "model_change" => {
                if let Some(m) = rec.get("model").and_then(Value::as_str) {
                    if !m.is_empty() {
                        last_model = Some(m.to_string());
                    }
                }
            }
            "message" => {
                let Some(msg) = rec.get("message") else {
                    continue;
                };
                let role = msg.get("role").and_then(Value::as_str).unwrap_or("");

                if role == "toolResult" {
                    attach_tool_result(&mut messages, msg);
                    continue;
                }

                if role != "user" && role != "assistant" {
                    continue;
                }

                let mut text = String::new();
                let mut thinking = String::new();
                let mut tool_calls: Vec<Value> = Vec::new();

                match msg.get("content") {
                    Some(Value::String(s)) => {
                        text.push_str(s);
                    }
                    Some(Value::Array(blocks)) => {
                        for block in blocks {
                            let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
                            match btype {
                                "text" => {
                                    if let Some(t) = block.get("text").and_then(Value::as_str) {
                                        if !text.is_empty() {
                                            text.push('\n');
                                        }
                                        text.push_str(t);
                                    }
                                }
                                "thinking" => {
                                    if let Some(th) = block.get("thinking").and_then(Value::as_str)
                                    {
                                        if !thinking.is_empty() {
                                            thinking.push('\n');
                                        }
                                        thinking.push_str(th);
                                    }
                                }
                                "toolCall" => {
                                    let tc_id = block
                                        .get("id")
                                        .and_then(Value::as_str)
                                        .map(ToOwned::to_owned)
                                        .unwrap_or_else(|| {
                                            format!("tc-{}-{}", messages.len(), tool_calls.len())
                                        });
                                    let tool_name = block
                                        .get("name")
                                        .and_then(Value::as_str)
                                        .unwrap_or("tool");
                                    let args = block
                                        .get("arguments")
                                        .cloned()
                                        .unwrap_or_else(|| json!({}));

                                    tool_calls.push(json!({
                                        "id": tc_id,
                                        "tool": tool_name,
                                        "args": args,
                                        "status": "completed",
                                    }));
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }

                if role == "user" && text.starts_with("[ORION MODE:") {
                    if let Some(idx) = text.find("\nUser request:\n") {
                        text = text[idx + "\nUser request:\n".len()..].to_string();
                    }
                }

                if text.trim().is_empty() && thinking.trim().is_empty() && tool_calls.is_empty() {
                    continue;
                }

                let rec_id = rec
                    .get("id")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                let msg_ts = rec
                    .get("timestamp")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .or_else(|| created_at.clone())
                    .unwrap_or_else(|| mtime_iso.clone());
                let msg_model = msg
                    .get("model")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .or_else(|| last_model.clone());

                let mut timeline: Vec<Value> = Vec::new();
                if !thinking.trim().is_empty() {
                    let thought_id = format!(
                        "thought-{}",
                        rec_id
                            .as_deref()
                            .unwrap_or(&messages.len().to_string())
                    );
                    timeline.push(json!({
                        "kind": "thought",
                        "id": thought_id,
                        "step": 1,
                        "thought": thinking,
                        "isStreaming": false,
                    }));
                }
                for tc in &tool_calls {
                    timeline.push(json!({
                        "kind": "tool",
                        "id": tc.get("id").cloned().unwrap_or(Value::Null),
                        "toolCall": tc,
                    }));
                }

                let should_merge_prev = role == "assistant"
                    && messages
                        .last()
                        .and_then(|m| m.get("role"))
                        .and_then(Value::as_str)
                        == Some("assistant");

                if should_merge_prev {
                    if let Some(prev) = messages.last_mut().and_then(Value::as_object_mut) {
                        if !timeline.is_empty() {
                            let prev_tl = prev
                                .entry("timeline".to_string())
                                .or_insert_with(|| Value::Array(Vec::new()));
                            if let Some(arr) = prev_tl.as_array_mut() {
                                arr.extend(timeline);
                            }
                        }
                        if !tool_calls.is_empty() {
                            let prev_tc = prev
                                .entry("toolCalls".to_string())
                                .or_insert_with(|| Value::Array(Vec::new()));
                            if let Some(arr) = prev_tc.as_array_mut() {
                                arr.extend(tool_calls);
                            }
                        }
                        if !thinking.trim().is_empty() {
                            let existing_th = prev
                                .get("thinking")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            let merged_th = if existing_th.trim().is_empty() {
                                thinking
                            } else {
                                format!("{}\n\n{}", existing_th, thinking)
                            };
                            prev.insert("thinking".to_string(), Value::String(merged_th));
                        }
                        if !text.trim().is_empty() {
                            let existing_text = prev
                                .get("content")
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            let merged_text = if existing_text.trim().is_empty() {
                                text
                            } else {
                                format!("{}\n\n{}", existing_text, text)
                            };
                            prev.insert("content".to_string(), Value::String(merged_text));
                        }
                        if let Some(m) = msg_model {
                            prev.insert("model".to_string(), Value::String(m));
                        }
                        if let Some(ts) = rec.get("timestamp").and_then(Value::as_str) {
                            prev.insert("timestamp".to_string(), Value::String(ts.to_string()));
                        }
                    }
                } else {
                    let mut entry = Map::new();
                    entry.insert(
                        "id".to_string(),
                        Value::String(
                            rec_id.unwrap_or_else(|| format!("cli-msg-{}", messages.len())),
                        ),
                    );
                    entry.insert("role".to_string(), Value::String(role.to_string()));
                    entry.insert("content".to_string(), Value::String(text));
                    entry.insert("timestamp".to_string(), Value::String(msg_ts));

                    if !thinking.trim().is_empty() {
                        entry.insert("thinking".to_string(), Value::String(thinking));
                    }
                    if let Some(m) = msg_model {
                        entry.insert("model".to_string(), Value::String(m));
                    }
                    if !tool_calls.is_empty() {
                        entry.insert("toolCalls".to_string(), Value::Array(tool_calls));
                    }
                    if !timeline.is_empty() {
                        entry.insert("timeline".to_string(), Value::Array(timeline));
                    }
                    messages.push(Value::Object(entry));
                }
            }
            _ => {}
        }
    }

    if messages.is_empty() {
        return None;
    }

    let fallback_id = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .map(|stem| stem.rsplit('_').next().unwrap_or(&stem).to_string())
        .unwrap_or_else(|| Uuid::new_v4().to_string());

    let session_id = header_id.unwrap_or(fallback_id);

    let first_user = messages
        .iter()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .unwrap_or("");

    let stripped_explicit = strip_pua_prefix(&explicit_title);
    let title = if !stripped_explicit.is_empty() {
        stripped_explicit
    } else if !first_user.trim().is_empty() {
        truncate_title(first_user, MAX_TITLE_CHARS)
    } else {
        "Sesi Orion CLI".to_string()
    };

    let project_name = cwd
        .as_deref()
        .and_then(|p| Path::new(p).file_name())
        .map(|n| n.to_string_lossy().into_owned());
    let file_path_str = path.to_string_lossy().into_owned();

    Some(json!({
        "id": format!("cli-{}", session_id),
        "cliSessionId": session_id,
        "cliSessionFile": file_path_str,
        "cliSessionPath": file_path_str,
        "continuationOf": continuation_of,
        "source": "cli",
        "title": title,
        "createdAt": created_at.unwrap_or_else(|| mtime_iso.clone()),
        "updatedAt": mtime_iso,
        "workspaceRoot": cwd,
        "projectPath": cwd,
        "projectName": project_name,
        "messages": messages,
    }))
}

fn attach_tool_result(messages: &mut [Value], msg: &Value) {
    let Some(last_msg) = messages.last_mut().and_then(Value::as_object_mut) else {
        return;
    };
    if last_msg.get("role").and_then(Value::as_str) != Some("assistant") {
        return;
    }

    let tc_id = msg
        .get("toolCallId")
        .or_else(|| msg.get("tool_call_id"))
        .and_then(Value::as_str);

    let raw_result = match msg.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|b| {
                if b.get("type").and_then(Value::as_str) == Some("text") {
                    b.get("text").and_then(Value::as_str)
                } else {
                    None
                }
            })
            .collect::<Vec<&str>>()
            .join("\n"),
        _ => String::new(),
    };
    let result_text = cap_tool_text(&raw_result);
    let is_err = msg.get("isError").and_then(Value::as_bool).unwrap_or(false);
    let details = msg.get("details").and_then(Value::as_object);

    let updated_tc: Option<(String, Value)> = {
        let Some(tool_calls) = last_msg.get_mut("toolCalls").and_then(Value::as_array_mut) else {
            return;
        };
        let match_tc = if let Some(target_id) = tc_id {
            tool_calls
                .iter_mut()
                .find(|t| t.get("id").and_then(Value::as_str) == Some(target_id))
        } else {
            tool_calls.last_mut()
        };

        let Some(tc_val) = match_tc else {
            return;
        };

        let Some(tc_obj) = tc_val.as_object_mut() else {
            return;
        };

        let lower_tool = tc_obj
            .get("tool")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase();
        tc_obj.insert(
            "status".to_string(),
            Value::String(if is_err { "error" } else { "completed" }.to_string()),
        );

        let result_obj = if is_err {
            let err_msg = if result_text.is_empty() {
                "Tool execution failed.".to_string()
            } else {
                result_text
            };
            json!({ "error": err_msg })
        } else if lower_tool == "bash" || lower_tool == "run_command" {
            json!({ "stdout": result_text })
        } else {
            let path_val = tc_obj
                .get("args")
                .and_then(|a| a.get("path").or_else(|| a.get("file_path")))
                .or_else(|| details.and_then(|d| d.get("path")))
                .cloned();
            let mut m = Map::new();
            if let Some(p) = path_val {
                if !p.is_null() {
                    m.insert("path".to_string(), p);
                }
            }
            m.insert("content".to_string(), Value::String(result_text));
            Value::Object(m)
        };

        tc_obj.insert("result".to_string(), result_obj);
        let matched_id = tc_obj
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        Some((matched_id, Value::Object(tc_obj.clone())))
    };

    if let Some((matched_id, tc_clone)) = updated_tc {
        if let Some(timeline) = last_msg.get_mut("timeline").and_then(Value::as_array_mut) {
            if let Some(tl_item) = timeline.iter_mut().find(|it| {
                it.get("kind").and_then(Value::as_str) == Some("tool")
                    && it.get("id").and_then(Value::as_str) == Some(matched_id.as_str())
            }) {
                if let Some(tl_obj) = tl_item.as_object_mut() {
                    tl_obj.insert("toolCall".to_string(), tc_clone);
                }
            }
        }
    }
}

fn cap_tool_text(s: &str) -> String {
    if s.chars().count() <= MAX_TOOL_RESULT_CHARS {
        return s.to_string();
    }
    let truncated: String = s.chars().take(MAX_TOOL_RESULT_CHARS).collect();
    format!("{}\n... [truncated]", truncated)
}

fn collapse_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<&str>>().join(" ")
}

fn truncate_title(s: &str, max_chars: usize) -> String {
    let clean = collapse_whitespace(s);
    truncate_with_suffix(&clean, max_chars, "...")
}

fn truncate_with_suffix(s: &str, max_chars: usize, suffix: &str) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let prefix: String = s.chars().take(max_chars).collect();
    format!("{}{}", prefix, suffix)
}

fn strip_pua_prefix(s: &str) -> String {
    let stripped = s.trim_start_matches(|c: char| {
        ('\u{E000}'..='\u{F8FF}').contains(&c)
            || ('\u{F0000}'..='\u{FFFFD}').contains(&c)
            || c.is_whitespace()
    });
    stripped.trim().to_string()
}
