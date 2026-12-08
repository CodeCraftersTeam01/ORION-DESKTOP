mod config_store;
mod engine_setup;
mod rpc_engine;
mod sessions;
mod updater;
mod workspace;

use std::collections::HashMap;
use serde_json::{json, Value};
use tauri::{AppHandle, Manager, RunEvent, State};

use config_store::ConfigStore;
use engine_setup::EngineSetupManager;
use rpc_engine::RpcEngineManager;
use sessions::SessionStore;
use updater::UpdateManager;
use workspace::WorkspaceManager;

pub struct AppState {
    pub rpc: RpcEngineManager,
    pub sessions: SessionStore,
    pub workspace: WorkspaceManager,
    pub config: ConfigStore,
    pub updater: UpdateManager,
    pub engine_setup: EngineSetupManager,
}

impl AppState {
    pub fn new() -> Self {
        Self {
            rpc: RpcEngineManager::new(),
            sessions: SessionStore::new(),
            workspace: WorkspaceManager::new(),
            config: ConfigStore::new(),
            updater: UpdateManager::new(),
            engine_setup: EngineSetupManager::new(),
        }
    }
}

fn str_from_body(body: &Value, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(s) = body.get(*k).and_then(|v| v.as_str()) {
            if !s.is_empty() {
                return Some(s.to_string());
            }
        }
    }
    None
}

fn str_from_query_or_body(query: &HashMap<String, String>, body: &Value, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(v) = query.get(*k) {
            if !v.is_empty() {
                return Some(v.clone());
            }
        }
    }
    str_from_body(body, keys)
}

fn bool_from_body(body: &Value, keys: &[&str]) -> Option<bool> {
    for k in keys {
        if let Some(b) = body.get(*k).and_then(|v| v.as_bool()) {
            return Some(b);
        }
    }
    None
}

fn usize_from_query_or_body(query: &HashMap<String, String>, body: &Value, keys: &[&str]) -> Option<usize> {
    for k in keys {
        if let Some(v) = query.get(*k).and_then(|s| s.parse::<usize>().ok()) {
            return Some(v);
        }
        if let Some(v) = body.get(*k).and_then(|v| v.as_u64()) {
            return Some(v as usize);
        }
    }
    None
}

