use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{oneshot, Mutex};
use tokio::time::timeout;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const KNOWN_PROVIDER_SLUGS: &[&str] = &[
    "orion",
    "orion-ai",
    "openai-codex",
    "anthropic",
    "openrouter",
    "deepseek",
    "zai",
    "google",
];

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn emit_stream(app: &AppHandle, stream_id: &str, event: Value) {
    let event_name = format!("orion:stream:{}", stream_id);
    let _ = app.emit(&event_name, event);
}

fn find_cli_session_file_in_dir(sessions_root: &Path, raw_id: &str) -> Option<String> {
    let trimmed = raw_id.trim();
    if trimmed.is_empty()
        || trimmed == "default"
        || trimmed == "session-default"
        || trimmed.starts_with("session-")
    {
        return None;
    }

    let exact_name = format!("{}.jsonl", trimmed);
    let suffix_name = format!("_{}.jsonl", trimmed);
    let entries = std::fs::read_dir(sessions_root).ok()?;

    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let Ok(files) = std::fs::read_dir(&path) else {
                continue;
            };
            for file in files.flatten() {
                let fpath = file.path();
                if !fpath.is_file() {
                    continue;
                }
                if let Some(name) = fpath.file_name().and_then(|n| n.to_str()) {
                    if name == exact_name || name.ends_with(&suffix_name) {
                        return Some(fpath.to_string_lossy().to_string());
                    }
                }
            }
        } else if path.is_file() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if name == exact_name || name.ends_with(&suffix_name) {
                    return Some(path.to_string_lossy().to_string());
                }
            }
        }
    }

    None
}

fn find_cli_session_file_by_id(raw_id: &str) -> Option<String> {
    let sessions_root = dirs::home_dir()?
        .join(".orion-cli")
        .join("agent")
        .join("sessions");
    find_cli_session_file_in_dir(&sessions_root, raw_id)
}

fn effective_workspace_root(workspace_root: &str) -> String {
    let trimmed = workspace_root.trim();
    if !trimmed.is_empty() && trimmed != "/" && trimmed != "\\" && Path::new(trimmed).exists() {
        return trimmed.to_string();
    }
    if let Some(home) = dirs::home_dir() {
        let default_ws = home.join(".orion").join("workspace");
        let _ = std::fs::create_dir_all(&default_ws);
        return default_ws.to_string_lossy().to_string();
    }
    std::env::current_dir()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| ".".to_string())
}

pub fn resolve_bun_binary() -> Option<PathBuf> {
    for env_key in ["ORION_BUN_BIN", "BUN_BIN"] {
        if let Ok(val) = std::env::var(env_key) {
            let p = PathBuf::from(val.trim());
            if !val.trim().is_empty() && p.exists() {
                return Some(p);
            }
        }
    }

    let cfg = crate::engine_setup::read_desktop_engine_config();
    if let Some(custom) = cfg.custom_bun_path {
        let p = PathBuf::from(custom.trim());
        if !custom.trim().is_empty() && p.exists() {
            return Some(p);
        }
    }

    if let Some(managed) = crate::engine_setup::managed_bun_path() {
        return Some(managed);
    }

    let bin_name = if cfg!(windows) { "bun.exe" } else { "bun" };

    if let Some(home) = dirs::home_dir() {
        let candidate = home.join(".bun").join("bin").join(bin_name);
        if candidate.exists() {
            return Some(candidate);
        }
    }

    #[cfg(not(windows))]
    {
        for path_str in ["/opt/homebrew/bin/bun", "/usr/local/bin/bun"] {
            let p = PathBuf::from(path_str);
            if p.exists() {
                return Some(p);
            }
        }
    }

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(bin_name);
            if candidate.exists() {
                return Some(candidate);
            }
        }
    }

    None
}

pub fn resolve_engine_cli() -> Option<PathBuf> {
    if let Ok(val) = std::env::var("ORION_ENGINE_CLI") {
        let p = PathBuf::from(val.trim());
        if !val.trim().is_empty() && p.exists() {
            return Some(p);
        }
    }

    let cfg = crate::engine_setup::read_desktop_engine_config();
    if let Some(custom) = cfg.custom_engine_path {
        let p = PathBuf::from(custom.trim());
        if !custom.trim().is_empty() && p.exists() {
            return Some(p);
        }
    }

    if let Some(managed) = crate::engine_setup::managed_engine_cli_path() {
        return Some(managed);
    }

    let rel_suffix = Path::new("ORIONAI")
        .join("packages")
        .join("cli")
        .join("engine")
        .join("packages")
        .join("coding-agent")
        .join("src")
        .join("cli.ts");

    let explicit = PathBuf::from(
        "/Users/arjunalanangadiwarsana/Herd/ORIONAI/packages/cli/engine/packages/coding-agent/src/cli.ts",
    );
    if explicit.exists() {
        return Some(explicit);
    }

    if let Ok(cwd) = std::env::current_dir() {
        let mut base = Some(cwd.as_path());
        for _ in 0..4 {
            if let Some(dir) = base {
                let candidate = dir.join("..").join(&rel_suffix);
                if candidate.exists() {
                    return Some(candidate);
                }
                base = dir.parent();
            }
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        let mut base = exe.parent();
        for _ in 0..5 {
            if let Some(dir) = base {
                let candidate = dir.join("..").join(&rel_suffix);
                if candidate.exists() {
                    return Some(candidate);
                }
                base = dir.parent();
            }
        }
    }

    if let Some(home) = dirs::home_dir() {
        let candidate = home.join("Herd").join(&rel_suffix);
        if candidate.exists() {
            return Some(candidate);
        }
    }

    None
}

fn slugify_provider(name: Option<&str>, fallback_id: Option<&str>) -> String {
    let raw = name
        .filter(|s| !s.trim().is_empty())
        .or_else(|| fallback_id.filter(|s| !s.trim().is_empty()))
        .unwrap_or("orion-ai")
        .to_lowercase()
        .replace("(official)", "");

    let mut slug = String::with_capacity(raw.len());
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch);
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    let trimmed = slug.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "orion-ai".to_string()
    } else {
        trimmed
    }
}

fn strip_model_effort_suffix(model_id: &str) -> String {
    let trimmed = model_id.trim();
    if let Some((base, suffix)) = trimmed.rsplit_once(':') {
        let lower = suffix.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "off" | "auto" | "minimal" | "min" | "low" | "medium" | "high" | "xhigh" | "max" | "inherit"
        ) {
            return base.trim().to_string();
        }
    }
    trimmed.to_string()
}

fn map_reasoning_level(tier: Option<&str>) -> Option<String> {
    let t = tier?.trim().to_ascii_lowercase();
    if t.is_empty() {
        return None;
    }
    match t.as_str() {
        "min" => Some("minimal".to_string()),
        "ultra" => Some("xhigh".to_string()),
        "off" | "auto" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" => Some(t),
        _ => None,
    }
}