#[tauri::command]
async fn api_dispatch(
    app: AppHandle,
    state: State<'_, AppState>,
    method: String,
    path: String,
    query: HashMap<String, String>,
    body: Option<Value>,
) -> Result<Value, String> {
    let m = method.to_uppercase();
    let trimmed = path.trim_end_matches('/');
    let body_val = body.unwrap_or_else(|| json!({}));

    let workspace_root = str_from_query_or_body(
        &query,
        &body_val,
        &["workspaceRoot", "workspace_root", "root", "cwd", "path"],
    );
    let session_id = str_from_query_or_body(&query, &body_val, &["sessionId", "session_id", "id"]);

    match (m.as_str(), trimmed) {
        // Health & Auth
        ("GET", "/api/health") => Ok(state.config.health()),
        ("GET", "/api/auth/me") | ("GET", "/api/auth/status") => Ok(state.config.auth_me()),
        ("POST", "/api/auth/login") | ("POST", "/api/auth/setup") => {
            Ok(state.config.auth_login(&body_val))
        }
        ("POST", "/api/auth/logout") => Ok(state.config.auth_logout()),

        // Chat Sessions
        ("GET", "/api/chat/sessions") => {
            let summary_only = query
                .get("summary")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false);
            Ok(state.sessions.list_sessions(summary_only))
        }
        ("POST", "/api/chat/sessions") => {
            if body_val.get("sessions").and_then(|v| v.as_array()).is_some() {
                Ok(state.sessions.sync_sessions(&body_val))
            } else {
                Ok(state.sessions.create_session(&body_val))
            }
        }
        ("POST", "/api/chat/sessions/new") => Ok(state.sessions.create_session(&body_val)),
        ("POST", "/api/chat/sessions/sync") => Ok(state.sessions.sync_sessions(&body_val)),
        ("PUT", "/api/chat/sessions/active") | ("POST", "/api/chat/sessions/active") => {
            let id = str_from_body(&body_val, &["sessionId", "session_id", "id"]).unwrap_or_default();
            Ok(state.sessions.set_active_session(&id))
        }

        // Providers, Combos, Models, Suggestions
        ("GET", "/api/chat/providers") | ("GET", "/api/chat/providers-config") => {
            Ok(state.config.get_providers())
        }
        ("POST", "/api/chat/providers")
        | ("PUT", "/api/chat/providers")
        | ("POST", "/api/chat/providers-config")
        | ("PUT", "/api/chat/providers-config") => Ok(state.config.save_providers(&body_val)),
        ("POST", "/api/chat/providers/test")
        | ("POST", "/api/chat/test-provider")
        | ("POST", "/api/chat/test-model") => Ok(state.config.test_provider(&body_val).await),
        ("POST", "/api/chat/providers/models") | ("POST", "/api/chat/fetch-models") => {
            Ok(state.config.fetch_provider_models(&body_val).await)
        }
        ("GET", "/api/chat/combos") | ("GET", "/api/combos") => Ok(state.config.get_combos()),
        ("POST", "/api/chat/combos")
        | ("PUT", "/api/chat/combos")
        | ("POST", "/api/combos")
        | ("PUT", "/api/combos") => Ok(state.config.save_combos(&body_val)),
        ("GET", "/api/chat/models") => Ok(state.config.get_models()),
        ("GET", "/api/chat/suggestions") => Ok(state.config.get_suggestions()),

        // Agent RPC endpoints
        ("POST", "/api/agent/warm") => {
            let sid = session_id.unwrap_or_else(|| "default".to_string());
            let ws = workspace_root.unwrap_or_else(|| state.workspace.get_default_workspace());
            Ok(state.rpc.warm(sid, ws).await)
        }
        ("GET", "/api/agent/active") => Ok(state.rpc.active_sessions().await),
        ("POST", "/api/agent/stop") => {
            let sid = session_id.unwrap_or_else(|| "default".to_string());
            let ws = workspace_root.unwrap_or_else(|| state.workspace.get_default_workspace());
            Ok(state.rpc.stop(sid, ws).await)
        }
        ("GET", "/api/agent/state") | ("POST", "/api/agent/state") => {
            let sid = session_id.unwrap_or_else(|| "default".to_string());
            let ws = workspace_root.unwrap_or_else(|| state.workspace.get_default_workspace());
            Ok(state.rpc.get_state(sid, ws).await)
        }
        ("POST", "/api/agent/steer") => {
            let sid = session_id.unwrap_or_else(|| "default".to_string());
            let ws = workspace_root.unwrap_or_else(|| state.workspace.get_default_workspace());
            let message = str_from_body(&body_val, &["message", "content", "prompt"]).unwrap_or_default();
            let mode = str_from_body(&body_val, &["mode"]).unwrap_or_else(|| "steer".to_string());
            Ok(state.rpc.steer(sid, ws, message, mode).await)
        }
        ("POST", "/api/agent/queue") => {
            let sid = session_id.unwrap_or_else(|| "default".to_string());
            let ws = workspace_root.unwrap_or_else(|| state.workspace.get_default_workspace());
            let action = str_from_body(&body_val, &["action"]).unwrap_or_default();
            let index = usize_from_query_or_body(&query, &body_val, &["index"]).unwrap_or(0);
            let message = str_from_body(&body_val, &["message", "content"]);
            let queue = str_from_body(&body_val, &["queue"]);
            Ok(state
                .rpc
                .manage_queue(sid, ws, action, index, message, queue)
                .await)
        }
        ("POST", "/api/agent/command") => {
            let sid = session_id.unwrap_or_else(|| "default".to_string());
            let ws = workspace_root.unwrap_or_else(|| state.workspace.get_default_workspace());
            let command = str_from_body(&body_val, &["command", "name"]).unwrap_or_default();
            let args = str_from_body(&body_val, &["args"]).unwrap_or_default();
            Ok(state.rpc.run_command(sid, ws, command, args).await)
        }
        ("POST", "/api/agent/approve") | ("POST", "/api/agent/choice") => {
            let tool_call_id = str_from_body(&body_val, &["toolCallId", "tool_call_id", "id"])
                .unwrap_or_default();
            Ok(state.rpc.resolve_approval(tool_call_id, body_val).await)
        }
        ("GET", "/api/agent/btw/history") => {
            let sid = session_id.unwrap_or_else(|| "default".to_string());
            let ws = workspace_root.unwrap_or_else(|| state.workspace.get_default_workspace());
            Ok(state.rpc.btw_history(sid, ws).await)
        }
        ("POST", "/api/agent/btw/cancel") => {
            let sid = session_id.unwrap_or_else(|| "default".to_string());
            let ws = workspace_root.unwrap_or_else(|| state.workspace.get_default_workspace());
            let record_id = str_from_body(&body_val, &["recordId", "record_id", "id"]);
            Ok(state.rpc.btw_cancel(sid, ws, record_id).await)
        }
        ("POST", "/api/agent/subagent/steer") => {
            let sid = session_id.unwrap_or_else(|| "default".to_string());
            let ws = workspace_root.unwrap_or_else(|| state.workspace.get_default_workspace());
            let agent_id = str_from_body(&body_val, &["agentId", "agent_id", "id"]).unwrap_or_default();
            let message = str_from_body(&body_val, &["message", "content"]).unwrap_or_default();
            Ok(state.rpc.subagent_steer(sid, ws, agent_id, message).await)
        }
        ("POST", "/api/agent/subagent/cancel") => {
            let sid = session_id.unwrap_or_else(|| "default".to_string());
            let ws = workspace_root.unwrap_or_else(|| state.workspace.get_default_workspace());
            let agent_id = str_from_body(&body_val, &["agentId", "agent_id", "id"]).unwrap_or_default();
            Ok(state.rpc.subagent_cancel(sid, ws, agent_id).await)
        }
        ("GET", "/api/agent/tools") => Ok(json!({
            "success": true,
            "available": state.rpc.is_available(),
            "tools": []
        })),
        ("GET", "/api/agent/setup-status") => Ok(state.engine_setup.get_status()),
        ("POST", "/api/agent/setup") => {
            let force = bool_from_body(&body_val, &["force"]).unwrap_or(false);
            Ok(state.engine_setup.start_setup(app.clone(), force))
        }
        ("POST", "/api/agent/setup-path") => {
            let engine_path = str_from_body(&body_val, &["enginePath", "customEnginePath", "path"]);
            let bun_path = str_from_body(&body_val, &["bunPath", "customBunPath"]);
            Ok(state
                .engine_setup
                .set_custom_paths(engine_path.as_deref(), bun_path.as_deref()))
        }

        // Workspace
        ("GET", "/api/workspace/info") => Ok(state.workspace.get_info()),
        ("GET", "/api/workspace/default") => Ok(json!({
            "success": true,
            "path": state.workspace.get_default_workspace()
        })),
        ("GET", "/api/workspace/recent") => Ok(state.workspace.list_recent()),
        ("POST", "/api/workspace/recent") => {
            let folder = str_from_body(&body_val, &["path", "folder", "workspaceRoot"]).unwrap_or_default();
            Ok(state.workspace.add_recent(&folder))
        }
        ("GET", "/api/workspace/browse") | ("POST", "/api/workspace/browse") => {
            let target = str_from_query_or_body(&query, &body_val, &["path", "target", "dir"]);
            Ok(state.workspace.browse_directory(target.as_deref()))
        }
        ("GET", "/api/workspace/files") => {
            let root = str_from_query_or_body(&query, &body_val, &["root", "workspaceRoot", "cwd"]);
            let q = query.get("q").or_else(|| query.get("query")).map(|s| s.as_str());
            let limit = usize_from_query_or_body(&query, &body_val, &["limit"]).unwrap_or(500);
            Ok(state.workspace.list_files(root.as_deref(), q, limit))
        }
        ("GET", "/api/workspace/tree") => {
            let root = str_from_query_or_body(&query, &body_val, &["root", "workspaceRoot", "cwd"]);
            let dir = str_from_query_or_body(&query, &body_val, &["dir", "path"]);
            Ok(state.workspace.list_tree(root.as_deref(), dir.as_deref()))
        }
        ("GET", "/api/workspace/file") => {
            let root = str_from_query_or_body(&query, &body_val, &["root", "workspaceRoot", "cwd"]);
            let file = str_from_query_or_body(&query, &body_val, &["file", "path"]).unwrap_or_default();
            Ok(state.workspace.read_file(root.as_deref(), &file))
        }
        ("POST", "/api/workspace/open-url") => {
            let url = str_from_body(&body_val, &["url", "href", "path"]).unwrap_or_default();
            Ok(state.workspace.open_external_url(&url))
        }
        ("GET", "/api/workspace/git/status") | ("GET", "/api/workspace/git-review") => {
            let root = str_from_query_or_body(&query, &body_val, &["root", "workspaceRoot", "cwd"]);
            Ok(state.workspace.git_status(root.as_deref()).await)
        }
        ("GET", "/api/workspace/git/diff") => {
            let root = str_from_query_or_body(&query, &body_val, &["root", "workspaceRoot", "cwd"]);
            let file = query.get("file").or_else(|| query.get("path")).map(|s| s.as_str());
            Ok(state.workspace.git_diff(root.as_deref(), file).await)
        }
        ("POST", "/api/workspace/git/commit") | ("POST", "/api/workspace/git-commit") => {
            let root = str_from_query_or_body(&query, &body_val, &["root", "workspaceRoot", "cwd"]);
            let message = str_from_body(&body_val, &["message"]).unwrap_or_default();
            Ok(state.workspace.git_commit(root.as_deref(), &message).await)
        }
        ("POST", "/api/workspace/terminal") => {
            let root = str_from_query_or_body(&query, &body_val, &["cwd", "root", "workspaceRoot"]);
            let command = str_from_body(&body_val, &["command", "cmd"]).unwrap_or_default();
            Ok(state.workspace.run_terminal_oneshot(root.as_deref(), &command).await)
        }
        ("POST", "/api/workspace/terminal/stop") => {
            let run_id = str_from_body(&body_val, &["runId", "run_id", "streamId", "id"]).unwrap_or_default();
            Ok(state.workspace.stop_terminal_stream(&run_id).await)
        }

        // Skills, MCP, Cron, Jobs, Channels
        ("GET", "/api/skills") => Ok(state.config.list_skills(workspace_root.as_deref())),
        ("GET", "/api/skills/commands") => Ok(state.config.list_skill_commands(workspace_root.as_deref())),
        ("GET", "/api/skills/hub") => {
            let refresh = query
                .get("refresh")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false);
            Ok(state.config.get_skills_hub(refresh).await)
        }
        ("POST", "/api/skills/install") => Ok(state.config.install_skill(&body_val).await),
        ("POST", "/api/skills/install-url") => {
            let url = str_from_body(&body_val, &["url"]).unwrap_or_default();
            Ok(state.config.install_skill_from_url(&url).await)
        }
        ("POST", "/api/skills/update-all") => {
            Ok(state.config.update_all_skills(workspace_root.as_deref()).await)
        }
        ("POST", "/api/skills/toggle") | ("PATCH", "/api/skills/toggle") => {
            let id = str_from_body(&body_val, &["id", "skillId", "name"]).unwrap_or_default();
            let enabled = bool_from_body(&body_val, &["enabled"]).unwrap_or(true);
            Ok(state.config.toggle_skill(&id, enabled))
        }
        ("GET", "/api/mcp") | ("GET", "/api/mcp/servers") => Ok(state.config.get_mcp_servers()),
        ("GET", "/api/mcp/catalog") => Ok(state.config.get_mcp_catalog()),
        ("POST", "/api/mcp")
        | ("PUT", "/api/mcp")
        | ("POST", "/api/mcp/servers")
        | ("PUT", "/api/mcp/servers") => Ok(state.config.save_mcp_servers(&body_val)),
        ("GET", "/api/cron") | ("GET", "/api/cron/jobs") => Ok(state.config.get_cron_jobs()),
        ("GET", "/api/jobs") => Ok(state.config.get_background_jobs()),
        ("GET", "/api/channels") => Ok(state.config.get_channels()),
        ("GET", "/api/tts/voices") => Ok(state.config.tts_voices()),
        ("POST", "/api/tts/speak") => Ok(state.config.tts_speak(&body_val).await),

        // System Auto-Updater (GitHub Releases)
        ("GET", "/api/system/update-check") => {
            let force = query
                .get("force")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false);
            Ok(state.updater.check_updates(&app, force).await)
        }
        ("POST", "/api/system/perform-update") => Ok(state.updater.perform_update(&app).await),

        // Dynamic parameter routes
        _ => dispatch_dynamic(&state, &m, trimmed, &body_val).await,
    }
}