fn resolve_model_selection(raw_model: &str, custom_provider: Option<&Value>) -> (String, String) {
    let model_str = raw_model.trim();
    let model_str = if model_str.is_empty() { "orion" } else { model_str };

    let cli_prov_from_custom = |cp: &Value| -> Option<String> {
        if let Some(s) = cp.get("cliProviderId").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
            return Some(s.to_string());
        }
        if cp.get("templateId").and_then(|v| v.as_str()) == Some("orion") {
            return Some("orion".to_string());
        }
        None
    };

    let should_use_cli_prov = |cp: &Value, cli_prov: &str, model_id: &str| -> bool {
        let matched = cp
            .get("models")
            .and_then(|v| v.as_array())
            .and_then(|arr| arr.iter().find(|m| m.get("id").and_then(|v| v.as_str()) == Some(model_id)));
        let from_cli = matched
            .and_then(|m| m.get("fromCli"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let cli_managed = cp.get("apiKey").and_then(|v| v.as_str()) == Some("__cli_managed__");
        from_cli
            || cli_managed
            || model_id.starts_with(&format!("{}/", cli_prov))
            || matched.is_none()
    };

    if let Some((prov_part, rest)) = model_str.split_once("::") {
        let prov_part = prov_part.trim();
        let cleaned = strip_model_effort_suffix(rest);
        let model_id = if cleaned.is_empty() { "orion".to_string() } else { cleaned };

        if let Some(stripped) = prov_part.strip_prefix("cli-") {
            return (stripped.to_string(), model_id);
        }
        if let Some(cp) = custom_provider {
            if let Some(cli_prov) = cli_prov_from_custom(cp) {
                if should_use_cli_prov(cp, &cli_prov, &model_id) {
                    return (cli_prov, model_id);
                }
            }
            let provider = slugify_provider(
                cp.get("name").and_then(|v| v.as_str()),
                cp.get("id").and_then(|v| v.as_str()).or(Some(prov_part)),
            );
            return (provider, model_id);
        }
        return ("orion-ai".to_string(), model_id);
    }

    if let Some(cp) = custom_provider {
        let cleaned = strip_model_effort_suffix(model_str);
        let model_id = if cleaned.is_empty() { "orion".to_string() } else { cleaned };
        if let Some(cli_prov) = cli_prov_from_custom(cp) {
            if should_use_cli_prov(cp, &cli_prov, &model_id) {
                return (cli_prov, model_id);
            }
        }
        let provider = slugify_provider(
            cp.get("name").and_then(|v| v.as_str()),
            cp.get("id").and_then(|v| v.as_str()).or(Some("orion-ai")),
        );
        return (provider, model_id);
    }

    let cleaned = strip_model_effort_suffix(model_str);
    let clean_str = if cleaned.is_empty() { "orion".to_string() } else { cleaned };
    if let Some((maybe_prov, rest)) = clean_str.split_once('/') {
        if KNOWN_PROVIDER_SLUGS.contains(&maybe_prov) {
            return (maybe_prov.to_string(), rest.to_string());
        }
    }

    ("orion-ai".to_string(), clean_str)
}

fn map_tool_name(name: &str) -> String {
    match name.to_ascii_lowercase().as_str() {
        "read" => "read_file".to_string(),
        "write" => "write_file".to_string(),
        "edit" => "edit_file".to_string(),
        "bash" => "run_command".to_string(),
        "grep" => "grep_search".to_string(),
        "find" => "find_files".to_string(),
        "" => "tool".to_string(),
        _ => name.to_string(),
    }
}

fn decode_html_entities(input: &str) -> String {
    input
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
}

fn strip_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    decode_html_entities(&out)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn html_attr(tag: &str, attr_name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let needle = attr_name.to_ascii_lowercase();
    let nbytes = needle.as_bytes();
    let mut i = 0;
    while i + nbytes.len() < bytes.len() {
        if &bytes[i..i + nbytes.len()] == nbytes {
            let before_ok = i == 0 || bytes[i - 1].is_ascii_whitespace();
            let mut j = i + nbytes.len();
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if before_ok && j < bytes.len() && bytes[j] == b'=' {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j >= tag.len() {
                    return None;
                }
                let quote = bytes[j];
                if quote == b'"' || quote == b'\'' {
                    let start = j + 1;
                    if let Some(rel_end) = tag[start..].find(quote as char) {
                        return Some(decode_html_entities(&tag[start..start + rel_end]));
                    }
                } else {
                    let start = j;
                    let end = tag[start..]
                        .find(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
                        .map(|r| start + r)
                        .unwrap_or(tag.len());
                    return Some(decode_html_entities(&tag[start..end]));
                }
            }
        }
        i += 1;
    }
    None
}

fn html_has_bool_attr(tag: &str, attr_name: &str) -> bool {
    let lower = tag.to_ascii_lowercase();
    let needle = attr_name.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let nbytes = needle.as_bytes();
    let mut i = 0;
    while i + nbytes.len() <= bytes.len() {
        if &bytes[i..i + nbytes.len()] == nbytes {
            let before_ok = i == 0 || bytes[i - 1].is_ascii_whitespace();
            let after_idx = i + nbytes.len();
            let after_ok = after_idx == bytes.len()
                || bytes[after_idx].is_ascii_whitespace()
                || matches!(bytes[after_idx], b'>' | b'/' | b'=');
            if before_ok && after_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn extract_tag_inner_text(html: &str, tag_name: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let open_pat = format!("<{}", tag_name);
    let close_pat = format!("</{}>", tag_name);
    let open_idx = lower.find(&open_pat)?;
    let gt_rel = html[open_idx..].find('>')?;
    let content_start = open_idx + gt_rel + 1;
    let close_rel = lower[content_start..].find(&close_pat)?;
    let cleaned = strip_html_tags(&html[content_start..content_start + close_rel]);
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

fn parse_html_form_for_ui(html: &str) -> (String, Vec<String>, Vec<Value>) {
    let question = extract_tag_inner_text(html, "legend")
        .or_else(|| extract_tag_inner_text(html, "h3"))
        .or_else(|| extract_tag_inner_text(html, "h2"))
        .or_else(|| extract_tag_inner_text(html, "h4"))
        .or_else(|| extract_tag_inner_text(html, "p"))
        .unwrap_or_else(|| "Konfirmasi diperlukan".to_string());

    let mut fields_order: Vec<String> = Vec::new();
    let mut field_kinds: HashMap<String, String> = HashMap::new();
    let mut field_options: HashMap<String, Vec<Value>> = HashMap::new();
    let mut field_defaults: HashMap<String, String> = HashMap::new();

    // Scan tags sequentially
    let mut pos = 0;
    let bytes = html.as_bytes();
    while pos < bytes.len() {
        let Some(lt_rel) = html[pos..].find('<') else { break };
        let lt = pos + lt_rel;
        let Some(gt_rel) = html[lt..].find('>') else { break };
        let gt = lt + gt_rel;
        let tag = &html[lt..=gt];
        let tag_lower = tag.to_ascii_lowercase();
        pos = gt + 1;

        if tag_lower.starts_with("<input") && (tag_lower.len() == 6 || tag_lower.as_bytes()[6].is_ascii_whitespace()) {
            let Some(name) = html_attr(tag, "name").filter(|s| !s.is_empty()) else { continue };
            let input_type = html_attr(tag, "type")
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_else(|| "text".to_string());
            if input_type == "hidden" || input_type == "submit" || input_type == "button" {
                continue;
            }
            if !field_kinds.contains_key(&name) {
                fields_order.push(name.clone());
                let kind = match input_type.as_str() {
                    "radio" => "radio",
                    "checkbox" => "checkbox",
                    _ => "text",
                };
                field_kinds.insert(name.clone(), kind.to_string());
            }
            if input_type == "radio" || input_type == "checkbox" {
                let checked = html_has_bool_attr(tag, "checked");
                // Grab trailing label text up to closing </label> or next <input/<br/<div/<fieldset
                let tail = &html[pos..];
                let tail_lower = tail.to_ascii_lowercase();
                let end_rel = tail_lower
                    .find("</label>")
                    .or_else(|| tail_lower.find("<input"))
                    .or_else(|| tail_lower.find("</fieldset>"))
                    .unwrap_or(tail.len().min(200));
                let label_text = strip_html_tags(&tail[..end_rel]);
                let raw_val = html_attr(tag, "value").unwrap_or_else(|| {
                    if !label_text.is_empty() {
                        label_text.clone()
                    } else {
                        "on".to_string()
                    }
                });
                let display_label = if !label_text.is_empty() {
                    label_text
                } else {
                    raw_val.clone()
                };
                field_options.entry(name.clone()).or_default().push(json!({
                    "label": display_label,
                    "value": raw_val,
                    "checked": checked,
                }));
            } else if let Some(val) = html_attr(tag, "value") {
                field_defaults.insert(name, val);
            }
        } else if tag_lower.starts_with("<select") && (tag_lower.len() == 7 || tag_lower.as_bytes()[7].is_ascii_whitespace()) {
            let Some(name) = html_attr(tag, "name").filter(|s| !s.is_empty()) else { continue };
            let is_multi = html_has_bool_attr(tag, "multiple");
            if !field_kinds.contains_key(&name) {
                fields_order.push(name.clone());
                field_kinds.insert(
                    name.clone(),
                    if is_multi { "multiselect" } else { "select" }.to_string(),
                );
            }
            let tail_lower = html[pos..].to_ascii_lowercase();
            let select_end = tail_lower.find("</select>").map(|r| pos + r).unwrap_or(html.len());
            let inner = &html[pos..select_end];
            let mut opt_pos = 0;
            while opt_pos < inner.len() {
                let Some(o_lt_rel) = inner[opt_pos..].to_ascii_lowercase().find("<option") else { break };
                let o_lt = opt_pos + o_lt_rel;
                let Some(o_gt_rel) = inner[o_lt..].find('>') else { break };
                let o_gt = o_lt + o_gt_rel;
                let o_tag = &inner[o_lt..=o_gt];
                let o_close = inner[o_gt + 1..]
                    .to_ascii_lowercase()
                    .find("</option>")
                    .map(|r| o_gt + 1 + r)
                    .unwrap_or(inner.len());
                let label_text = strip_html_tags(&inner[o_gt + 1..o_close]);
                let raw_val = html_attr(o_tag, "value").unwrap_or_else(|| label_text.clone());
                let display_label = if !label_text.is_empty() {
                    label_text
                } else {
                    raw_val.clone()
                };
                let selected = html_has_bool_attr(o_tag, "selected");
                if !raw_val.is_empty() {
                    field_options.entry(name.clone()).or_default().push(json!({
                        "label": display_label,
                        "value": raw_val,
                        "checked": selected,
                    }));
                }
                opt_pos = o_close.saturating_add(9).min(inner.len());
            }
            pos = (select_end + 9).min(html.len());
        } else if tag_lower.starts_with("<textarea") && (tag_lower.len() == 9 || tag_lower.as_bytes()[9].is_ascii_whitespace()) {
            let Some(name) = html_attr(tag, "name").filter(|s| !s.is_empty()) else { continue };
            if !field_kinds.contains_key(&name) {
                fields_order.push(name.clone());
                field_kinds.insert(name, "text".to_string());
            }
        }
    }

    let parsed_fields: Vec<Value> = fields_order
        .iter()
        .map(|name| {
            let kind = field_kinds.get(name).cloned().unwrap_or_else(|| "text".to_string());
            let opts = field_options.get(name).cloned().unwrap_or_default();
            let def = field_defaults.get(name).cloned().unwrap_or_default();
            json!({
                "name": name,
                "kind": kind,
                "options": opts,
                "defaultValue": def,
            })
        })
        .collect();

    let primary_options: Vec<String> = parsed_fields
        .first()
        .and_then(|f| f.get("options"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|o| o.get("label").and_then(|v| v.as_str()).map(|s| s.to_string()))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();

    (question, primary_options, parsed_fields)
}

fn decode_base64_bytes(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity((input.len() * 3) / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;

    for b in input.bytes() {
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return None,
        };
        buf = (buf << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}

fn sanitize_upload_filename(raw_name: &str) -> String {
    let base = Path::new(raw_name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("attachment");
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "attachment".to_string()
    } else {
        trimmed.to_string()
    }
}

fn stage_attachment_bytes(workspace_root: &str, name: &str, bytes: &[u8]) -> Option<PathBuf> {
    let ws = effective_workspace_root(workspace_root);
    let uploads_dir = PathBuf::from(&ws).join(".orion-uploads");
    std::fs::create_dir_all(&uploads_dir).ok()?;
    let safe_name = sanitize_upload_filename(name);
    let dest = uploads_dir.join(&safe_name);
    std::fs::write(&dest, bytes).ok()?;
    Some(dest)
}

fn prepare_prompt_payload(message: &str, attachments: Option<&Value>, workspace_root: &str) -> (String, Vec<Value>) {
    let mut final_message = message.trim().to_string();
    let mut images: Vec<Value> = Vec::new();
    let mut text_notes: Vec<String> = Vec::new();

    if let Some(arr) = attachments.and_then(|v| v.as_array()) {
        for att in arr {
            let Some(obj) = att.as_object() else { continue };
            let name = obj.get("name").and_then(|v| v.as_str()).unwrap_or("file");
            let mime = obj.get("mimeType").and_then(|v| v.as_str()).unwrap_or("");
            let is_img = obj.get("type").and_then(|v| v.as_str()) == Some("image")
                || obj.get("category").and_then(|v| v.as_str()) == Some("image")
                || mime.starts_with("image/");

            if is_img {
                if let Some(raw) = obj.get("data").and_then(|v| v.as_str()).map(|s| s.trim()).filter(|s| !s.is_empty()) {
                    let (resolved_mime, b64) = if let Some(rest) = raw.strip_prefix("data:") {
                        if let Some((meta, data_part)) = rest.split_once(";base64,") {
                            let cleaned: String = data_part.chars().filter(|c| !c.is_whitespace()).collect();
                            (meta.to_string(), cleaned)
                        } else {
                            (
                                if mime.is_empty() { "image/jpeg".to_string() } else { mime.to_string() },
                                raw.to_string(),
                            )
                        }
                    } else {
                        (
                            if mime.is_empty() { "image/jpeg".to_string() } else { mime.to_string() },
                            raw.to_string(),
                        )
                    };
                    if !b64.is_empty() {
                        images.push(json!({
                            "type": "image",
                            "data": b64,
                            "mimeType": resolved_mime,
                        }));
                    }
                }
            } else if let Some(raw_data) = obj.get("data").and_then(|v| v.as_str()).map(|s| s.trim()).filter(|s| !s.is_empty()) {
                let b64_part = if let Some(rest) = raw_data.strip_prefix("data:") {
                    rest.split_once(";base64,").map(|(_, d)| d).unwrap_or(raw_data)
                } else {
                    raw_data
                };
                if let Some(bytes) = decode_base64_bytes(b64_part) {
                    if let Some(saved_path) = stage_attachment_bytes(workspace_root, name, &bytes) {
                        text_notes.push(format!(
                            "[Lampiran berkas: {} ({} bytes) tersimpan di path absolut: `{}`. Gunakan tool `read` atau perintah shell (mis. `pdftotext` / `python3`) pada path tersebut untuk membaca seluruh isinya.]",
                            name,
                            bytes.len(),
                            saved_path.to_string_lossy()
                        ));
                    }
                }
            } else if let Some(content) = obj.get("content").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
                let saved_note = stage_attachment_bytes(workspace_root, name, content.as_bytes())
                    .map(|p| format!(" (tersimpan di `{}`)", p.to_string_lossy()))
                    .unwrap_or_default();
                let truncated: String = content.chars().take(12000).collect();
                text_notes.push(format!("[Lampiran: {}{}]\n```\n{}\n```", name, saved_note, truncated));
            }
        }
    }

    if !text_notes.is_empty() {
        let joined = text_notes.join("\n\n");
        if final_message.is_empty() {
            final_message = joined;
        } else {
            final_message = format!("{}\n\n{}", final_message, joined);
        }
    }

    if final_message.is_empty() && !images.is_empty() {
        final_message = "Tolong analisis gambar yang dilampirkan ini.".to_string();
    }

    (final_message, images)
}

fn parse_unified_diff(diff_text: &str) -> Option<Value> {
    if diff_text.is_empty() {
        return None;
    }

    let mut hunks: Vec<Value> = Vec::new();
    let mut cur_start: i64 = 1;
    let mut cur_added: i64 = 0;
    let mut cur_removed: i64 = 0;
    let mut cur_lines: Vec<Value> = Vec::new();
    let mut in_hunk = false;

    let mut old_line: i64 = 1;
    let mut new_line: i64 = 1;
    let mut total_added: i64 = 0;
    let mut total_removed: i64 = 0;

    for line in diff_text.lines() {
        if line.starts_with("@@ ") {
            if in_hunk {
                hunks.push(json!({
                    "startLine": cur_start,
                    "added": cur_added,
                    "removed": cur_removed,
                    "lines": cur_lines,
                }));
                cur_lines = Vec::new();
                cur_added = 0;
                cur_removed = 0;
            }
            // Parse @@ -old[,count] +new[,count] @@
            let mut parsed_old = 1i64;
            let mut parsed_new = 1i64;
            for part in line.split_whitespace() {
                if let Some(rest) = part.strip_prefix('-') {
                    if let Some(num) = rest.split(',').next().and_then(|s| s.parse::<i64>().ok()) {
                        parsed_old = num;
                    }
                } else if let Some(rest) = part.strip_prefix('+') {
                    if let Some(num) = rest.split(',').next().and_then(|s| s.parse::<i64>().ok()) {
                        parsed_new = num;
                    }
                }
            }
            old_line = parsed_old;
            new_line = parsed_new;
            cur_start = new_line;
            in_hunk = true;
            continue;
        }

        if !in_hunk {
            continue;
        }

        if let Some(rest) = line.strip_prefix('+') {
            if !line.starts_with("+++") {
                cur_lines.push(json!({
                    "type": "add",
                    "oldLine": Value::Null,
                    "newLine": new_line,
                    "text": rest,
                }));
                new_line += 1;
                cur_added += 1;
                total_added += 1;
            }
        } else if let Some(rest) = line.strip_prefix('-') {
            if !line.starts_with("---") {
                cur_lines.push(json!({
                    "type": "remove",
                    "oldLine": old_line,
                    "newLine": Value::Null,
                    "text": rest,
                }));
                old_line += 1;
                cur_removed += 1;
                total_removed += 1;
            }
        } else if let Some(rest) = line.strip_prefix(' ') {
            cur_lines.push(json!({
                "type": "context",
                "oldLine": old_line,
                "newLine": new_line,
                "text": rest,
            }));
            old_line += 1;
            new_line += 1;
        }
    }

    if in_hunk {
        hunks.push(json!({
            "startLine": cur_start,
            "added": cur_added,
            "removed": cur_removed,
            "lines": cur_lines,
        }));
    }

    if hunks.is_empty() || (total_added == 0 && total_removed == 0) {
        return None;
    }

    Some(json!({
        "added": total_added,
        "removed": total_removed,
        "hunks": hunks,
    }))
}

fn extract_tool_text(raw: &Value) -> String {
    if raw.is_null() {
        return String::new();
    }
    if let Some(s) = raw.as_str() {
        return s.to_string();
    }
    if let Some(arr) = raw.get("content").and_then(|v| v.as_array()) {
        let texts: Vec<&str> = arr
            .iter()
            .filter_map(|c| {
                if c.get("type").and_then(|v| v.as_str()) == Some("text") {
                    c.get("text").and_then(|v| v.as_str())
                } else {
                    None
                }
            })
            .collect();
        return texts.join("\n");
    }
    if let Some(s) = raw.get("text").and_then(|v| v.as_str()) {
        return s.to_string();
    }
    serde_json::to_string_pretty(raw).unwrap_or_default()
}

fn extract_path_from_patch_text(raw: &str) -> Option<String> {
    for line in raw.lines().take(20) {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix('[') {
            if let Some(end) = rest.find(']') {
                let inside = &rest[..end];
                let path_part = inside.split('#').next().unwrap_or("").trim();
                if !path_part.is_empty() && !path_part.contains(' ') {
                    return Some(path_part.to_string());
                }
            }
        }
    }
    None
}

fn format_tool_result_for_ui(
    mapped_tool: &str,
    raw_result: &Value,
    is_error: bool,
    args: &Value,
) -> Value {
    let text = extract_tool_text(raw_result);
    let diff_str = raw_result
        .get("details")
        .and_then(|d| d.get("diff"))
        .and_then(|v| v.as_str());
    let parsed_diff = diff_str.and_then(parse_unified_diff);

    let extracted_patch_path = args
        .get("patch")
        .or_else(|| args.get("diff"))
        .or_else(|| args.get("input"))
        .and_then(|v| v.as_str())
        .and_then(extract_path_from_patch_text)
        .or_else(|| extract_path_from_patch_text(&text));

    let file_path = args
        .get("path")
        .and_then(|v| v.as_str())
        .or_else(|| args.get("file_path").and_then(|v| v.as_str()))
        .or_else(|| {
            raw_result
                .get("details")
                .and_then(|d| d.get("path"))
                .and_then(|v| v.as_str())
        })
        .or(extracted_patch_path.as_deref())
        .unwrap_or("");

    let mut obj = serde_json::Map::new();

    if is_error {
        if !file_path.is_empty() {
            obj.insert("path".to_string(), json!(file_path));
        }
        obj.insert(
            "error".to_string(),
            json!(if text.is_empty() {
                "Tool execution failed."
            } else {
                &text
            }),
        );
        return Value::Object(obj);
    }

    if let Some(diff) = parsed_diff {
        if !file_path.is_empty() {
            obj.insert("path".to_string(), json!(file_path));
        }
        obj.insert("diff".to_string(), diff);
        if !text.is_empty() {
            obj.insert("message".to_string(), json!(text));
        }
        return Value::Object(obj);
    }

    if mapped_tool == "run_command" {
        obj.insert("stdout".to_string(), json!(text));
        return Value::Object(obj);
    }

    if !file_path.is_empty() {
        obj.insert("path".to_string(), json!(file_path));
    }
    obj.insert("content".to_string(), json!(text));
    Value::Object(obj)
}

fn btw_history_file(session_id: &str, workspace_root: &str) -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    let dir = home.join(".orion-cli").join("btw-agentic");
    let _ = std::fs::create_dir_all(&dir);
    // Deterministic 64-bit FNV-1a hex hash of session_id::workspace_root
    let key = format!("{}::{}", session_id, workspace_root);
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in key.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    Some(dir.join(format!("{:016x}.json", hash)))
}

fn read_btw_history(session_id: &str, workspace_root: &str) -> Vec<Value> {
    let Some(file) = btw_history_file(session_id, workspace_root) else {
        return Vec::new();
    };
    let Ok(content) = std::fs::read_to_string(&file) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<Value>>(&content).unwrap_or_default()
}

fn write_btw_history(session_id: &str, workspace_root: &str, records: &[Value]) {
    let Some(file) = btw_history_file(session_id, workspace_root) else {
        return;
    };
    let capped = if records.len() > 40 {
        &records[..40]
    } else {
        records
    };
    if let Ok(serialized) = serde_json::to_string_pretty(capped) {
        let _ = std::fs::write(file, serialized);
    }
}

#[derive(Clone)]
struct ToolRunMeta {
    tool: String,
    args: Value,
    started_at: i64,
    last_result: Option<Value>,
    suppressed: bool,
}

#[derive(Clone)]
struct SubagentGroup {
    title: String,
    workers: HashMap<String, Value>,
}

struct ActiveTurnState {
    app: AppHandle,
    stream_id: String,
    prompt_id: String,
    message: String,
    images: Vec<Value>,
    retried_with_abort: bool,
    is_btw: bool,
    btw_record_id: Option<String>,
    step: u64,
    text_buffer: String,
    thought_buffer: String,
    thought_started_at: Option<i64>,
    error_message: Option<String>,
    ended: bool,
    finalized: bool,
    waiting_for_session_settled: bool,
    needs_paragraph_break: bool,
    tools: HashMap<String, ToolRunMeta>,
    primary_swarm_tool_call_id: Option<String>,
    subagent_groups: HashMap<String, SubagentGroup>,
    active_subagent_ids: HashSet<String>,
    done_tx: Option<oneshot::Sender<Result<Value, String>>>,
}

impl ActiveTurnState {
    fn emit(&self, mut event: Value) {
        if self.is_btw {
            if let (Some(rid), Some(obj)) = (self.btw_record_id.as_ref(), event.as_object_mut()) {
                obj.entry("recordId".to_string())
                    .or_insert_with(|| json!(rid));
            }
        }
        emit_stream(&self.app, &self.stream_id, event);
    }

    fn build_live_swarm_snapshot(&self, group: &SubagentGroup, meta: Option<&ToolRunMeta>) -> Value {
        let mut workers: Vec<Value> = group.workers.values().cloned().collect();
        workers.sort_by(|a, b| {
            let ia = a.get("index").and_then(|v| v.as_u64()).unwrap_or(0);
            let ib = b.get("index").and_then(|v| v.as_u64()).unwrap_or(0);
            ia.cmp(&ib).then_with(|| {
                let sa = a.get("id").and_then(|v| v.as_str()).unwrap_or("");
                let sb = b.get("id").and_then(|v| v.as_str()).unwrap_or("");
                sa.cmp(sb)
            })
        });

        let total = workers.len();
        let completed = workers
            .iter()
            .filter(|w| w.get("status").and_then(|v| v.as_str()) == Some("completed"))
            .count();
        let failed = workers
            .iter()
            .filter(|w| {
                matches!(
                    w.get("status").and_then(|v| v.as_str()),
                    Some("failed") | Some("aborted")
                )
            })
            .count();
        let running = workers
            .iter()
            .filter(|w| {
                matches!(
                    w.get("status").and_then(|v| v.as_str()),
                    Some("running") | Some("pending")
                )
            })
            .count();
        let isolated_count = workers
            .iter()
            .filter(|w| {
                w.get("isolated").and_then(|v| v.as_bool()).unwrap_or(false)
                    || w.get("worktree").map(|v| !v.is_null()).unwrap_or(false)
            })
            .count();

        let raw_title = meta
            .and_then(|m| {
                m.args
                    .get("context")
                    .or_else(|| m.args.get("task"))
                    .and_then(|v| v.as_str())
            })
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                if group.title.trim().is_empty() {
                    "Parallel Subagents"
                } else {
                    group.title.as_str()
                }
            })
            .lines()
            .next()
            .unwrap_or("Parallel Subagents")
            .trim();

        let title = if raw_title.chars().count() > 72 {
            let short: String = raw_title.chars().take(72).collect();
            format!("{}…", short)
        } else {
            raw_title.to_string()
        };

        json!({
            "title": title,
            "total": total,
            "running": running,
            "completed": completed,
            "failed": failed,
            "isolatedCount": isolated_count,
            "workers": workers,
        })
    }

    fn update_subagent(&mut self, kind: &str, payload: &Value) {
        let Some(obj) = payload.as_object() else { return };
        let prog = if kind == "progress" {
            obj.get("progress")
        } else {
            None
        };
        let sub_id = if kind == "progress" {
            prog.and_then(|p| p.get("id")).and_then(|v| v.as_str())
        } else {
            obj.get("id").and_then(|v| v.as_str())
        };
        let Some(sub_id) = sub_id.map(|s| s.to_string()) else {
            return;
        };

        if self.primary_swarm_tool_call_id.is_none() {
            let existing_task = self
                .tools
                .iter()
                .find(|(_, m)| matches!(m.tool.as_str(), "task" | "swarm" | "workpool"))
                .map(|(k, _)| k.clone());
            self.primary_swarm_tool_call_id = existing_task.or_else(|| {
                obj.get("parentToolCallId")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .or_else(|| Some("swarm-live".to_string()))
            });
        }
        let tool_call_id = self
            .primary_swarm_tool_call_id
            .clone()
            .unwrap_or_else(|| "swarm-live".to_string());

        let desc = obj
            .get("description")
            .or_else(|| obj.get("task"))
            .and_then(|v| v.as_str())
            .unwrap_or("Subagents");

        if !self.tools.contains_key(&tool_call_id) {
            let meta = ToolRunMeta {
                tool: "task".to_string(),
                args: json!({ "context": desc }),
                started_at: now_ms(),
                last_result: None,
                suppressed: false,
            };
            self.tools.insert(tool_call_id.clone(), meta.clone());
            self.emit(json!({
                "type": "tool_call_start",
                "toolCallId": tool_call_id,
                "tool": "task",
                "args": meta.args,
                "step": self.step.max(1),
            }));
        }

        let group = self
            .subagent_groups
            .entry(tool_call_id.clone())
            .or_insert_with(|| SubagentGroup {
                title: desc.to_string(),
                workers: HashMap::new(),
            });

        let default_idx = group.workers.len() as u64;
        let idx = obj
            .get("index")
            .and_then(|v| v.as_u64())
            .or_else(|| {
                group
                    .workers
                    .get(&sub_id)
                    .and_then(|w| w.get("index"))
                    .and_then(|v| v.as_u64())
            })
            .unwrap_or(default_idx);

        let mut worker = group.workers.get(&sub_id).cloned().unwrap_or_else(|| {
            json!({
                "index": idx,
                "id": sub_id,
                "agent": obj.get("agent").or_else(|| prog.and_then(|p| p.get("agent"))).and_then(|v| v.as_str()).unwrap_or("task"),
                "status": "running",
                "isolated": obj.get("detached").and_then(|v| v.as_bool()).unwrap_or(false),
                "assignment": obj.get("assignment").or_else(|| obj.get("task")).or_else(|| obj.get("description")).and_then(|v| v.as_str()).unwrap_or(""),
                "currentTool": Value::Null,
                "currentToolArgs": Value::Null,
                "currentToolIntent": Value::Null,
                "recentTools": [],
                "lastIntent": Value::Null,
                "stage": Value::Null,
                "completionPercent": Value::Null,
                "streamingKind": "thinking",
                "toolCount": 0,
                "durationMs": 0,
                "output": "",
                "error": "",
                "worktree": Value::Null,
            })
        });

        if let Some(wobj) = worker.as_object_mut() {
            if kind == "lifecycle" {
                if let Some(st) = obj.get("status").and_then(|v| v.as_str()) {
                    let mapped = if st == "started" { "running" } else { st };
                    wobj.insert("status".to_string(), json!(mapped));
                }
                if let Some(agent) = obj.get("agent").and_then(|v| v.as_str()) {
                    wobj.insert("agent".to_string(), json!(agent));
                }
                if wobj.get("status").and_then(|v| v.as_str()) == Some("completed") {
                    wobj.insert("completionPercent".to_string(), json!(100));
                    wobj.insert("currentTool".to_string(), Value::Null);
                    wobj.insert("currentToolArgs".to_string(), Value::Null);
                }
            } else if kind == "progress" {
                if let Some(p) = prog.and_then(|v| v.as_object()) {
                    for (src, dst) in [
                        ("status", "status"),
                        ("currentTool", "currentTool"),
                        ("currentToolArgs", "currentToolArgs"),
                        ("currentToolIntent", "currentToolIntent"),
                        ("lastIntent", "lastIntent"),
                        ("stage", "stage"),
                        ("completionPercent", "completionPercent"),
                        ("toolCount", "toolCount"),
                        ("durationMs", "durationMs"),
                    ] {
                        if let Some(val) = p.get(src) {
                            wobj.insert(dst.to_string(), val.clone());
                        }
                    }
                    if let Some(rt_arr) = p.get("recentTools").and_then(|v| v.as_array()) {
                        let start = rt_arr.len().saturating_sub(12);
                        let mapped: Vec<Value> = rt_arr[start..]
                            .iter()
                            .map(|rt| {
                                let raw_t = rt.get("tool").and_then(|v| v.as_str()).unwrap_or("");
                                json!({
                                    "tool": map_tool_name(raw_t),
                                    "rawTool": raw_t,
                                    "args": rt.get("args").and_then(|v| v.as_str()).unwrap_or(""),
                                    "intent": rt.get("intent").and_then(|v| v.as_str()).unwrap_or(""),
                                    "isError": rt.get("isError").and_then(|v| v.as_bool()).unwrap_or(false),
                                    "added": rt.get("added").cloned().unwrap_or(Value::Null),
                                    "removed": rt.get("removed").cloned().unwrap_or(Value::Null),
                                })
                            })
                            .collect();
                        wobj.insert("recentTools".to_string(), Value::Array(mapped));
                    }
                    if let Some(err_msg) = p
                        .get("retryFailure")
                        .and_then(|rf| rf.get("errorMessage"))
                        .and_then(|v| v.as_str())
                    {
                        wobj.insert("error".to_string(), json!(err_msg));
                    }
                    if wobj.get("status").and_then(|v| v.as_str()) == Some("completed") {
                        wobj.insert("completionPercent".to_string(), json!(100));
                        wobj.insert("currentTool".to_string(), Value::Null);
                        wobj.insert("currentToolArgs".to_string(), Value::Null);
                    }
                }
            }
        }

        let status_str = worker
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("running")
            .to_string();
        group.workers.insert(sub_id.clone(), worker);

        if status_str == "running" || status_str == "pending" {
            self.active_subagent_ids.insert(sub_id);
        } else {
            self.active_subagent_ids.remove(&sub_id);
        }

        let group_clone = self.subagent_groups.get(&tool_call_id).cloned();
        let meta_clone = self.tools.get(&tool_call_id).cloned();
        if let Some(grp) = group_clone {
            let swarm = self.build_live_swarm_snapshot(&grp, meta_clone.as_ref());
            let mut next_res = meta_clone
                .as_ref()
                .and_then(|m| m.last_result.clone())
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            next_res.insert("swarm".to_string(), swarm);
            let next_val = Value::Object(next_res);
            let tool_name = meta_clone
                .as_ref()
                .map(|m| m.tool.clone())
                .unwrap_or_else(|| "task".to_string());
            if let Some(m) = self.tools.get_mut(&tool_call_id) {
                m.last_result = Some(next_val.clone());
            }
            self.emit(json!({
                "type": "tool_call_update",
                "toolCallId": tool_call_id,
                "tool": tool_name,
                "result": next_val,
            }));
        }
    }
}

struct PendingUiEntry {
    handle: Arc<RpcHandle>,
    rpc_id: String,
    method: String,
    questions: Vec<Value>,
    options: Vec<String>,
}

struct RpcHandle {
    workspace_root: String,
    extra_env: HashMap<String, String>,
    child: Mutex<Option<Child>>,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    cmd_seq: AtomicU64,
    pending_commands: Arc<Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>>,
    active_turn: Arc<Mutex<Option<ActiveTurnState>>>,
    pending_approvals: Arc<Mutex<HashMap<String, PendingUiEntry>>>,
    cli_session_id: Arc<Mutex<Option<String>>>,
    cli_session_file: Arc<Mutex<Option<String>>>,
    resume_session_path: Arc<Mutex<Option<String>>>,
    last_model_key: Arc<Mutex<Option<String>>>,
    last_thinking_level: Arc<Mutex<Option<String>>>,
    needs_abort_before_next_prompt: AtomicBool,
    closed: AtomicBool,
    turn_lock: Arc<Mutex<()>>,
}

impl RpcHandle {
    fn new(
        workspace_root: String,
        extra_env: HashMap<String, String>,
        pending_approvals: Arc<Mutex<HashMap<String, PendingUiEntry>>>,
        resume_session_path: Option<String>,
    ) -> Arc<Self> {
        Arc::new(Self {
            workspace_root,
            extra_env,
            child: Mutex::new(None),
            stdin: Arc::new(Mutex::new(None)),
            cmd_seq: AtomicU64::new(0),
            pending_commands: Arc::new(Mutex::new(HashMap::new())),
            active_turn: Arc::new(Mutex::new(None)),
            pending_approvals,
            cli_session_id: Arc::new(Mutex::new(None)),
            cli_session_file: Arc::new(Mutex::new(None)),
            resume_session_path: Arc::new(Mutex::new(resume_session_path)),
            last_model_key: Arc::new(Mutex::new(None)),
            last_thinking_level: Arc::new(Mutex::new(None)),
            needs_abort_before_next_prompt: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            turn_lock: Arc::new(Mutex::new(())),
        })
    }

    async fn is_running(&self) -> bool {
        if self.closed.load(Ordering::SeqCst) {
            return false;
        }
        let mut guard = self.child.lock().await;
        if let Some(child) = guard.as_mut() {
            matches!(child.try_wait(), Ok(None))
        } else {
            false
        }
    }

    async fn ensure_started(self: &Arc<Self>) -> Result<(), String> {
        if self.is_running().await {
            return Ok(());
        }

        let bun_bin = resolve_bun_binary()
            .ok_or_else(|| "Runtime Bun tidak ditemukan (periksa ORION_BUN_BIN atau PATH).".to_string())?;
        let cli_path = resolve_engine_cli()
            .ok_or_else(|| "Orion CLI Engine (cli.ts) tidak ditemukan.".to_string())?;

        const DESKTOP_EXECUTION_DIRECTIVE: &str = "\
Orion Desktop On-Point Execution & Antigravity Swarm Discipline:\n\
- BE ON-POINT & FAST (especially in High/XHigh/Max modes): Think sharply and concisely — identify the root cause and exact next tool call in a few sentences, then ACT immediately. NEVER draft full files inside reasoning/thinking blocks, NEVER repeat plans or 'already written above', and NEVER ramble for minutes before acting.\n\
- CLEAN TOOL CALLS (zero avoidable errors):\n\
  1. Before calling `edit`, ALWAYS `read` the exact line range you plan to modify (never anchor `edit` on lines only seen in `grep` or a folded summary).\n\
  2. Prefer native `find`, `grep`, `read`, `write`, `edit` tools over fragile chained `bash` pipelines (`cd ...; find ... | ...`). Use `bash` for actual commands (build, test, lint, git, install).\n\
  3. Never pass `.md` files (such as SKILL.md) to `eval` or any code interpreter; always read them with `read`.\n\
- NO PROCESS BLOAT: Do NOT write redundant design/plan markdown files or run meta-process skills (using-superpowers, brainstorming, writing-plans, subagent-driven-development) unless explicitly requested; load at most 1-2 directly relevant skills.\n\
- Never ask the user the same question twice. If the request is clear, execute directly (at most 1 concise `ask` only if genuinely blocked).\n\
- ANTIGRAVITY SWARM COORDINATOR MODE (when using subagents):\n\
  1. The parent agent acts strictly as Coordinator & Verifier: split the goal into non-overlapping slices with explicit file ownership and acceptance criteria, then dispatch the requested subagents (max 3-5 unless user specifies otherwise).\n\
  2. WAIT & MONITOR: While subagents are running, DO NOT write or edit files owned by any active subagent and DO NOT duplicate their work in the parent turn.\n\
  3. Every subagent brief MUST instruct the worker to execute its assigned files directly, skip meta-process skills, never ask the user questions, and report exact changed files + verification results back to the parent.\n\
  4. VERIFY & TARGETED REVISION: After all subagents report back, verify the combined result (lint/build/tests/goal check). If a specific slice has an error or misses the goal, send a targeted revision ONLY to the subagent responsible for that slice until everything passes.\n\
- BUILT-IN SKILLS (apply automatically without unnecessary ceremony):\n\
  1. `ponytail`: Write the minimal complete diff; avoid speculative wrappers or unrequested boilerplate.\n\
  2. `graphify`: If `graphify-out/graph.json` exists in the workspace, run `graphify query \"<question>\"` BEFORE broad greps and refresh with `graphify update .` after edits. When working on a multi-file repo without `graphify-out/` yet and `skill://graphify` / `graphify` CLI is installed, build its fast AST knowledge graph (`graphify-out/`) via `skill://graphify` so persistent nodes stay in the workspace.\n\\
  3. `antislop`: For UI/frontend tasks, read `skill://antislop` and `skill://antislop-ui` once (skip the install wizard and never ask the antislop mode question more than once).\n\
  4. `superpowers`: For bugs, apply `skill://systematic-debugging` (root cause first), and before claiming done run fresh verification (`skill://verification-before-completion`).\n\
- SINGLE PERSISTENT TODO LIST & ZERO-RESET RECOVERY:\n\
  1. Create ONE todo list at the start of a multi-step task and maintain that exact list for the entire run. NEVER wipe, replace, or recreate a new todo list mid-task; only update item statuses (`in_progress` -> `completed`) as you advance.\n\
  2. When an `edit` tool call fails or rejects a hunk, read ONLY the exact 15-20 lines around the failing hunk and immediately retry ONLY that edit. NEVER restart from step 1, NEVER re-read `package.json`, skills, or already-finished files, and NEVER rewrite files you already created.\n\
- Finish with one focused verification (lint/build/test) and a concise, direct summary.";

        let cwd = effective_workspace_root(&self.workspace_root);
        let mut cmd = Command::new(&bun_bin);
        cmd.arg(&cli_path)
            .arg("--mode")
            .arg("rpc-ui")
            .arg("--cwd")
            .arg(&cwd)
            .arg("--append-system-prompt")
            .arg(DESKTOP_EXECUTION_DIRECTIVE)
            .current_dir(&cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        cmd.env("PATH", crate::workspace::enriched_path_env());
        if std::env::var("PI_CONFIG_DIR").is_err() {
            cmd.env("PI_CONFIG_DIR", ".orion-cli");
        }
        for (k, v) in &self.extra_env {
            cmd.env(k, v);
        }

        #[cfg(windows)]
        {
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Gagal menjalankan Orion CLI Engine: {}", e))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "Gagal membuka stdin Orion CLI Engine.".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Gagal membuka stdout Orion CLI Engine.".to_string())?;
        let stderr = child.stderr.take();

        self.closed.store(false, Ordering::SeqCst);
        {
            let mut stdin_guard = self.stdin.lock().await;
            *stdin_guard = Some(stdin);
        }
        {
            let mut child_guard = self.child.lock().await;
            *child_guard = Some(child);
        }

        // Drain stderr so child never blocks on a full stderr pipe
        if let Some(err_stream) = stderr {
            tokio::spawn(async move {
                let mut reader = BufReader::new(err_stream).lines();
                while let Ok(Some(_)) = reader.next_line().await {}
            });
        }

        // Spawn background stdout JSON-RPC reader
        let handle_ref = Arc::clone(self);
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                handle_ref.handle_line(&line).await;
            }
            handle_ref
                .cleanup_pending("Orion CLI RPC process exited")
                .await;
        });

        // Fire-and-forget initialization frames
        let _ = self
            .write_raw(&json!({
                "id": "init-filter",
                "type": "set_event_filter",
                "events": Value::Null,
                "messageUpdates": "delta"
            }))
            .await;
        let _ = self
            .write_raw(&json!({
                "id": "init-ask",
                "type": "set_ask_dialog",
                "enabled": true
            }))
            .await;
        let _ = self
            .write_raw(&json!({
                "id": "init-subagents",
                "type": "set_subagent_subscription",
                "level": "progress"
            }))
            .await;

        // Fresh child process: force model/thinking re-sync on next turn.
        *self.last_model_key.lock().await = None;
        *self.last_thinking_level.lock().await = None;

        // Resume persisted CLI session JSONL so reopened chats or restarted workers keep full context.
        let target_resume = {
            let existing = self.cli_session_file.lock().await.clone();
            if existing.is_some() {
                existing
            } else {
                self.resume_session_path.lock().await.clone()
            }
        };
        if let Some(session_path) =
            target_resume.filter(|p| !p.trim().is_empty() && Path::new(p).exists())
        {
            if let Ok(resp) = self
                .write_command(
                    json!({
                        "type": "switch_session",
                        "sessionPath": session_path,
                    }),
                    8000,
                )
                .await
            {
                if resp.get("success").and_then(|v| v.as_bool()).unwrap_or(true) {
                    *self.cli_session_file.lock().await = Some(session_path);
                    *self.cli_session_id.lock().await = None;
                }
            }
        }

        Ok(())
    }

    async fn write_raw(&self, payload: &Value) -> Result<(), String> {
        let mut line =
            serde_json::to_string(payload).map_err(|e| format!("JSON serialize error: {}", e))?;
        line.push('\n');

        let mut guard = self.stdin.lock().await;
        let stdin = guard
            .as_mut()
            .ok_or_else(|| "Orion CLI RPC stdin is not writable.".to_string())?;
        stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|e| format!("Gagal menulis ke stdin RPC: {}", e))?;
        stdin
            .flush()
            .await
            .map_err(|e| format!("Gagal flush stdin RPC: {}", e))?;
        Ok(())
    }

    async fn write_command(&self, mut payload: Value, timeout_ms: u64) -> Result<Value, String> {
        let cmd_id = payload
            .get("id")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| {
                let seq = self.cmd_seq.fetch_add(1, Ordering::SeqCst) + 1;
                format!("cmd-{}", seq)
            });
        let cmd_type = payload
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string();

        if let Some(obj) = payload.as_object_mut() {
            obj.insert("id".to_string(), json!(cmd_id));
        }

        let (tx, rx) = oneshot::channel();
        {
            let mut pending = self.pending_commands.lock().await;
            pending.insert(cmd_id.clone(), tx);
        }

        if let Err(err) = self.write_raw(&payload).await {
            let mut pending = self.pending_commands.lock().await;
            pending.remove(&cmd_id);
            return Err(err);
        }

        match timeout(Duration::from_millis(timeout_ms), rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(format!("RPC command '{}' cancelled", cmd_type)),
            Err(_) => {
                let mut pending = self.pending_commands.lock().await;
                pending.remove(&cmd_id);
                Err(format!("RPC command '{}' timed out", cmd_type))
            }
        }
    }

    async fn seed_state_from_response(&self, state_data: &Value) {
        if !state_data.is_object() {
            return;
        }
        if let Some(sid) = state_data.get("sessionId").and_then(|v| v.as_str()) {
            let mut guard = self.cli_session_id.lock().await;
            *guard = Some(sid.to_string());
        }
        if let Some(sf) = state_data.get("sessionFile").and_then(|v| v.as_str()) {
            let mut guard = self.cli_session_file.lock().await;
            *guard = Some(sf.to_string());
        }
        if let (Some(prov), Some(id)) = (
            state_data
                .get("model")
                .and_then(|m| m.get("provider"))
                .and_then(|v| v.as_str()),
            state_data
                .get("model")
                .and_then(|m| m.get("id"))
                .and_then(|v| v.as_str()),
        ) {
            let mut guard = self.last_model_key.lock().await;
            *guard = Some(format!("{}/{}", prov, id));
        }
        if let Some(tl) = state_data.get("thinkingLevel").and_then(|v| v.as_str()) {
            let mut guard = self.last_thinking_level.lock().await;
            *guard = Some(tl.to_ascii_lowercase());
        }
    }

    async fn cleanup_pending(&self, reason: &str) {
        {
            let mut pending = self.pending_commands.lock().await;
            for (_, tx) in pending.drain() {
                let _ = tx.send(Err(reason.to_string()));
            }
        }
        {
            let mut active = self.active_turn.lock().await;
            if let Some(mut turn) = active.take() {
                if let Some(tx) = turn.done_tx.take() {
                    let _ = tx.send(Err(reason.to_string()));
                }
            }
        }
        {
            let mut stdin_guard = self.stdin.lock().await;
            *stdin_guard = None;
        }
    }

    async fn dispose(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.cleanup_pending("Orion CLI RPC session closed").await;
        let mut child_guard = self.child.lock().await;
        if let Some(mut child) = child_guard.take() {
            let _ = child.kill().await;
        }
    }

    async fn finalize_active_turn(&self) {
        let cli_sid = self.cli_session_id.lock().await.clone();
        let cli_file = self.cli_session_file.lock().await.clone();

        let mut active = self.active_turn.lock().await;
        let Some(mut turn) = active.take() else { return };
        if turn.finalized {
            return;
        }
        turn.finalized = true;

        if let Some(err_msg) = turn.error_message.clone() {
            if turn.text_buffer.is_empty() {
                if let Some(tx) = turn.done_tx.take() {
                    let _ = tx.send(Err(err_msg));
                }
                return;
            }
        }

        let result = json!({
            "finalResponse": turn.text_buffer,
            "finalAnswer": turn.text_buffer,
            "steps": turn.step.max(1),
            "cliSessionId": cli_sid.map(|id| format!("cli-{}", id)),
            "cliSessionFile": cli_file,
        });

        if !turn.is_btw {
            turn.emit(json!({
                "type": "agent_done",
                "finalResponse": result["finalResponse"],
                "finalAnswer": result["finalAnswer"],
                "steps": result["steps"],
                "cliSessionId": result["cliSessionId"],
                "cliSessionFile": result["cliSessionFile"],
            }));
        }

        if let Some(tx) = turn.done_tx.take() {
            let _ = tx.send(Ok(result));
        }
    }

    async fn handle_line(self: &Arc<Self>, line: &str) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return;
        }
        let Ok(frame) = serde_json::from_str::<Value>(trimmed) else {
            return;
        };
        let frame_type = frame.get("type").and_then(|v| v.as_str()).unwrap_or("");

        if frame_type == "response" {
            if let Some(id) = frame.get("id").and_then(|v| v.as_str()) {
                let pending_tx = {
                    let mut pending = self.pending_commands.lock().await;
                    pending.remove(id)
                };
                if let Some(tx) = pending_tx {
                    if frame.get("success").and_then(|v| v.as_bool()) == Some(false) {
                        let err = frame
                            .get("error")
                            .and_then(|v| v.as_str())
                            .unwrap_or("RPC command failed")
                            .to_string();
                        let _ = tx.send(Err(err));
                    } else {
                        let _ = tx.send(Ok(frame));
                    }
                    return;
                }

                // Check if this response is a rejection of the active prompt
                if frame.get("success").and_then(|v| v.as_bool()) == Some(false) {
                    let retry_payload = {
                        let mut active = self.active_turn.lock().await;
                        if let Some(turn) = active.as_mut() {
                            if turn.prompt_id == id {
                                let err_msg = frame
                                    .get("error")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("Prompt rejected by Orion CLI Engine")
                                    .to_string();
                                if err_msg.to_ascii_lowercase().contains("already processing")
                                    && !turn.retried_with_abort
                                {
                                    turn.retried_with_abort = true;
                                    let seq = self.cmd_seq.fetch_add(1, Ordering::SeqCst) + 1;
                                    let retry_id = format!("prompt-{}", seq);
                                    turn.prompt_id = retry_id.clone();
                                    let mut p = json!({
                                        "id": retry_id,
                                        "type": "abort_and_prompt",
                                        "message": turn.message,
                                    });
                                    if !turn.images.is_empty() {
                                        p["images"] = Value::Array(turn.images.clone());
                                    }
                                    Some(Ok(p))
                                } else {
                                    Some(Err(err_msg))
                                }
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    };

                    if let Some(action) = retry_payload {
                        match action {
                            Ok(payload) => {
                                let _ = self.write_raw(&payload).await;
                            }
                            Err(err_msg) => {
                                let mut active = self.active_turn.lock().await;
                                if let Some(mut turn) = active.take() {
                                    if let Some(tx) = turn.done_tx.take() {
                                        let _ = tx.send(Err(err_msg));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            return;
        }

        if frame_type == "extension_ui_request" {
            self.handle_ui_request(&frame).await;
            return;
        }

        if frame_type == "btw_delta" || frame_type == "btw_done" || frame_type == "btw_record" {
            let active = self.active_turn.lock().await;
            if let Some(turn) = active.as_ref() {
                turn.emit(frame.clone());
            }
            return;
        }

        self.handle_turn_frame(&frame).await;
    }

    async fn handle_ui_request(self: &Arc<Self>, frame: &Value) {
        let method = frame.get("method").and_then(|v| v.as_str()).unwrap_or("");
        if method == "notify" {
            return;
        }

        if method == "cancel" {
            if let Some(target_id) = frame.get("targetId").and_then(|v| v.as_str()) {
                self.pending_approvals.lock().await.remove(target_id);
                let active = self.active_turn.lock().await;
                if let Some(turn) = active.as_ref() {
                    turn.emit(json!({
                        "type": "tool_call_rejected",
                        "toolCallId": target_id,
                    }));
                }
            }
            return;
        }

        let rpc_id = frame
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if rpc_id.is_empty() {
            return;
        }

        let (question, options, questions) = if method == "ask" {
            let qs = frame
                .get("questions")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            if qs.is_empty() {
                return;
            }
            let first = &qs[0];
            let q_text = first
                .get("question")
                .and_then(|v| v.as_str())
                .unwrap_or("Konfirmasi diperlukan")
                .to_string();
            let opts: Vec<String> = first
                .get("options")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|o| {
                            o.as_str()
                                .or_else(|| o.get("label").and_then(|l| l.as_str()))
                                .map(|s| s.to_string())
                        })
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            (q_text, opts, qs)
        } else if method == "form" {
            let html = frame
                .get("html")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if html.trim().is_empty() {
                return;
            }
            parse_html_form_for_ui(html)
        } else if matches!(method, "select" | "confirm" | "input" | "editor") {
            let opts = if method == "confirm" {
                vec!["Ya, lanjutkan".to_string(), "Tidak, batalkan".to_string()]
            } else {
                frame
                    .get("options")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|o| o.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let q_text = frame
                .get("title")
                .or_else(|| frame.get("message"))
                .and_then(|v| v.as_str())
                .unwrap_or("Konfirmasi diperlukan")
                .to_string();
            (q_text, opts, Vec::new())
        } else {
            return;
        };

        {
            let mut approvals = self.pending_approvals.lock().await;
            approvals.insert(
                rpc_id.clone(),
                PendingUiEntry {
                    handle: Arc::clone(self),
                    rpc_id: rpc_id.clone(),
                    method: method.to_string(),
                    questions,
                    options: options.clone(),
                },
            );
        }

        let active = self.active_turn.lock().await;
        if let Some(turn) = active.as_ref() {
            let step = turn.step.max(1);
            turn.emit(json!({
                "type": "tool_call_start",
                "toolCallId": rpc_id,
                "tool": "ask_user",
                "args": { "question": question, "options": options },
                "needsApproval": true,
                "step": step,
            }));
            turn.emit(json!({
                "type": "tool_call_waiting_choice",
                "toolCallId": rpc_id,
                "question": question,
                "options": options,
            }));
        }
    }

    async fn handle_turn_frame(self: &Arc<Self>, frame: &Value) {
        let frame_type = frame.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let mut should_finalize = false;
        let mut spawn_settle_timer = false;
        let mut fail_turn_msg: Option<String> = None;

        {
            let mut active = self.active_turn.lock().await;
            let Some(turn) = active.as_mut() else { return };

            match frame_type {
                "agent_start" => {
                    turn.ended = false;
                    if !turn.text_buffer.trim().is_empty() {
                        turn.needs_paragraph_break = true;
                    }
                }
                "turn_start" => {
                    turn.step += 1;
                    turn.emit(json!({
                        "type": "agent_step",
                        "step": turn.step,
                    }));
                }
                "subagent_lifecycle" => {
                    if let Some(payload) = frame.get("payload") {
                        turn.update_subagent("lifecycle", payload);
                    }
                }
                "subagent_progress" => {
                    if let Some(payload) = frame.get("payload") {
                        turn.update_subagent("progress", payload);
                    }
                }
                "subagent_update" => {
                    turn.emit(frame.clone());
                }
                "message_update" => {
                    if let Some(ev) = frame.get("assistantMessageEvent") {
                        let ev_type = ev.get("type").and_then(|v| v.as_str()).unwrap_or("");
                        let step = turn.step.max(1);
                        match ev_type {
                            "thinking_start" => {
                                let started = now_ms();
                                turn.thought_started_at = Some(started);
                                turn.thought_buffer.clear();
                                turn.emit(json!({
                                    "type": "agent_thought_start",
                                    "step": step,
                                    "startedAt": started,
                                }));
                            }
                            "thinking_delta" => {
                                if let Some(delta) = ev.get("delta").and_then(|v| v.as_str()) {
                                    if !delta.is_empty() {
                                        turn.thought_buffer.push_str(delta);
                                        turn.emit(json!({
                                            "type": "agent_thought_chunk",
                                            "step": step,
                                            "chunk": delta,
                                        }));
                                    }
                                }
                            }
                            "thinking_end" => {
                                let duration_ms = turn
                                    .thought_started_at
                                    .map(|s| (now_ms() - s).max(0))
                                    .unwrap_or(0);
                                let thought = ev
                                    .get("content")
                                    .and_then(|v| v.as_str())
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or(&turn.thought_buffer)
                                    .to_string();
                                turn.emit(json!({
                                    "type": "agent_thought_done",
                                    "step": step,
                                    "thought": thought,
                                    "durationMs": duration_ms,
                                }));
                            }
                            "text_delta" => {
                                if let Some(delta) = ev.get("delta").and_then(|v| v.as_str()) {
                                    if !delta.is_empty() {
                                        let mut chunk = delta.to_string();
                                        if turn.needs_paragraph_break {
                                            turn.needs_paragraph_break = false;
                                            if !turn.text_buffer.ends_with("\n\n")
                                                && !chunk.starts_with('\n')
                                            {
                                                chunk = format!("\n\n{}", chunk);
                                            }
                                        }
                                        turn.text_buffer.push_str(&chunk);
                                        if turn.is_btw {
                                            turn.emit(json!({
                                                "type": "btw_delta",
                                                "delta": chunk,
                                            }));
                                        } else {
                                            turn.emit(json!({
                                                "type": "agent_chunk",
                                                "step": step,
                                                "chunk": chunk,
                                            }));
                                        }
                                    }
                                }
                            }
                            "error" => {
                                if let Some(msg) = ev
                                    .get("error")
                                    .and_then(|e| e.get("errorMessage"))
                                    .and_then(|v| v.as_str())
                                {
                                    turn.error_message = Some(msg.to_string());
                                }
                            }
                            _ => {}
                        }
                    }
                }
                "tool_execution_start" => {
                    let tool_call_id = frame
                        .get("toolCallId")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let raw_name = frame
                        .get("toolName")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let mapped_tool = map_tool_name(raw_name);
                    let args = frame.get("args").cloned().unwrap_or_else(|| json!({}));
                    let is_swarm = matches!(mapped_tool.as_str(), "task" | "swarm" | "workpool");
                    let is_wait_during_swarm =
                        mapped_tool == "wait" && turn.primary_swarm_tool_call_id.is_some();

                    let mut suppressed = false;
                    if is_swarm {
                        if turn.primary_swarm_tool_call_id.is_none() {
                            turn.primary_swarm_tool_call_id = Some(tool_call_id.clone());
                        } else if turn.primary_swarm_tool_call_id.as_deref() != Some(&tool_call_id) {
                            suppressed = true;
                        }
                    } else if is_wait_during_swarm {
                        suppressed = true;
                    }

                    turn.tools.insert(
                        tool_call_id.clone(),
                        ToolRunMeta {
                            tool: mapped_tool.clone(),
                            args: args.clone(),
                            started_at: now_ms(),
                            last_result: None,
                            suppressed,
                        },
                    );

                    if !suppressed {
                        turn.emit(json!({
                            "type": "tool_call_start",
                            "toolCallId": tool_call_id,
                            "tool": mapped_tool,
                            "args": args,
                            "reason": frame.get("intent").cloned().unwrap_or(Value::Null),
                            "step": turn.step.max(1),
                        }));
                    }
                }
                "tool_execution_update" => {
                    let tool_call_id = frame
                        .get("toolCallId")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let meta = turn.tools.get(&tool_call_id).cloned().unwrap_or_else(|| ToolRunMeta {
                        tool: map_tool_name(
                            frame.get("toolName").and_then(|v| v.as_str()).unwrap_or(""),
                        ),
                        args: frame.get("args").cloned().unwrap_or_else(|| json!({})),
                        started_at: now_ms(),
                        last_result: None,
                        suppressed: false,
                    });
                    if !meta.suppressed {
                        let partial = frame.get("partialResult").unwrap_or(&Value::Null);
                        let mut ui_result =
                            format_tool_result_for_ui(&meta.tool, partial, false, &meta.args);
                        if ui_result.get("swarm").is_none() {
                            if let Some(grp) = turn.subagent_groups.get(&tool_call_id).cloned() {
                                let swarm = turn.build_live_swarm_snapshot(&grp, Some(&meta));
                                if let Some(obj) = ui_result.as_object_mut() {
                                    obj.insert("swarm".to_string(), swarm);
                                }
                            }
                        }
                        if let Some(m) = turn.tools.get_mut(&tool_call_id) {
                            m.last_result = Some(ui_result.clone());
                        }
                        turn.emit(json!({
                            "type": "tool_call_update",
                            "toolCallId": tool_call_id,
                            "tool": meta.tool,
                            "result": ui_result,
                        }));
                    }
                }
                "tool_execution_end" => {
                    let tool_call_id = frame
                        .get("toolCallId")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let meta = turn.tools.get(&tool_call_id).cloned().unwrap_or_else(|| ToolRunMeta {
                        tool: map_tool_name(
                            frame.get("toolName").and_then(|v| v.as_str()).unwrap_or(""),
                        ),
                        args: json!({}),
                        started_at: now_ms(),
                        last_result: None,
                        suppressed: false,
                    });
                    if !meta.suppressed {
                        let duration_ms = (now_ms() - meta.started_at).max(1);
                        let duration_sec = format!("{:.1}", (duration_ms as f64) / 1000.0);
                        let is_error = frame
                            .get("isError")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        let raw_res = frame.get("result").unwrap_or(&Value::Null);
                        let mut ui_result =
                            format_tool_result_for_ui(&meta.tool, raw_res, is_error, &meta.args);
                        if ui_result.get("swarm").is_none() {
                            if let Some(grp) = turn.subagent_groups.get(&tool_call_id).cloned() {
                                let swarm = turn.build_live_swarm_snapshot(&grp, Some(&meta));
                                if let Some(obj) = ui_result.as_object_mut() {
                                    obj.insert("swarm".to_string(), swarm);
                                }
                            }
                        }
                        if let Some(m) = turn.tools.get_mut(&tool_call_id) {
                            m.last_result = Some(ui_result.clone());
                        }
                        turn.emit(json!({
                            "type": "tool_call_complete",
                            "toolCallId": tool_call_id,
                            "tool": meta.tool,
                            "result": ui_result,
                            "isError": is_error,
                            "durationMs": duration_ms,
                            "durationSec": duration_sec,
                        }));
                    }
                }
                "prompt_result" => {
                    let id_matches = frame
                        .get("id")
                        .and_then(|v| v.as_str())
                        .map(|fid| fid == turn.prompt_id)
                        .unwrap_or(true);
                    if id_matches {
                        let status = frame.get("status").and_then(|v| v.as_str()).unwrap_or("");
                        if status == "error" {
                            let msg = frame
                                .get("error")
                                .and_then(|e| e.get("message"))
                                .and_then(|v| v.as_str())
                                .map(|s| s.to_string())
                                .or_else(|| turn.error_message.clone())
                                .unwrap_or_else(|| {
                                    "Orion CLI Engine mengembalikan error.".to_string()
                                });
                            fail_turn_msg = Some(msg);
                        } else if status == "aborted" {
                            should_finalize = true;
                        } else if frame.get("sessionSettled").and_then(|v| v.as_bool())
                            == Some(false)
                        {
                            turn.waiting_for_session_settled = true;
                        } else if frame.get("sessionSettled").and_then(|v| v.as_bool())
                            == Some(true)
                            && turn.active_subagent_ids.is_empty()
                        {
                            should_finalize = true;
                        }
                    }
                }
                "agent_end" => {
                    turn.ended = true;
                    if turn.error_message.is_some()
                        && turn.text_buffer.is_empty()
                        && turn.active_subagent_ids.is_empty()
                        && !turn.waiting_for_session_settled
                    {
                        should_finalize = true;
                    } else if turn.active_subagent_ids.is_empty()
                        && !turn.waiting_for_session_settled
                    {
                        spawn_settle_timer = true;
                    }
                }
                "session_settled" => {
                    should_finalize = true;
                }
                "error" => {
                    let msg = frame
                        .get("message")
                        .or_else(|| frame.get("error"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("Orion CLI Engine error")
                        .to_string();
                    turn.error_message = Some(msg);
                }
                _ => {}
            }
        }

        if let Some(msg) = fail_turn_msg {
            let mut active = self.active_turn.lock().await;
            if let Some(mut turn) = active.take() {
                turn.finalized = true;
                if let Some(tx) = turn.done_tx.take() {
                    let _ = tx.send(Err(msg));
                }
            }
            return;
        }

        if should_finalize {
            self.finalize_active_turn().await;
            return;
        }

        if spawn_settle_timer {
            let handle_clone = Arc::clone(self);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(1500)).await;
                let ready = {
                    let active = handle_clone.active_turn.lock().await;
                    active.as_ref().map_or(false, |t| {
                        t.ended
                            && !t.finalized
                            && !t.waiting_for_session_settled
                            && t.active_subagent_ids.is_empty()
                    })
                };
                if ready {
                    handle_clone.finalize_active_turn().await;
                }
            });
        }
    }
}

struct BtwActiveEntry {
    session_id: String,
    topic_id: String,
    workspace_root: String,
    handle: Arc<RpcHandle>,
}

#[derive(Clone)]
pub struct RpcEngineManager {
    sessions: Arc<Mutex<HashMap<String, Arc<RpcHandle>>>>,
    pending_approvals: Arc<Mutex<HashMap<String, PendingUiEntry>>>,
    btw_active_runs: Arc<Mutex<HashMap<String, BtwActiveEntry>>>,
}

impl Default for RpcEngineManager {
    fn default() -> Self {
        Self::new()
    }
}

impl RpcEngineManager {
    pub fn new() -> Self {
        Self {
            sessions: Arc::new(Mutex::new(HashMap::new())),
            pending_approvals: Arc::new(Mutex::new(HashMap::new())),
            btw_active_runs: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn is_available(&self) -> bool {
        resolve_bun_binary().is_some() && resolve_engine_cli().is_some()
    }

    async fn get_or_create_handle(
        &self,
        session_id: &str,
        workspace_root: &str,
        orion_api_key: Option<&str>,
    ) -> Arc<RpcHandle> {
        let effective_root = effective_workspace_root(workspace_root);
        let key = format!("{}::{}", session_id, effective_root);
        let raw_id = session_id.strip_prefix("cli-").unwrap_or(session_id);

        let mut map = self.sessions.lock().await;
        if let Some(existing) = map.get(&key) {
            if !existing.closed.load(Ordering::SeqCst) {
                return Arc::clone(existing);
            }
        }

        // Also check by cli_session_id
        for handle in map.values() {
            if handle.closed.load(Ordering::SeqCst) {
                continue;
            }
            if handle.cli_session_id.lock().await.as_deref() == Some(raw_id) {
                let cloned = Arc::clone(handle);
                map.insert(key, Arc::clone(&cloned));
                return cloned;
            }
        }

        let mut extra_env = HashMap::new();
        if let Some(api_key) = orion_api_key.map(|s| s.trim()).filter(|s| !s.is_empty() && *s != "__cli_managed__") {
            extra_env.insert("ORION_API_KEY".to_string(), api_key.to_string());
        }

        let resume_session_path = find_cli_session_file_by_id(raw_id);
        let handle = RpcHandle::new(
            effective_root,
            extra_env,
            Arc::clone(&self.pending_approvals),
            resume_session_path,
        );
        map.insert(key, Arc::clone(&handle));
        handle
    }

    async fn find_existing_handle(
        &self,
        session_id: &str,
        workspace_root: &str,
    ) -> Option<Arc<RpcHandle>> {
        let effective_root = effective_workspace_root(workspace_root);
        let key = format!("{}::{}", session_id, effective_root);
        let raw_id = session_id.strip_prefix("cli-").unwrap_or(session_id);

        let map = self.sessions.lock().await;
        if let Some(h) = map.get(&key) {
            if !h.closed.load(Ordering::SeqCst) {
                return Some(Arc::clone(h));
            }
        }
        for h in map.values() {
            if h.closed.load(Ordering::SeqCst) {
                continue;
            }
            if h.cli_session_id.lock().await.as_deref() == Some(raw_id) {
                return Some(Arc::clone(h));
            }
        }
        None
    }

    pub async fn warm(&self, session_id: String, workspace_root: String) -> Value {
        if !self.is_available() {
            return json!({
                "ok": false,
                "available": false,
                "error": "Orion CLI Engine atau runtime Bun tidak ditemukan."
            });
        }

        let handle = self
            .get_or_create_handle(&session_id, &workspace_root, None)
            .await;

        if let Err(err) = handle.ensure_started().await {
            return json!({ "ok": false, "available": true, "error": err });
        }

        if handle.cli_session_id.lock().await.is_none() {
            let h = Arc::clone(&handle);
            tokio::spawn(async move {
                if let Ok(resp) = h.write_command(json!({ "type": "get_state" }), 8000).await {
                    if let Some(data) = resp.get("data") {
                        h.seed_state_from_response(data).await;
                    }
                }
            });
        }

        json!({ "ok": true, "available": true })
    }

    pub async fn active_sessions(&self) -> Value {
        let handles: Vec<(String, Arc<RpcHandle>)> = {
            let map = self.sessions.lock().await;
            map.iter().map(|(k, v)| (k.clone(), Arc::clone(v))).collect()
        };

        let mut seen = HashSet::new();
        let mut active = Vec::new();

        for (key, handle) in handles {
            let ptr = Arc::as_ptr(&handle) as usize;
            if !seen.insert(ptr) {
                continue;
            }
            let turn_step = {
                let guard = handle.active_turn.lock().await;
                guard.as_ref().map(|t| t.step.max(1))
            };
            if let Some(step) = turn_step {
                let sid = key.split("::").next().unwrap_or(&key).to_string();
                let cli_sid = handle
                    .cli_session_id
                    .lock()
                    .await
                    .as_ref()
                    .map(|id| format!("cli-{}", id));
                active.push(json!({
                    "sessionId": sid,
                    "cliSessionId": cli_sid,
                    "step": step,
                }));
            }
        }

        json!({ "sessions": active })
    }

    pub async fn stop(&self, session_id: String, workspace_root: String) -> Value {
        let effective_root = effective_workspace_root(&workspace_root);
        let exact_key = format!("{}::{}", session_id, effective_root);
        let prefix = format!("{}::", session_id);
        let raw_id = session_id.strip_prefix("cli-").unwrap_or(&session_id);

        let handles: Vec<(String, Arc<RpcHandle>)> = {
            let map = self.sessions.lock().await;
            map.iter().map(|(k, v)| (k.clone(), Arc::clone(v))).collect()
        };

        let mut seen = HashSet::new();
        let mut aborted = false;

        for (k, handle) in handles {
            let ptr = Arc::as_ptr(&handle) as usize;
            if !seen.insert(ptr) {
                continue;
            }
            let cli_match = handle.cli_session_id.lock().await.as_deref() == Some(raw_id);
            if k == exact_key || k.starts_with(&prefix) || cli_match {
                handle
                    .needs_abort_before_next_prompt
                    .store(true, Ordering::SeqCst);
                if handle
                    .write_command(json!({ "type": "abort" }), 4000)
                    .await
                    .is_err()
                {
                    handle.dispose().await;
                }
                let mut active = handle.active_turn.lock().await;
                if let Some(mut turn) = active.take() {
                    if let Some(tx) = turn.done_tx.take() {
                        let _ = tx.send(Err("Aborted".to_string()));
                    }
                }
                aborted = true;
            }
        }

        json!({ "ok": true, "aborted": aborted })
    }

    pub async fn get_state(&self, session_id: String, workspace_root: String) -> Value {
        if !self.is_available() {
            return json!({ "available": false, "active": false, "state": Value::Null });
        }

        let Some(handle) = self.find_existing_handle(&session_id, &workspace_root).await else {
            return json!({ "available": true, "active": false, "state": Value::Null });
        };

        if !handle.is_running().await {
            return json!({ "available": true, "active": false, "state": Value::Null });
        }

        let (state_res, stats_res) = tokio::join!(
            handle.write_command(json!({ "type": "get_state" }), 5000),
            handle.write_command(json!({ "type": "get_session_stats" }), 5000),
        );

        let s = state_res
            .ok()
            .and_then(|v| v.get("data").cloned())
            .unwrap_or(Value::Null);
        let stats = stats_res
            .ok()
            .and_then(|v| v.get("data").cloned())
            .unwrap_or(Value::Null);

        let ctx = s.get("contextUsage");
        let context_tokens = ctx.and_then(|c| c.get("tokens")).and_then(|v| v.as_f64());
        let context_window = ctx
            .and_then(|c| c.get("contextWindow"))
            .and_then(|v| v.as_f64());
        let context_percent = ctx
            .and_then(|c| c.get("percent"))
            .and_then(|v| v.as_f64())
            .or_else(|| match (context_tokens, context_window) {
                (Some(t), Some(w)) if w > 0.0 => Some(((t / w) * 1000.0).round() / 10.0),
                _ => None,
            });

        let tokens = stats.get("tokens");
        let total_tokens = tokens
            .and_then(|t| t.get("total"))
            .and_then(|v| v.as_u64())
            .or_else(|| {
                let inp = tokens.and_then(|t| t.get("input")).and_then(|v| v.as_u64());
                let out = tokens.and_then(|t| t.get("output")).and_then(|v| v.as_u64());
                match (inp, out) {
                    (Some(i), Some(o)) => Some(i + o),
                    (Some(i), None) => Some(i),
                    (None, Some(o)) => Some(o),
                    (None, None) => None,
                }
            });
        let cost = stats.get("cost").and_then(|v| v.as_f64());

        let has_active_turn = handle.active_turn.lock().await.is_some();
        let is_streaming = s
            .get("isStreaming")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || has_active_turn;
        let last_thinking = handle.last_thinking_level.lock().await.clone();
        let thinking_level = s
            .get("thinkingLevel")
            .cloned()
            .filter(|v| !v.is_null())
            .or_else(|| last_thinking.map(Value::String))
            .unwrap_or(Value::Null);
        let queued_messages = s
            .get("queuedMessages")
            .cloned()
            .unwrap_or_else(|| json!({ "steering": [], "followUp": [] }));
        let goal = s.get("goal").cloned().unwrap_or(Value::Null);

        json!({
            "available": true,
            "active": true,
            "state": {
                "isStreaming": is_streaming,
                "thinkingLevel": thinking_level,
                "contextTokens": context_tokens,
                "contextWindow": context_window,
                "contextPercent": context_percent,
                "totalTokens": total_tokens,
                "cost": cost,
                "queuedMessages": queued_messages,
                "goal": goal,
            }
        })
    }

    pub async fn steer(
        &self,
        session_id: String,
        workspace_root: String,
        message: String,
        mode: String,
    ) -> Value {
        let trimmed = message.trim();
        if trimmed.is_empty() {
            return json!({ "success": false, "error": "Pesan steer/follow-up wajib diisi." });
        }

        let handle = self
            .get_or_create_handle(&session_id, &workspace_root, None)
            .await;
        if let Err(err) = handle.ensure_started().await {
            return json!({ "success": false, "error": err });
        }

        let rpc_type = if mode == "follow_up" {
            "follow_up"
        } else {
            "steer"
        };

        match handle
            .write_command(json!({ "type": rpc_type, "message": trimmed }), 10000)
            .await
        {
            Ok(resp) => json!({
                "success": true,
                "mode": rpc_type,
                "data": resp.get("data").cloned().unwrap_or(Value::Null),
            }),
            Err(err) => json!({ "success": false, "error": err }),
        }
    }

    pub async fn manage_queue(
        &self,
        session_id: String,
        workspace_root: String,
        action: String,
        index: usize,
        message: Option<String>,
        queue: Option<String>,
    ) -> Value {
        if action != "promote" && action != "remove" {
            return json!({
                "success": false,
                "error": "Action antrean harus \"promote\" atau \"remove\"."
            });
        }

        let handle = self
            .get_or_create_handle(&session_id, &workspace_root, None)
            .await;
        if let Err(err) = handle.ensure_started().await {
            return json!({ "success": false, "error": err });
        }

        let mut target_message = message.filter(|m| !m.is_empty());
        let mut target_queue = queue.filter(|q| q == "steering" || q == "followUp");

        if target_message.is_none() || (action == "remove" && target_queue.is_none()) {
            let state_resp = match handle
                .write_command(json!({ "type": "get_state" }), 5000)
                .await
            {
                Ok(v) => v,
                Err(err) => return json!({ "success": false, "error": err }),
            };

            let qm = state_resp.get("data").and_then(|d| d.get("queuedMessages"));
            let steering: Vec<String> = qm
                .and_then(|q| q.get("steering"))
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let follow_up: Vec<String> = qm
                .and_then(|q| q.get("followUp"))
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();

            if action == "promote" {
                if target_message.is_none() {
                    target_message = if target_queue.as_deref() == Some("steering") {
                        steering.get(index).cloned()
                    } else {
                        follow_up
                            .get(index)
                            .cloned()
                            .or_else(|| steering.get(index).cloned())
                    };
                }
            } else if let Some(ref msg) = target_message {
                target_queue = Some(if steering.contains(msg) {
                    "steering".to_string()
                } else {
                    "followUp".to_string()
                });
            } else if target_queue.as_deref() == Some("steering") {
                target_message = steering.get(index).cloned();
            } else if target_queue.as_deref() == Some("followUp") {
                target_message = follow_up.get(index).cloned();
            } else if index < steering.len() {
                target_queue = Some("steering".to_string());
                target_message = steering.get(index).cloned();
            } else if index - steering.len() < follow_up.len() {
                target_queue = Some("followUp".to_string());
                target_message = follow_up.get(index - steering.len()).cloned();
            }
        }

        let Some(msg) = target_message else {
            return json!({
                "success": false,
                "error": "Pesan antrean tidak ditemukan pada indeks tersebut."
            });
        };

        let rpc_payload = if action == "promote" {
            json!({ "type": "promote_queued_message", "message": msg })
        } else {
            json!({
                "type": "remove_queued_message",
                "message": msg,
                "queue": target_queue.unwrap_or_else(|| "followUp".to_string()),
            })
        };

        match handle.write_command(rpc_payload, 10000).await {
            Ok(resp) => json!({
                "success": true,
                "action": action,
                "data": resp.get("data").cloned().unwrap_or(Value::Null),
            }),
            Err(err) => json!({ "success": false, "error": err }),
        }
    }

    pub async fn run_command(
        &self,
        session_id: String,
        workspace_root: String,
        command: String,
        args: String,
    ) -> Value {
        let cmd = command
            .trim()
            .to_ascii_lowercase()
            .trim_start_matches('/')
            .to_string();
        let trimmed_args = args.trim().to_string();

        let handle = self
            .get_or_create_handle(&session_id, &workspace_root, None)
            .await;
        if let Err(err) = handle.ensure_started().await {
            return json!({ "success": false, "error": err });
        }

        let mut timeout_ms = 15000u64;
        let mut goal_op: Option<&str> = None;

        let rpc_payload = match cmd.as_str() {
            "compact" => {
                timeout_ms = 45000;
                if trimmed_args.is_empty() {
                    json!({ "type": "compact" })
                } else {
                    json!({ "type": "compact", "customInstructions": trimmed_args })
                }
            }
            "stats" | "usage" | "session" => json!({ "type": "get_session_stats" }),
            "rename" => {
                if trimmed_args.is_empty() {
                    return json!({ "success": false, "error": "Gunakan: /rename <nama baru>" });
                }
                json!({ "type": "set_session_name", "name": trimmed_args })
            }
            "fork" => {
                timeout_ms = 20000;
                json!({ "type": "fork" })
            }
            "handoff" => {
                timeout_ms = 45000;
                if trimmed_args.is_empty() {
                    json!({ "type": "handoff" })
                } else {
                    json!({ "type": "handoff", "customInstructions": trimmed_args })
                }
            }
            "export" => {
                timeout_ms = 20000;
                json!({ "type": "export_html" })
            }
            "fast" => json!({ "type": "set_fast_mode", "enabled": trimmed_args != "off" }),
            "slow" => json!({ "type": "set_slow_mode", "enabled": trimmed_args != "off" }),
            "effort" => {
                let level = map_reasoning_level(if trimmed_args.is_empty() {
                    Some("medium")
                } else {
                    Some(trimmed_args.as_str())
                })
                .unwrap_or_else(|| "medium".to_string());
                {
                    let mut guard = handle.last_thinking_level.lock().await;
                    *guard = Some(level.clone());
                }
                json!({ "type": "set_thinking_level", "level": level })
            }
            "commands" => json!({ "type": "get_available_commands" }),
            "goal" => {
                let lower = trimmed_args.to_ascii_lowercase();
                if trimmed_args.is_empty() || lower == "status" || lower == "get" {
                    goal_op = Some("get");
                    json!({ "type": "goal", "op": "get" })
                } else if lower == "pause" {
                    goal_op = Some("pause");
                    json!({ "type": "goal", "op": "pause" })
                } else if lower == "resume" {
                    goal_op = Some("resume");
                    json!({ "type": "goal", "op": "resume" })
                } else if lower == "drop" || lower == "stop" || lower == "cancel" {
                    goal_op = Some("drop");
                    json!({ "type": "goal", "op": "drop" })
                } else {
                    goal_op = Some("create");
                    json!({ "type": "goal", "op": "create", "objective": trimmed_args })
                }
            }
            "clear" => json!({ "type": "clear_context" }),
            _ => {
                return json!({
                    "success": false,
                    "error": format!("Perintah CLI /{} belum didukung melalui RPC bridge.", cmd)
                });
            }
        };

        let resp = match handle.write_command(rpc_payload, timeout_ms).await {
            Ok(v) => v,
            Err(err) => return json!({ "success": false, "error": err }),
        };
        let data = resp.get("data").cloned().unwrap_or(Value::Null);

        let message = match cmd.as_str() {
            "stats" | "usage" | "session" => {
                let user_msgs = data.get("userMessages").and_then(|v| v.as_u64()).unwrap_or(0);
                let tokens = data.get("tokens");
                let total_tokens = tokens
                    .and_then(|t| t.get("total"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or_else(|| {
                        let i = tokens.and_then(|t| t.get("input")).and_then(|v| v.as_u64()).unwrap_or(0);
                        let o = tokens.and_then(|t| t.get("output")).and_then(|v| v.as_u64()).unwrap_or(0);
                        i + o
                    });
                let cost = data.get("cost").and_then(|v| v.as_f64()).unwrap_or(0.0);
                format!("Sesi: {} pesan · {} token · ${:.4}", user_msgs, total_tokens, cost)
            }
            "rename" => format!("Sesi diubah namanya menjadi \"{}\"", trimmed_args),
            "effort" => {
                let lvl = map_reasoning_level(if trimmed_args.is_empty() {
                    Some("medium")
                } else {
                    Some(trimmed_args.as_str())
                })
                .unwrap_or_else(|| "medium".to_string());
                format!("Tingkat penalaran diubah ke {}", lvl)
            }
            "fast" => format!(
                "Mode Fast: {}",
                if trimmed_args == "off" { "NONAKTIF" } else { "AKTIF" }
            ),
            "slow" => format!(
                "Mode Slow: {}",
                if trimmed_args == "off" { "NONAKTIF" } else { "AKTIF" }
            ),
            "export" => {
                if let Some(p) = data.get("path").and_then(|v| v.as_str()) {
                    format!("Percakapan diekspor ke: {}", p)
                } else {
                    "Percakapan berhasil diekspor.".to_string()
                }
            }
            "compact" => "Konteks percakapan berhasil dikompres.".to_string(),
            "fork" => "Sesi berhasil digandakan (fork).".to_string(),
            "clear" => "Konteks percakapan berhasil dibersihkan.".to_string(),
            "goal" => match goal_op {
                Some("create") => format!("Goal dimulai: \"{}\"", trimmed_args),
                Some("pause") => "Goal dijeda.".to_string(),
                Some("resume") => "Goal dilanjutkan.".to_string(),
                Some("drop") => "Goal dibatalkan.".to_string(),
                _ => {
                    if let Some(obj) = data.get("objective").and_then(|v| v.as_str()) {
                        let st = data.get("status").and_then(|v| v.as_str()).unwrap_or("active");
                        format!("Goal aktif: {} ({})", obj, st)
                    } else {
                        "Tidak ada goal aktif.".to_string()
                    }
                }
            },
            _ => format!("Perintah /{} berhasil dijalankan.", cmd),
        };

        json!({
            "success": true,
            "command": cmd,
            "data": data,
            "message": message,
        })
    }

    pub async fn subagent_steer(
        &self,
        session_id: String,
        workspace_root: String,
        agent_id: String,
        message: String,
    ) -> Value {
        let sub_id = agent_id.trim();
        let trimmed = message.trim();
        if sub_id.is_empty() {
            return json!({ "success": false, "error": "agentId wajib diisi." });
        }
        if trimmed.is_empty() {
            return json!({ "success": false, "error": "message wajib diisi." });
        }

        let handle = self
            .get_or_create_handle(&session_id, &workspace_root, None)
            .await;
        if let Err(err) = handle.ensure_started().await {
            return json!({ "success": false, "error": err });
        }

        match handle
            .write_command(
                json!({
                    "type": "steer_subagent",
                    "subagentId": sub_id,
                    "message": trimmed,
                }),
                10000,
            )
            .await
        {
            Ok(resp) => json!({
                "success": true,
                "data": resp.get("data").cloned().unwrap_or(Value::Null),
            }),
            Err(err) => json!({ "success": false, "error": err }),
        }
    }

    pub async fn subagent_cancel(
        &self,
        session_id: String,
        workspace_root: String,
        agent_id: String,
    ) -> Value {
        let sub_id = agent_id.trim();
        if sub_id.is_empty() {
            return json!({ "success": false, "error": "agentId wajib diisi." });
        }

        let handle = self
            .get_or_create_handle(&session_id, &workspace_root, None)
            .await;
        if let Err(err) = handle.ensure_started().await {
            return json!({ "success": false, "error": err });
        }

        match handle
            .write_command(
                json!({
                    "type": "cancel_subagent",
                    "subagentId": sub_id,
                }),
                10000,
            )
            .await
        {
            Ok(resp) => json!({
                "success": true,
                "data": resp.get("data").cloned().unwrap_or(Value::Null),
            }),
            Err(err) => json!({ "success": false, "error": err }),
        }
    }

    pub async fn resolve_approval(&self, tool_call_id: String, payload: Value) -> Value {
        let entry = {
            let mut approvals = self.pending_approvals.lock().await;
            approvals.remove(&tool_call_id)
        };

        let Some(entry) = entry else {
            return json!({ "ok": false, "resolved": false, "error": "Approval request not found." });
        };

        let cancelled = if let Some(b) = payload.as_bool() {
            !b
        } else {
            payload
                .get("cancelled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
                || payload.get("approved").and_then(|v| v.as_bool()) == Some(false)
        };

        let selected = payload
            .get("selected")
            .or_else(|| payload.get("value"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .or_else(|| {
                if payload.as_bool() == Some(true) || payload.get("approved").and_then(|v| v.as_bool()) == Some(true) {
                    entry.options.first().cloned()
                } else {
                    None
                }
            })
            .unwrap_or_default();

        let (rpc_response, selected_label, is_rejected) = match entry.method.as_str() {
            "ask" => {
                if cancelled || selected.is_empty() {
                    (
                        json!({
                            "type": "extension_ui_response",
                            "id": entry.rpc_id,
                            "cancelled": true,
                        }),
                        String::new(),
                        true,
                    )
                } else {
                    let answers: Vec<Value> = entry
                        .questions
                        .iter()
                        .enumerate()
                        .map(|(idx, q)| {
                            let q_id = q.get("id").cloned().unwrap_or(Value::Null);
                            let q_opts: Vec<String> = q
                                .get("options")
                                .and_then(|v| v.as_array())
                                .map(|arr| {
                                    arr.iter()
                                        .filter_map(|o| {
                                            o.as_str()
                                                .or_else(|| o.get("label").and_then(|l| l.as_str()))
                                                .map(|s| s.to_string())
                                        })
                                        .collect()
                                })
                                .unwrap_or_default();
                            if idx == 0 {
                                if q_opts.contains(&selected) {
                                    json!({ "id": q_id, "selectedOptions": [selected] })
                                } else {
                                    json!({ "id": q_id, "selectedOptions": [], "customInput": selected })
                                }
                            } else {
                                let rec_idx = q
                                    .get("recommended")
                                    .and_then(|v| v.as_u64())
                                    .unwrap_or(0) as usize;
                                let fallback = q_opts
                                    .get(rec_idx)
                                    .or_else(|| q_opts.first())
                                    .cloned();
                                match fallback {
                                    Some(opt) => json!({ "id": q_id, "selectedOptions": [opt] }),
                                    None => json!({ "id": q_id, "selectedOptions": [] }),
                                }
                            }
                        })
                        .collect();
                    (
                        json!({
                            "type": "extension_ui_response",
                            "id": entry.rpc_id,
                            "answers": answers,
                        }),
                        selected.clone(),
                        false,
                    )
                }
            }
            "form" => {
                if cancelled || selected.is_empty() {
                    (
                        json!({
                            "type": "extension_ui_response",
                            "id": entry.rpc_id,
                            "cancelled": true,
                        }),
                        String::new(),
                        true,
                    )
                } else {
                    let req_index = payload.get("index").and_then(|v| v.as_i64());
                    let mut data_map = serde_json::Map::new();
                    for (idx, field) in entry.questions.iter().enumerate() {
                        let Some(name) = field.get("name").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) else {
                            continue;
                        };
                        let kind = field.get("kind").and_then(|v| v.as_str()).unwrap_or("text");
                        let is_array = matches!(kind, "checkbox" | "multiselect");
                        let opts = field
                            .get("options")
                            .and_then(|v| v.as_array())
                            .cloned()
                            .unwrap_or_default();

                        if idx == 0 {
                            let resolved_val = if let Some(i) = req_index.filter(|&i| i >= 0) {
                                opts.get(i as usize)
                                    .and_then(|o| o.get("value").and_then(|v| v.as_str()))
                                    .map(|s| s.to_string())
                                    .unwrap_or_else(|| selected.clone())
                            } else {
                                opts.iter()
                                    .find(|o| {
                                        o.get("label").and_then(|v| v.as_str()) == Some(selected.as_str())
                                            || o.get("value").and_then(|v| v.as_str()) == Some(selected.as_str())
                                    })
                                    .and_then(|o| o.get("value").and_then(|v| v.as_str()))
                                    .map(|s| s.to_string())
                                    .unwrap_or_else(|| selected.clone())
                            };
                            if is_array {
                                data_map.insert(name.to_string(), json!([resolved_val]));
                            } else {
                                data_map.insert(name.to_string(), json!(resolved_val));
                            }
                        } else if is_array {
                            let checked_vals: Vec<String> = opts
                                .iter()
                                .filter(|o| o.get("checked").and_then(|v| v.as_bool()).unwrap_or(false))
                                .filter_map(|o| o.get("value").and_then(|v| v.as_str()).map(|s| s.to_string()))
                                .collect();
                            data_map.insert(name.to_string(), json!(checked_vals));
                        } else if !opts.is_empty() {
                            let default_opt = opts
                                .iter()
                                .find(|o| o.get("checked").and_then(|v| v.as_bool()).unwrap_or(false))
                                .or_else(|| opts.first())
                                .and_then(|o| o.get("value").and_then(|v| v.as_str()))
                                .unwrap_or("");
                            if !default_opt.is_empty() {
                                data_map.insert(name.to_string(), json!(default_opt));
                            }
                        } else {
                            let def = field.get("defaultValue").and_then(|v| v.as_str()).unwrap_or("");
                            data_map.insert(name.to_string(), json!(def));
                        }
                    }
                    (
                        json!({
                            "type": "extension_ui_response",
                            "id": entry.rpc_id,
                            "data": Value::Object(data_map),
                        }),
                        selected.clone(),
                        false,
                    )
                }
            }
            "confirm" => {
                let confirmed = if let Some(b) = payload.as_bool() {
                    b
                } else if let Some(b) = payload.get("approved").and_then(|v| v.as_bool()) {
                    b
                } else {
                    !cancelled && !selected.to_ascii_lowercase().contains("tidak")
                };
                (
                    json!({
                        "type": "extension_ui_response",
                        "id": entry.rpc_id,
                        "confirmed": confirmed,
                    }),
                    if confirmed {
                        "Ya, lanjutkan".to_string()
                    } else {
                        "Tidak, batalkan".to_string()
                    },
                    !confirmed,
                )
            }
            _ => {
                if cancelled {
                    (
                        json!({
                            "type": "extension_ui_response",
                            "id": entry.rpc_id,
                            "cancelled": true,
                        }),
                        String::new(),
                        true,
                    )
                } else {
                    let val = if selected.is_empty() {
                        entry.options.first().cloned().unwrap_or_default()
                    } else {
                        selected.clone()
                    };
                    (
                        json!({
                            "type": "extension_ui_response",
                            "id": entry.rpc_id,
                            "value": val,
                        }),
                        val,
                        false,
                    )
                }
            }
        };

        if let Err(err) = entry.handle.write_raw(&rpc_response).await {
            return json!({ "ok": false, "resolved": false, "error": err });
        }

        let active = entry.handle.active_turn.lock().await;
        if let Some(turn) = active.as_ref() {
            if is_rejected {
                turn.emit(json!({
                    "type": "tool_call_rejected",
                    "toolCallId": tool_call_id,
                }));
            } else {
                turn.emit(json!({
                    "type": "tool_call_complete",
                    "toolCallId": tool_call_id,
                    "tool": "ask_user",
                    "result": {
                        "selected": selected_label,
                        "message": format!("Dipilih: \"{}\"", selected_label),
                    },
                    "isError": false,
                    "durationMs": 1,
                    "durationSec": "0.0",
                }));
            }
        }

        json!({ "ok": true, "resolved": true })
    }

    pub async fn btw_history(&self, session_id: String, workspace_root: String) -> Value {
        let effective_root = effective_workspace_root(&workspace_root);
        let records = read_btw_history(&session_id, &effective_root);
        json!({ "records": records })
    }

    pub async fn btw_cancel(
        &self,
        session_id: String,
        workspace_root: String,
        record_id: Option<String>,
    ) -> Value {
        let effective_root = effective_workspace_root(&workspace_root);
        let matched: Vec<Arc<RpcHandle>> = {
            let mut runs = self.btw_active_runs.lock().await;
            let keys: Vec<String> = runs
                .iter()
                .filter(|(_, entry)| {
                    entry.session_id == session_id
                        && entry.workspace_root == effective_root
                        && record_id
                            .as_deref()
                            .map_or(true, |rid| rid.is_empty() || entry.topic_id == rid)
                })
                .map(|(k, _)| k.clone())
                .collect();

            let mut handles = Vec::new();
            for k in keys {
                if let Some(entry) = runs.remove(&k) {
                    handles.push(entry.handle);
                }
            }
            handles
        };

        let cancelled = !matched.is_empty();
        for handle in matched {
            let _ = handle.write_command(json!({ "type": "abort" }), 4000).await;
            let mut active = handle.active_turn.lock().await;
            if let Some(mut turn) = active.take() {
                if let Some(tx) = turn.done_tx.take() {
                    let _ = tx.send(Err("Aborted".to_string()));
                }
            }
        }

        json!({ "ok": true, "cancelled": cancelled })
    }

    async fn execute_turn_on_handle(
        handle: &Arc<RpcHandle>,
        app: AppHandle,
        stream_id: String,
        message: String,
        images: Vec<Value>,
        model: String,
        reasoning_tier: Option<String>,
        custom_provider: Option<Value>,
        is_btw: bool,
        btw_record_id: Option<String>,
    ) -> Result<Value, String> {
        let _turn_guard = handle.turn_lock.lock().await;
        handle.ensure_started().await?;

        // Seed state if missing
        let needs_seed = handle.cli_session_id.lock().await.is_none()
            || handle.last_model_key.lock().await.is_none()
            || handle.last_thinking_level.lock().await.is_none();
        if needs_seed {
            if let Ok(resp) = handle.write_command(json!({ "type": "get_state" }), 5000).await {
                if let Some(data) = resp.get("data") {
                    handle.seed_state_from_response(data).await;
                }
            }
        }

        // Apply set_model if changed
        let (provider, model_id) = resolve_model_selection(&model, custom_provider.as_ref());
        let target_model_key = format!("{}/{}", provider, model_id);
        let current_model_key = handle.last_model_key.lock().await.clone();
        if current_model_key.as_deref() != Some(target_model_key.as_str()) {
            let res = handle
                .write_command(
                    json!({
                        "type": "set_model",
                        "provider": provider,
                        "modelId": model_id,
                    }),
                    10000,
                )
                .await;
            if res.is_ok() {
                *handle.last_model_key.lock().await = Some(target_model_key);
            } else {
                let alt_provider = if provider != "orion"
                    && (custom_provider
                        .as_ref()
                        .and_then(|cp| cp.get("cliProviderId").and_then(|v| v.as_str()))
                        == Some("orion")
                        || custom_provider
                            .as_ref()
                            .and_then(|cp| cp.get("templateId").and_then(|v| v.as_str()))
                            == Some("orion")
                        || model_id.starts_with("orion/"))
                {
                    Some("orion")
                } else if provider == "orion" {
                    Some("orion-ai")
                } else {
                    None
                };
                if let Some(alt) = alt_provider {
                    if handle
                        .write_command(
                            json!({
                                "type": "set_model",
                                "provider": alt,
                                "modelId": model_id,
                            }),
                            10000,
                        )
                        .await
                        .is_ok()
                    {
                        *handle.last_model_key.lock().await = Some(format!("{}/{}", alt, model_id));
                    }
                }
            }
        }

        // Apply set_thinking_level if requested
        if let Some(level) = map_reasoning_level(reasoning_tier.as_deref()) {
            if handle
                .write_command(json!({ "type": "set_thinking_level", "level": level }), 5000)
                .await
                .is_ok()
            {
                *handle.last_thinking_level.lock().await = Some(level);
            }
        }

        let seq = handle.cmd_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let prompt_id = format!("prompt-{}", seq);
        let needs_abort = handle
            .needs_abort_before_next_prompt
            .swap(false, Ordering::SeqCst);
        let cmd_type = if needs_abort {
            "abort_and_prompt"
        } else {
            "prompt"
        };

        if !is_btw {
            emit_stream(&app, &stream_id, json!({ "type": "agent_start" }));
        }

        let (done_tx, done_rx) = oneshot::channel();
        {
            let mut active = handle.active_turn.lock().await;
            *active = Some(ActiveTurnState {
                app: app.clone(),
                stream_id: stream_id.clone(),
                prompt_id: prompt_id.clone(),
                message: message.clone(),
                images: images.clone(),
                retried_with_abort: needs_abort,
                is_btw,
                btw_record_id,
                step: 0,
                text_buffer: String::new(),
                thought_buffer: String::new(),
                thought_started_at: None,
                error_message: None,
                ended: false,
                finalized: false,
                waiting_for_session_settled: false,
                needs_paragraph_break: false,
                tools: HashMap::new(),
                primary_swarm_tool_call_id: None,
                subagent_groups: HashMap::new(),
                active_subagent_ids: HashSet::new(),
                done_tx: Some(done_tx),
            });
        }

        let mut prompt_frame = json!({
            "id": prompt_id,
            "type": cmd_type,
            "message": message,
        });
        if !images.is_empty() {
            prompt_frame["images"] = Value::Array(images);
        }

        if let Err(err) = handle.write_raw(&prompt_frame).await {
            let mut active = handle.active_turn.lock().await;
            *active = None;
            return Err(err);
        }

        match done_rx.await {
            Ok(res) => res,
            Err(_) => Err("Turn stream cancelled.".to_string()),
        }
    }

    pub async fn start_turn_stream(
        &self,
        app: AppHandle,
        stream_id: String,
        body: Value,
    ) -> Result<(), String> {
        let manager = self.clone();
        tokio::spawn(async move {
            let session_id = body
                .get("sessionId")
                .and_then(|v| v.as_str())
                .unwrap_or("default")
                .to_string();
            let workspace_root = body
                .get("workspaceRoot")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let mode = body
                .get("mode")
                .and_then(|v| v.as_str())
                .unwrap_or("code")
                .to_lowercase();
            let raw_message = body
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let (base_message, images) = prepare_prompt_payload(raw_message, body.get("attachments"), &workspace_root);
            let message = if mode == "work" {
                format!(
                    "[ORION MODE: WORK — KNOWLEDGE & PRODUCTIVITY ASSISTANT]\n\
You are operating in WORK MODE (non-coding productivity: writing, research, analysis, planning, communication, SOPs, and general office/business tasks).\n\
Follow these rules strictly for this turn:\n\
1. Deliver clear, well-structured, executive-ready answers (headings, bullet points, tables, action items, or ready-to-use drafts).\n\
2. Do NOT run terminal/shell commands, do NOT scan or edit source code repositories, and do NOT treat this as a programming task unless the user explicitly asks to inspect or save a specific document file.\n\
3. Keep the tone practical, concise, and tailored to everyday knowledge work.\n\n\
User request:\n{}",
                    base_message
                )
            } else {
                base_message
            };
            let model = body
                .get("model")
                .and_then(|v| v.as_str())
                .unwrap_or("orion")
                .to_string();
            let reasoning_tier = body
                .get("reasoningTier")
                .or_else(|| body.get("thinkingLevel"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let custom_provider = body.get("customProvider").cloned().filter(|v| v.is_object());
            let orion_api_key = body
                .get("orionApiKey")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());

            let handle = manager
                .get_or_create_handle(&session_id, &workspace_root, orion_api_key.as_deref())
                .await;

            match Self::execute_turn_on_handle(
                &handle,
                app.clone(),
                stream_id.clone(),
                message,
                images,
                model,
                reasoning_tier,
                custom_provider,
                false,
                None,
            )
            .await
            {
                Ok(result) => {
                    emit_stream(
                        &app,
                        &stream_id,
                        json!({
                            "type": "stream_end",
                            "result": {
                                "cliSessionId": result.get("cliSessionId").cloned().unwrap_or(Value::Null),
                                "cliSessionFile": result.get("cliSessionFile").cloned().unwrap_or(Value::Null),
                            }
                        }),
                    );
                }
                Err(err_msg) => {
                    if err_msg != "Aborted" {
                        emit_stream(
                            &app,
                            &stream_id,
                            json!({
                                "type": "agent_error",
                                "message": err_msg,
                                "error": err_msg,
                            }),
                        );
                    }
                }
            }

            emit_stream(&app, &stream_id, json!({ "type": "__sse_close__" }));
        });

        Ok(())
    }

    pub async fn start_btw_stream(
        &self,
        app: AppHandle,
        stream_id: String,
        body: Value,
    ) -> Result<(), String> {
        let manager = self.clone();
        tokio::spawn(async move {
            let session_id = body
                .get("sessionId")
                .and_then(|v| v.as_str())
                .unwrap_or("default")
                .to_string();
            let workspace_root = effective_workspace_root(
                body.get("workspaceRoot").and_then(|v| v.as_str()).unwrap_or(""),
            );
            let question = body
                .get("question")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();

            if question.is_empty() {
                emit_stream(
                    &app,
                    &stream_id,
                    json!({
                        "type": "agent_error",
                        "message": "Pertanyaan /btw tidak boleh kosong.",
                        "error": "Pertanyaan /btw tidak boleh kosong.",
                    }),
                );
                emit_stream(&app, &stream_id, json!({ "type": "__sse_close__" }));
                return;
            }

            let existing_record_id = body
                .get("recordId")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(|s| s.to_string());
            let model = body
                .get("model")
                .and_then(|v| v.as_str())
                .unwrap_or("orion")
                .to_string();
            let reasoning_tier = body
                .get("reasoningTier")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let custom_provider = body.get("customProvider").cloned().filter(|v| v.is_object());
            let orion_api_key = body
                .get("orionApiKey")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let main_ctx = body
                .get("mainContextSummary")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();

            let mut records = read_btw_history(&session_id, &workspace_root);
            let existing = existing_record_id.as_deref().and_then(|rid| {
                records
                    .iter()
                    .find(|r| r.get("id").and_then(|v| v.as_str()) == Some(rid))
                    .cloned()
            });

            let now = now_ms();
            let topic_id = existing
                .as_ref()
                .and_then(|r| r.get("id").and_then(|v| v.as_str()))
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("btw-{}", uuid::Uuid::new_v4().simple()));

            let new_turn = json!({
                "question": question,
                "answer": "",
                "timeline": [],
                "toolCalls": [],
                "status": "running",
                "createdAt": now,
                "updatedAt": now,
            });

            let is_first_turn = existing.is_none();
            let mut record = if let Some(mut ex) = existing {
                if let Some(obj) = ex.as_object_mut() {
                    let mut follow_ups = obj
                        .get("followUps")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    follow_ups.push(new_turn);
                    obj.insert("followUps".to_string(), Value::Array(follow_ups));
                    obj.insert("updatedAt".to_string(), json!(now));
                }
                ex
            } else {
                json!({
                    "id": topic_id,
                    "leafId": Value::Null,
                    "question": question,
                    "answer": "",
                    "timeline": [],
                    "toolCalls": [],
                    "status": "running",
                    "createdAt": now,
                    "updatedAt": now,
                    "followUps": [],
                })
            };

            records.retain(|r| r.get("id").and_then(|v| v.as_str()) != Some(topic_id.as_str()));
            records.insert(0, record.clone());
            write_btw_history(&session_id, &workspace_root, &records);

            emit_stream(
                &app,
                &stream_id,
                json!({ "type": "btw_record", "record": record }),
            );

            let run_key = format!("btw::{}::{}::{}", session_id, topic_id, workspace_root);
            let mut extra_env = HashMap::new();
            if let Some(key) = orion_api_key
                .as_deref()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty() && *s != "__cli_managed__")
            {
                extra_env.insert("ORION_API_KEY".to_string(), key.to_string());
            }

            let btw_handle = RpcHandle::new(
                workspace_root.clone(),
                extra_env,
                Arc::clone(&manager.pending_approvals),
                None,
            );
            {
                let mut runs = manager.btw_active_runs.lock().await;
                runs.insert(
                    run_key.clone(),
                    BtwActiveEntry {
                        session_id: session_id.clone(),
                        topic_id: topic_id.clone(),
                        workspace_root: workspace_root.clone(),
                        handle: Arc::clone(&btw_handle),
                    },
                );
            }

            let cli_prompt = if is_first_turn && !main_ctx.is_empty() {
                format!(
                    "[Konteks Percakapan Sesi Utama]\n{}\n\n[Tugas / Pertanyaan Sampingan (/btw)]\n{}",
                    main_ctx, question
                )
            } else {
                question.clone()
            };

            let turn_res = Self::execute_turn_on_handle(
                &btw_handle,
                app.clone(),
                stream_id.clone(),
                cli_prompt,
                Vec::new(),
                model,
                reasoning_tier,
                custom_provider,
                true,
                Some(topic_id.clone()),
            )
            .await;

            {
                let mut runs = manager.btw_active_runs.lock().await;
                runs.remove(&run_key);
            }
            btw_handle.dispose().await;

            let updated_now = now_ms();
            match turn_res {
                Ok(res) => {
                    let answer = res
                        .get("finalResponse")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    if is_first_turn {
                        if let Some(obj) = record.as_object_mut() {
                            obj.insert("answer".to_string(), json!(answer));
                            obj.insert("status".to_string(), json!("complete"));
                            obj.insert("updatedAt".to_string(), json!(updated_now));
                        }
                    } else if let Some(last) = record
                        .get_mut("followUps")
                        .and_then(|v| v.as_array_mut())
                        .and_then(|arr| arr.last_mut())
                        .and_then(|v| v.as_object_mut())
                    {
                        last.insert("answer".to_string(), json!(answer));
                        last.insert("status".to_string(), json!("complete"));
                        last.insert("updatedAt".to_string(), json!(updated_now));
                    }

                    let mut latest = read_btw_history(&session_id, &workspace_root);
                    latest.retain(|r| r.get("id").and_then(|v| v.as_str()) != Some(topic_id.as_str()));
                    latest.insert(0, record.clone());
                    write_btw_history(&session_id, &workspace_root, &latest);

                    emit_stream(
                        &app,
                        &stream_id,
                        json!({ "type": "btw_done", "record": record }),
                    );
                }
                Err(err_msg) => {
                    let status = if err_msg == "Aborted" {
                        "cancelled"
                    } else {
                        "error"
                    };
                    if is_first_turn {
                        if let Some(obj) = record.as_object_mut() {
                            obj.insert("status".to_string(), json!(status));
                            obj.insert("updatedAt".to_string(), json!(updated_now));
                            if status == "error" {
                                obj.insert("error".to_string(), json!(err_msg));
                            }
                        }
                    } else if let Some(last) = record
                        .get_mut("followUps")
                        .and_then(|v| v.as_array_mut())
                        .and_then(|arr| arr.last_mut())
                        .and_then(|v| v.as_object_mut())
                    {
                        last.insert("status".to_string(), json!(status));
                        last.insert("updatedAt".to_string(), json!(updated_now));
                        if status == "error" {
                            last.insert("error".to_string(), json!(err_msg));
                        }
                    }

                    let mut latest = read_btw_history(&session_id, &workspace_root);
                    latest.retain(|r| r.get("id").and_then(|v| v.as_str()) != Some(topic_id.as_str()));
                    latest.insert(0, record.clone());
                    write_btw_history(&session_id, &workspace_root, &latest);

                    if status == "error" {
                        emit_stream(
                            &app,
                            &stream_id,
                            json!({
                                "type": "agent_error",
                                "message": err_msg,
                                "error": err_msg,
                            }),
                        );
                    } else {
                        emit_stream(
                            &app,
                            &stream_id,
                            json!({ "type": "btw_done", "record": record }),
                        );
                    }
                }
            }

            emit_stream(&app, &stream_id, json!({ "type": "__sse_close__" }));
        });

        Ok(())
    }

    pub async fn shutdown_all(&self) {
        let session_handles: Vec<Arc<RpcHandle>> = {
            let mut map = self.sessions.lock().await;
            map.drain().map(|(_, h)| h).collect()
        };
        let btw_handles: Vec<Arc<RpcHandle>> = {
            let mut runs = self.btw_active_runs.lock().await;
            runs.drain().map(|(_, e)| e.handle).collect()
        };
        self.pending_approvals.lock().await.clear();

        let mut seen = HashSet::new();
        for h in session_handles.into_iter().chain(btw_handles.into_iter()) {
            let ptr = Arc::as_ptr(&h) as usize;
            if seen.insert(ptr) {
                h.dispose().await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        extract_path_from_patch_text, find_cli_session_file_in_dir, format_tool_result_for_ui,
        parse_html_form_for_ui,
    };
    use serde_json::json;

    #[test]
    fn parses_radio_and_select_html_forms() {
        let html = r#"
            <form>
              <fieldset>
                <legend>Pilih mode antislop?</legend>
                <label><input type="radio" name="mode" value="during" checked> Selama pengerjaan</label>
                <label><input type="radio" name="mode" value="audit"> Setelah selesai sebagai audit</label>
              </fieldset>
            </form>
        "#;
        let (q, opts, fields) = parse_html_form_for_ui(html);
        assert_eq!(q, "Pilih mode antislop?");
        assert_eq!(opts, vec!["Selama pengerjaan", "Setelah selesai sebagai audit"]);
        assert_eq!(fields.len(), 1);
        assert_eq!(fields[0]["name"], "mode");
        assert_eq!(fields[0]["kind"], "radio");
        assert_eq!(fields[0]["options"][0]["value"], "during");
        assert_eq!(fields[0]["options"][1]["value"], "audit");
    }

    #[test]
    fn extracts_patch_path_and_populates_tool_result_path() {
        let patch = "[../server/db.js#9342]\n70:async function createSchema(conn) {";
        assert_eq!(
            extract_path_from_patch_text(patch),
            Some("../server/db.js".to_string())
        );

        let raw_result = json!({
            "content": [{ "type": "text", "text": patch }]
        });
        let formatted = format_tool_result_for_ui("edit_file", &raw_result, false, &json!({}));
        assert_eq!(formatted["path"], "../server/db.js");

        let formatted_from_args = format_tool_result_for_ui(
            "edit_file",
            &json!({ "content": [{ "type": "text", "text": "Edited" }] }),
            false,
            &json!({ "patch": patch }),
        );
        assert_eq!(formatted_from_args["path"], "../server/db.js");
    }

    #[test]
    fn finds_persisted_cli_session_jsonl_and_ignores_placeholder_ids() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "orion-session-resume-test-{}",
            std::process::id()
        ));
        let proj_dir = tmp_dir.join("--workspace-demo--");
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&proj_dir).expect("create temp session dir");

        let session_file = proj_dir.join("2026-12-07T10-00-00Z_abc12345-def6.jsonl");
        std::fs::write(&session_file, "{}\n").expect("write mock jsonl");

        assert_eq!(
            find_cli_session_file_in_dir(&tmp_dir, "abc12345-def6"),
            Some(session_file.to_string_lossy().to_string())
        );
        assert_eq!(find_cli_session_file_in_dir(&tmp_dir, "session-170000"), None);
        assert_eq!(find_cli_session_file_in_dir(&tmp_dir, "default"), None);
        assert_eq!(find_cli_session_file_in_dir(&tmp_dir, "nonexistent-id"), None);

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