async fn dispatch_dynamic(
    state: &State<'_, AppState>,
    method: &str,
    path: &str,
    body: &Value,
) -> Result<Value, String> {
    // /api/chat/sessions/:id/messages
    if let Some(rest) = path.strip_prefix("/api/chat/sessions/") {
        if let Some(id) = rest.strip_suffix("/messages") {
            return match method {
                "POST" => Ok(state.sessions.append_message(id, body.clone())),
                "DELETE" => Ok(state.sessions.clear_messages(id)),
                _ => Ok(json!({ "success": true })),
            };
        }

        // /api/chat/sessions/:id
        if !rest.contains('/') && !rest.is_empty() {
            return match method {
                "GET" => match state.sessions.get_session(rest) {
                    Some(v) => Ok(v),
                    None => Ok(json!({
                        "success": false,
                        "error": "Session not found",
                        "__http_status__": 404
                    })),
                },
                "PATCH" | "PUT" => {
                    let title = str_from_body(body, &["title", "name"]).unwrap_or_default();
                    Ok(state.sessions.rename_session(rest, &title))
                }
                "DELETE" => Ok(state.sessions.delete_session(rest)),
                _ => Ok(json!({ "success": true })),
            };
        }
    }

    // /api/skills/update/:id, /api/skills/:id/toggle, /api/skills/:id
    if let Some(rest) = path.strip_prefix("/api/skills/") {
        if let Some(id) = rest.strip_prefix("update/") {
            if method == "POST" && !id.is_empty() && !id.contains('/') {
                return Ok(state.config.update_skill(id, None).await);
            }
        }
        if let Some(id) = rest.strip_suffix("/toggle") {
            if matches!(method, "POST" | "PATCH") {
                let enabled = bool_from_body(body, &["enabled"]).unwrap_or(true);
                return Ok(state.config.toggle_skill(id, enabled));
            }
        }
        if !rest.is_empty() && !rest.contains('/') {
            return match method {
                "GET" => Ok(state.config.get_skill_details(rest, None)),
                "DELETE" => Ok(state.config.delete_skill(rest)),
                _ => Ok(json!({ "success": true })),
            };
        }
    }

    // /api/mcp/catalog/:id/install, /api/mcp/:id/toggle|authenticate|test, /api/mcp/:id
    if let Some(rest) = path.strip_prefix("/api/mcp/") {
        if let Some(cat_rest) = rest.strip_prefix("catalog/") {
            if let Some(id) = cat_rest.strip_suffix("/install") {
                if method == "POST" && !id.is_empty() {
                    return Ok(state.config.install_mcp_from_catalog(id, body));
                }
            }
        }
        if let Some(id) = rest.strip_suffix("/toggle") {
            if method == "POST" && !id.is_empty() {
                return Ok(state.config.toggle_mcp_server(id));
            }
        }
        if let Some(id) = rest.strip_suffix("/authenticate") {
            if method == "POST" && !id.is_empty() {
                return Ok(state.config.authenticate_mcp_server(id, body));
            }
        }
        if let Some(id) = rest.strip_suffix("/test") {
            if method == "POST" && !id.is_empty() {
                return Ok(state.config.ping_mcp_server(id).await);
            }
        }
        if !rest.is_empty() && !rest.contains('/') {
            if method == "DELETE" {
                return Ok(state.config.delete_mcp_server(rest));
            }
        }
    }

    // Graceful fallback for unknown /api/* routes so UI does not crash
    Ok(json!({
        "success": true,
        "unhandled": true,
        "path": path
    }))
}

#[tauri::command]
async fn api_stream_start(
    app: AppHandle,
    state: State<'_, AppState>,
    stream_id: String,
    path: String,
    body: Value,
) -> Result<Value, String> {
    let trimmed = path.trim_end_matches('/');
    match trimmed {
        "/api/agent/run" | "/api/chat/stream" => {
            state.rpc.start_turn_stream(app, stream_id, body).await?;
            Ok(json!({ "success": true }))
        }
        "/api/agent/btw" => {
            state.rpc.start_btw_stream(app, stream_id, body).await?;
            Ok(json!({ "success": true }))
        }
        "/api/workspace/terminal/stream" => {
            let root = str_from_body(&body, &["cwd", "root", "workspaceRoot", "workspace_root"]);
            let command = str_from_body(&body, &["command", "cmd"]).unwrap_or_default();
            state
                .workspace
                .start_terminal_stream(app, stream_id, root.as_deref(), &command)
                .await?;
            Ok(json!({ "success": true }))
        }
        _ => Err(format!("Unknown streaming endpoint: {}", path)),
    }
}

#[tauri::command]
async fn api_stream_cancel(
    state: State<'_, AppState>,
    stream_id: String,
    path: Option<String>,
    session_id: Option<String>,
    workspace_root: Option<String>,
) -> Result<Value, String> {
    match path.as_deref().map(|p| p.trim_end_matches('/')) {
        Some("/api/workspace/terminal/stream") => {
            Ok(state.workspace.stop_terminal_stream(&stream_id).await)
        }
        _ => {
            let sid = session_id.unwrap_or_else(|| "default".to_string());
            let ws = workspace_root.unwrap_or_else(|| state.workspace.get_default_workspace());
            Ok(state.rpc.stop(sid, ws).await)
        }
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .manage(AppState::new())
        .setup(|app| {
            if let Some(state) = app.try_state::<AppState>() {
                state.config.seed_builtin_skills(app.path().resource_dir().ok());
            }
            sessions::start_session_watcher(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            api_dispatch,
            api_stream_start,
            api_stream_cancel
        ])
        .build(tauri::generate_context!())
        .expect("error while building Orion Desktop");

    app.run(|app_handle, event| match event {
        #[cfg(target_os = "macos")]
        RunEvent::WindowEvent {
            label,
            event: tauri::WindowEvent::CloseRequested { api, .. },
            ..
        } => {
            api.prevent_close();
            if let Some(win) = app_handle.get_webview_window(&label) {
                let _ = win.hide();
            }
        }
        #[cfg(target_os = "macos")]
        RunEvent::Reopen {
            has_visible_windows,
            ..
        } => {
            if !has_visible_windows {
                if let Some(win) = app_handle.get_webview_window("main") {
                    let _ = win.show();
                    let _ = win.set_focus();
                }
            }
        }
        RunEvent::Exit => {
            if let Some(state) = app_handle.try_state::<AppState>() {
                state.workspace.shutdown_all();
                tauri::async_runtime::block_on(async {
                    let _ = tokio::time::timeout(
                        std::time::Duration::from_millis(600),
                        state.rpc.shutdown_all(),
                    )
                    .await;
                });
            }
        }
        _ => {}
    });
}
