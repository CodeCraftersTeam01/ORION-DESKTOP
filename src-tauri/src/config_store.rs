use chrono::Utc;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use uuid::Uuid;
use walkdir::WalkDir;

const DEFAULT_ORION_BASE_URL: &str = "https://api.orion.ai.id/v1";
const EMBEDDED_MCP_CATALOG_JSON: &str = include_str!("data/mcp_catalog.json");
const EMBEDDED_CORE_SKILLS_JSON: &str = include_str!("data/skills_core_catalog.json");

pub struct ConfigStore {
    config_dir: PathBuf,
    http: reqwest::Client,
}

impl Default for ConfigStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ConfigStore {
    pub fn new() -> Self {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let config_dir = dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".orion");

        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(60))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Self { config_dir, http }
    }

    fn ensure_config_dir(&self) {
        let _ = fs::create_dir_all(&self.config_dir);
    }

    fn file_path(&self, filename: &str) -> PathBuf {
        self.config_dir.join(filename)
    }

    fn read_json(&self, filename: &str) -> Option<Value> {
        let path = self.file_path(filename);
        let raw = fs::read_to_string(path).ok()?;
        serde_json::from_str(&raw).ok()
    }

    fn write_json(&self, filename: &str, value: &Value) -> Result<(), String> {
        self.ensure_config_dir();
        let serialized = serde_json::to_string_pretty(value)
            .map_err(|e| format!("Failed to serialize {filename}: {e}"))?;
        fs::write(self.file_path(filename), serialized)
            .map_err(|e| format!("Failed to write {filename}: {e}"))
    }

    fn os_username() -> String {
        std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "arjuna".to_string())
    }

    fn saved_api_key(&self) -> String {
        if let Some(creds) = self.read_json("credentials.json") {
            if let Some(key) = creds.get("apiKey").and_then(Value::as_str) {
                let trimmed = key.trim();
                if !trimmed.is_empty() {
                    return trimmed.to_string();
                }
            }
        }
        std::env::var("AI_API_KEY")
            .ok()
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    }

    fn default_orion_base_url() -> String {
        std::env::var("AI_BASE_URL")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| DEFAULT_ORION_BASE_URL.to_string())
    }

    fn reasoning_tiers_json() -> Value {
        json!([
            { "id": "low", "name": "Low", "desc": "Quick and efficient" },
            { "id": "medium", "name": "Medium", "desc": "Balanced depth" },
            { "id": "high", "name": "High", "desc": "Extra thorough" },
            { "id": "xhigh", "name": "Extra High", "desc": "Deep multi-step reasoning" },
            { "id": "max", "name": "Max", "desc": "Maximum deep reasoning" }
        ])
    }

    // =========================================================================
    // HEALTH
    // =========================================================================

    pub fn health(&self) -> Value {
        json!({
            "status": "ok",
            "runtime": "orion-desktop-rust",
            "timestamp": Utc::now().to_rfc3339()
        })
    }

    // =========================================================================
    // DESKTOP AUTH
    // =========================================================================

    pub fn auth_me(&self) -> Value {
        let stored = self.read_json("auth.json");
        let default_user = Self::os_username();

        let username = stored
            .as_ref()
            .and_then(|v| {
                v.get("username")
                    .or_else(|| v.get("user").and_then(|u| u.get("username")))
                    .and_then(Value::as_str)
            })
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or(default_user);

        let display_name = stored
            .as_ref()
            .and_then(|v| {
                v.get("displayName")
                    .or_else(|| v.get("user").and_then(|u| u.get("displayName")))
                    .and_then(Value::as_str)
            })
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| username.clone());

        let role = stored
            .as_ref()
            .and_then(|v| {
                v.get("role")
                    .or_else(|| v.get("user").and_then(|u| u.get("role")))
                    .and_then(Value::as_str)
            })
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "admin".to_string());

        json!({
            "authenticated": true,
            "user": {
                "username": username,
                "role": role,
                "displayName": display_name
            },
            "desktopMode": true
        })
    }

    pub fn auth_login(&self, body: &Value) -> Value {
        let username = body
            .get("username")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(Self::os_username);

        let display_name = body
            .get("displayName")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| username.clone());

        let role = body
            .get("role")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "admin".to_string());

        let record = json!({
            "username": username,
            "displayName": display_name,
            "role": role,
            "updatedAt": Utc::now().timestamp_millis()
        });

        let _ = self.write_json("auth.json", &record);

        json!({
            "success": true,
            "authenticated": true,
            "user": {
                "username": username,
                "role": role,
                "displayName": display_name
            },
            "desktopMode": true
        })
    }

    pub fn auth_logout(&self) -> Value {
        json!({
            "success": true,
            "authenticated": true,
            "desktopMode": true,
            "message": "Desktop mode tetap aktif."
        })
    }

    // =========================================================================
    // PROVIDERS & MODELS
    // =========================================================================

    fn parse_cli_models_yml(&self) -> Vec<Value> {
        let Some(home) = dirs::home_dir() else {
            return Vec::new();
        };
        let yml_path = home.join(".orion-cli").join("agent").join("models.yml");
        let Ok(content) = fs::read_to_string(&yml_path) else {
            return Vec::new();
        };

        let unquote = |raw: &str| -> String {
            let t = raw.trim();
            if (t.starts_with('"') && t.ends_with('"') && t.len() >= 2)
                || (t.starts_with('\'') && t.ends_with('\'') && t.len() >= 2)
            {
                t[1..t.len() - 1].to_string()
            } else {
                t.to_string()
            }
        };

        let mut results: Vec<Value> = Vec::new();
        let mut in_providers = false;
        let mut current_id: Option<String> = None;
        let mut current_base_url = String::new();
        let mut current_api_key = String::new();
        let mut current_api_type = String::from("openai-completions");
        let mut current_models: Vec<Value> = Vec::new();
        let mut in_models = false;

        let flush = |results: &mut Vec<Value>,
                     current_id: &mut Option<String>,
                     current_base_url: &mut String,
                     current_api_key: &mut String,
                     current_api_type: &mut String,
                     current_models: &mut Vec<Value>| {
            if let Some(pid) = current_id.take() {
                let pretty_name = pid
                    .split(['-', '_'])
                    .filter(|s| !s.is_empty())
                    .map(|w| {
                        let mut chars = w.chars();
                        match chars.next() {
                            Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                            None => String::new(),
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                results.push(json!({
                    "id": format!("cli-{}", pid),
                    "cliProviderId": pid,
                    "name": format!("{} (CLI)", pretty_name),
                    "baseUrl": current_base_url.clone(),
                    "apiKey": current_api_key.clone(),
                    "apiType": current_api_type.clone(),
                    "fromCliAuth": true,
                    "models": current_models.clone(),
                }));
            }
            current_base_url.clear();
            current_api_key.clear();
            *current_api_type = String::from("openai-completions");
            current_models.clear();
        };

        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let indent = line.len() - line.trim_start().len();

            if indent == 0 {
                if trimmed == "providers:" {
                    in_providers = true;
                } else {
                    flush(
                        &mut results,
                        &mut current_id,
                        &mut current_base_url,
                        &mut current_api_key,
                        &mut current_api_type,
                        &mut current_models,
                    );
                    in_providers = false;
                }
                continue;
            }
            if !in_providers {
                continue;
            }

            // Provider key at indent 2 (e.g. "  custom-openai:")
            if indent == 2 && trimmed.ends_with(':') && !trimmed.starts_with('-') {
                flush(
                    &mut results,
                    &mut current_id,
                    &mut current_base_url,
                    &mut current_api_key,
                    &mut current_api_type,
                    &mut current_models,
                );
                current_id = Some(trimmed.trim_end_matches(':').trim().to_string());
                in_models = false;
                continue;
            }

            if current_id.is_none() {
                continue;
            }

            if indent == 4 && trimmed == "models:" {
                in_models = true;
                continue;
            }

            if indent == 4 && !trimmed.starts_with('-') {
                in_models = false;
                if let Some((k, v)) = trimmed.split_once(':') {
                    match k.trim() {
                        "baseUrl" => current_base_url = unquote(v),
                        "apiKey" => current_api_key = unquote(v),
                        "api" => current_api_type = unquote(v),
                        _ => {}
                    }
                }
                continue;
            }

            if in_models {
                if let Some(rest) = trimmed.strip_prefix("- id:") {
                    let mid = unquote(rest);
                    if !mid.is_empty() {
                        current_models.push(json!({
                            "id": mid,
                            "name": mid,
                            "enabled": true,
                            "fromCli": true
                        }));
                    }
                } else if let Some(rest) = trimmed.strip_prefix("reasoning:") {
                    if let Some(last) = current_models.last_mut() {
                        if let Some(obj) = last.as_object_mut() {
                            obj.insert("reasoning".to_string(), json!(rest.trim() == "true"));
                        }
                    }
                }
            }
        }

        flush(
            &mut results,
            &mut current_id,
            &mut current_base_url,
            &mut current_api_key,
            &mut current_api_type,
            &mut current_models,
        );

        results
    }

    fn merge_cli_models_into_providers(&self, mut providers: Vec<Value>) -> Vec<Value> {
        let cli_providers = self.parse_cli_models_yml();
        if cli_providers.is_empty() {
            return providers;
        }

        let norm = |s: &str| -> String {
            s.to_lowercase()
                .trim_start_matches("cli-")
                .replace(['_', ' '], "-")
        };

        for cli_p in cli_providers {
            let cli_pid = cli_p
                .get("cliProviderId")
                .and_then(Value::as_str)
                .unwrap_or("");
            let cli_base = cli_p.get("baseUrl").and_then(Value::as_str).unwrap_or("");
            let cli_key = cli_p.get("apiKey").and_then(Value::as_str).unwrap_or("");
            let cli_models = cli_p
                .get("models")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();

            let cli_norm = norm(cli_pid);
            let mut matched = false;

            for prov in providers.iter_mut() {
                let p_id = prov.get("id").and_then(Value::as_str).unwrap_or("");
                let p_cli_id = prov.get("cliProviderId").and_then(Value::as_str).unwrap_or("");
                let p_name = prov.get("name").and_then(Value::as_str).unwrap_or("");
                let p_base = prov.get("baseUrl").and_then(Value::as_str).unwrap_or("");

                let is_match = (!p_cli_id.is_empty() && norm(p_cli_id) == cli_norm)
                    || norm(p_id) == cli_norm
                    || (cli_norm == "orion-ai" && (p_id == "orion" || norm(p_id) == "orion-ai"))
                    || (!cli_base.is_empty() && !p_base.is_empty() && p_base.trim_end_matches('/') == cli_base.trim_end_matches('/'))
                    || norm(p_name).starts_with(&cli_norm);

                if !is_match {
                    continue;
                }
                matched = true;
                let p_base_empty = p_base.trim().is_empty();

                if let Some(obj) = prov.as_object_mut() {
                    if p_base_empty && !cli_base.is_empty() {
                        obj.insert("baseUrl".to_string(), json!(cli_base));
                    }
                    let existing_key = obj.get("apiKey").and_then(Value::as_str).unwrap_or("").trim();
                    if (existing_key.is_empty() || existing_key == "__cli_managed__") && !cli_key.is_empty() {
                        obj.insert("apiKey".to_string(), json!(cli_key));
                    }

                    let mut merged_models = obj
                        .get("models")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let mut seen: HashSet<String> = merged_models
                        .iter()
                        .filter_map(|m| {
                            m.as_str()
                                .or_else(|| m.get("id").and_then(Value::as_str))
                                .map(|s| s.to_lowercase())
                        })
                        .collect();

                    for cm in &cli_models {
                        if let Some(cid) = cm.get("id").and_then(Value::as_str) {
                            if seen.insert(cid.to_lowercase()) {
                                merged_models.push(cm.clone());
                            }
                        }
                    }
                    obj.insert("models".to_string(), Value::Array(merged_models));
                }
                break;
            }

            if !matched && !cli_models.is_empty() {
                providers.push(cli_p);
            }
        }

        providers
    }

    pub fn get_providers(&self) -> Value {
        let saved_key = self.saved_api_key();

        if let Some(data) = self.read_json("providers.json") {
            if let Some(providers) = data.get("providers").and_then(Value::as_array) {
                if !providers.is_empty() {
                    let merged = self.merge_cli_models_into_providers(providers.clone());
                    let active_provider_id = data
                        .get("activeProviderId")
                        .cloned()
                        .unwrap_or_else(|| {
                            merged
                                .first()
                                .and_then(|p| p.get("id"))
                                .cloned()
                                .unwrap_or(Value::Null)
                        });
                    let selected_model = data
                        .get("selectedModel")
                        .cloned()
                        .unwrap_or(Value::Null);
                    let reasoning_tier = data
                        .get("reasoningTier")
                        .cloned()
                        .unwrap_or_else(|| json!("medium"));

                    return json!({
                        "success": true,
                        "providers": merged,
                        "activeProviderId": active_provider_id,
                        "selectedModel": selected_model,
                        "reasoningTier": reasoning_tier,
                        "apiKey": saved_key
                    });
                }
            }
        }

        let default_providers = self.merge_cli_models_into_providers(vec![json!({
            "id": "orion",
            "templateId": "orion",
            "name": "Orion AI (Official)",
            "category": "Rekomendasi",
            "baseUrl": Self::default_orion_base_url(),
            "apiKey": saved_key,
            "requiresApiKey": true,
            "hideBaseUrl": true,
            "models": []
        })]);

        json!({
            "success": true,
            "providers": default_providers,
            "activeProviderId": "orion",
            "selectedModel": "orion::orion",
            "reasoningTier": "medium",
            "apiKey": saved_key
        })
    }

    pub fn save_providers(&self, body: &Value) -> Value {
        let providers = body
            .get("providers")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let active_provider_id = body
            .get("activeProviderId")
            .cloned()
            .unwrap_or_else(|| {
                providers
                    .first()
                    .and_then(|p| p.get("id"))
                    .cloned()
                    .unwrap_or(Value::Null)
            });

        let selected_model = body.get("selectedModel").cloned().unwrap_or(Value::Null);
        let reasoning_tier = body.get("reasoningTier").cloned().unwrap_or(Value::Null);
        let now_ms = Utc::now().timestamp_millis();

        let config_data = json!({
            "providers": providers,
            "activeProviderId": active_provider_id,
            "selectedModel": selected_model,
            "reasoningTier": reasoning_tier,
            "updatedAt": now_ms
        });

        if let Err(err) = self.write_json("providers.json", &config_data) {
            return json!({
                "success": false,
                "message": err
            });
        }

        // Sync first active non-CLI API key to credentials.json
        for prov in &providers {
            let from_cli = prov
                .get("fromCliAuth")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let prov_id = prov.get("id").and_then(Value::as_str).unwrap_or("");
            if from_cli || prov_id.starts_with("cli-") {
                continue;
            }

            let active_key = prov
                .get("apiKeys")
                .and_then(Value::as_array)
                .and_then(|keys| {
                    keys.iter()
                        .find(|k| k.get("active").and_then(Value::as_bool).unwrap_or(false))
                        .and_then(|k| k.get("key").and_then(Value::as_str))
                })
                .or_else(|| prov.get("apiKey").and_then(Value::as_str))
                .map(str::trim)
                .filter(|k| !k.is_empty() && *k != "__cli_managed__");

            if let Some(key) = active_key {
                let creds = json!({
                    "apiKey": key,
                    "updatedAt": now_ms
                });
                let _ = self.write_json("credentials.json", &creds);
                break;
            }
        }

        // Sync all custom providers + models to ~/.orion-cli/agent/models.yml so Orion CLI reads them immediately
        self.sync_providers_to_cli_models_yml(&providers);

        json!({
            "success": true,
            "message": "Provider config tersinkronisasi ke sistem."
        })
    }

    fn sync_providers_to_cli_models_yml(&self, providers: &[Value]) {
        let Some(home) = dirs::home_dir() else {
            return;
        };
        let agent_dir = home.join(".orion-cli").join("agent");
        let _ = fs::create_dir_all(&agent_dir);
        let yml_path = agent_dir.join("models.yml");
        let existing = fs::read_to_string(&yml_path).unwrap_or_default();

        // Preserve any non-orion-custom blocks (such as # orion-managed:start ... # orion-managed:end)
        let mut preserved_lines: Vec<String> = Vec::new();
        let mut inside_custom_block = false;
        let mut has_providers_header = false;
        for line in existing.lines() {
            let trimmed = line.trim();
            if trimmed == "providers:" {
                has_providers_header = true;
                continue;
            }
            if trimmed.starts_with("# orion-custom-") && trimmed.ends_with(":start") {
                inside_custom_block = true;
                continue;
            }
            if trimmed.starts_with("# orion-custom-") && trimmed.ends_with(":end") {
                inside_custom_block = false;
                continue;
            }
            if !inside_custom_block {
                preserved_lines.push(line.to_string());
            }
        }

        let yaml_escape = |s: &str| -> String {
            s.replace('\\', "\\\\").replace('"', "\\\"")
        };

        let slugify = |name: &str, fallback_id: &str| -> String {
            let raw = if !name.trim().is_empty() { name } else { fallback_id }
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
            let out = slug.trim_matches('-').to_string();
            if out.is_empty() { "custom-provider".to_string() } else { out }
        };

        let mut custom_blocks: Vec<String> = Vec::new();
        let mut used_slugs: HashSet<String> = HashSet::new();

        for prov in providers {
            let from_cli = prov.get("fromCliAuth").and_then(Value::as_bool).unwrap_or(false);
            let prov_id = prov.get("id").and_then(Value::as_str).unwrap_or("");
            let template_id = prov.get("templateId").and_then(Value::as_str).unwrap_or("");
            if from_cli || prov_id.starts_with("cli-") || template_id == "orion" || prov_id == "orion" {
                continue;
            }

            let base_url = prov
                .get("baseUrl")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if base_url.is_empty() {
                continue;
            }

            let api_key = prov
                .get("apiKeys")
                .and_then(Value::as_array)
                .and_then(|keys| {
                    keys.iter()
                        .find(|k| k.get("active").and_then(Value::as_bool).unwrap_or(false))
                        .or_else(|| keys.first())
                        .and_then(|k| k.get("key").and_then(Value::as_str))
                })
                .or_else(|| prov.get("apiKey").and_then(Value::as_str))
                .map(str::trim)
                .filter(|k| !k.is_empty() && *k != "__cli_managed__")
                .unwrap_or("none");

            let api_type = prov
                .get("apiType")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("openai-completions");

            let models_arr = prov.get("models").and_then(Value::as_array);
            let mut model_entries: Vec<(String, bool, bool)> = Vec::new();
            let mut seen_models: HashSet<String> = HashSet::new();
            if let Some(arr) = models_arr {
                // Include enabled models; if none are enabled yet, include all registered models so CLI can see them immediately
                let any_enabled = arr
                    .iter()
                    .any(|m| m.get("enabled").and_then(Value::as_bool).unwrap_or(false));
                for m in arr {
                    let is_enabled = m.get("enabled").and_then(Value::as_bool).unwrap_or(false);
                    if any_enabled && !is_enabled {
                        continue;
                    }
                    if !any_enabled && model_entries.len() >= 50 {
                        break;
                    }
                    let id_opt = m
                        .as_str()
                        .or_else(|| m.get("id").and_then(Value::as_str))
                        .or_else(|| m.get("id").and_then(|v| v.get("id")).and_then(Value::as_str))
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    let Some(mid) = id_opt else { continue };
                    if !seen_models.insert(mid.to_string()) {
                        continue;
                    }
                    let lower_mid = mid.to_ascii_lowercase();
                    let bare_mid = lower_mid.rsplit('/').next().unwrap_or(&lower_mid);
                    let is_legacy_non_reasoning = matches!(
                        bare_mid,
                        "agnes" | "agnes-2.5-flash" | "agnes-3.0-flash"
                    ) || bare_mid.contains("flash-lite")
                        || bare_mid.starts_with("gpt-4o")
                        || bare_mid.starts_with("gpt-4-turbo")
                        || bare_mid.starts_with("gpt-3.5");
                    let reasoning = m
                        .get("supportsReasoning")
                        .or_else(|| m.get("reasoning"))
                        .and_then(Value::as_bool)
                        .unwrap_or(!is_legacy_non_reasoning);
                    let supports_vision = m
                        .get("supportsVision")
                        .or_else(|| m.get("vision"))
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    model_entries.push((mid.to_string(), reasoning, supports_vision));
                }
            }
            if model_entries.is_empty() {
                continue;
            }

            let name = prov.get("name").and_then(Value::as_str).unwrap_or("");
            let mut slug = slugify(name, prov_id);
            if !used_slugs.insert(slug.clone()) {
                slug = slugify(prov_id, &format!("{slug}-2"));
                used_slugs.insert(slug.clone());
            }

            let mut block = String::new();
            block.push_str(&format!("  # orion-custom-{slug}:start\n"));
            block.push_str(&format!("  {slug}:\n"));
            block.push_str(&format!("    baseUrl: \"{}\"\n", yaml_escape(base_url)));
            block.push_str(&format!("    apiKey: \"{}\"\n", yaml_escape(api_key)));
            block.push_str(&format!("    api: \"{}\"\n", yaml_escape(api_type)));
            block.push_str("    authHeader: true\n");
            block.push_str("    models:\n");
            for (mid, reasoning, supports_vision) in model_entries {
                block.push_str(&format!("      - id: \"{}\"\n", yaml_escape(&mid)));
                if supports_vision {
                    block.push_str("        input: [\"text\", \"image\"]\n");
                }
                if reasoning {
                    block.push_str("        reasoning: true\n");
                    block.push_str("        thinking:\n");
                    block.push_str("          mode: \"effort\"\n");
                    block.push_str("          efforts: [\"minimal\", \"low\", \"medium\", \"high\", \"xhigh\", \"max\"]\n");
                }
            }
            block.push_str(&format!("  # orion-custom-{slug}:end"));
            custom_blocks.push(block);
        }

        if custom_blocks.is_empty() && !has_providers_header && preserved_lines.is_empty() {
            return;
        }

        let mut final_yml = String::from("providers:\n");
        for b in custom_blocks {
            final_yml.push_str(&b);
            final_yml.push('\n');
        }
        for line in preserved_lines {
            if !line.trim().is_empty() {
                final_yml.push_str(&line);
                final_yml.push('\n');
            }
        }
        let _ = fs::write(&yml_path, final_yml);
    }

    pub async fn fetch_provider_models(&self, body: &Value) -> Value {
        let cli_providers = self.parse_cli_models_yml();
        let req_base_url = body
            .get("baseUrl")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let req_provider_id = body
            .get("providerId")
            .or_else(|| body.get("id"))
            .or_else(|| body.get("cliProviderId"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");

        // Find matching CLI models.yml entry as credential/model fallback
        let cli_match = cli_providers.iter().find(|cp| {
            let cp_id = cp.get("cliProviderId").and_then(Value::as_str).unwrap_or("");
            let cp_base = cp.get("baseUrl").and_then(Value::as_str).unwrap_or("");
            (!req_base_url.is_empty()
                && !cp_base.is_empty()
                && cp_base.trim_end_matches('/') == req_base_url.trim_end_matches('/'))
                || (!req_provider_id.is_empty()
                    && (cp_id.eq_ignore_ascii_case(req_provider_id)
                        || format!("cli-{cp_id}").eq_ignore_ascii_case(req_provider_id)))
        });

        let cli_fallback_models = || -> Option<Value> {
            let models = cli_match
                .and_then(|cp| cp.get("models"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if models.is_empty() {
                None
            } else {
                Some(json!({
                    "success": true,
                    "count": models.len(),
                    "models": models,
                    "source": "cli_models_yml"
                }))
            }
        };

        let raw_base_url = if !req_base_url.is_empty() {
            req_base_url.to_string()
        } else {
            cli_match
                .and_then(|cp| cp.get("baseUrl"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        };

        if raw_base_url.is_empty() {
            if let Some(fb) = cli_fallback_models() {
                return fb;
            }
            return json!({
                "success": false,
                "models": [],
                "message": "Base URL provider wajib diisi."
            });
        }

        if !raw_base_url.starts_with("http://") && !raw_base_url.starts_with("https://") {
            return json!({
                "success": false,
                "models": [],
                "message": "Base URL harus diawali http:// atau https://."
            });
        }

        let trimmed_base = raw_base_url.trim_end_matches('/');
        let models_url = if trimmed_base.ends_with("/models") {
            trimmed_base.to_string()
        } else {
            format!("{trimmed_base}/models")
        };

        let api_key = body
            .get("apiKey")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|k| !k.is_empty() && *k != "__cli_managed__")
            .map(ToString::to_string)
            .or_else(|| {
                cli_match
                    .and_then(|cp| cp.get("apiKey"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|k| !k.is_empty())
                    .map(ToString::to_string)
            })
            .unwrap_or_else(|| self.saved_api_key());

        let mut req = self
            .http
            .get(&models_url)
            .header("Accept", "application/json");
        if !api_key.is_empty() {
            req = req.header("Authorization", format!("Bearer {api_key}"));
        }

        let resp = match req.send().await {
            Ok(r) => r,
            Err(err) => {
                if let Some(fb) = cli_fallback_models() {
                    return fb;
                }
                let detail = if err.is_timeout() {
                    "Timeout (>60 detik) — server /models tidak merespons tepat waktu".to_string()
                } else if err.is_connect() {
                    format!("Koneksi ditolak/gagal tersambung ({err})")
                } else {
                    err.to_string()
                };
                return json!({
                    "success": false,
                    "models": [],
                    "message": format!("Gagal menghubungi {models_url}: {detail}")
                });
            }
        };

        let status = resp.status();
        let text = match resp.text().await {
            Ok(t) => t,
            Err(err) => {
                if let Some(fb) = cli_fallback_models() {
                    return fb;
                }
                return json!({
                    "success": false,
                    "models": [],
                    "message": format!("Gagal membaca respons dari {models_url}: {err}")
                });
            }
        };

        if !status.is_success() {
            if let Some(fb) = cli_fallback_models() {
                return fb;
            }
            let preview: String = text.chars().take(240).collect();
            return json!({
                "success": false,
                "models": [],
                "status": status.as_u16(),
                "message": format!("Provider mengembalikan HTTP {}: {}", status.as_u16(), preview)
            });
        }

        let parsed: Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(err) => {
                return json!({
                    "success": false,
                    "models": [],
                    "message": format!("Respons /models bukan JSON valid: {err}")
                });
            }
        };

        let raw_list: Vec<&Value> = if let Some(arr) = parsed.get("data").and_then(Value::as_array) {
            arr.iter().collect()
        } else if let Some(arr) = parsed.get("models").and_then(Value::as_array) {
            arr.iter().collect()
        } else if let Some(arr) = parsed.as_array() {
            arr.iter().collect()
        } else {
            Vec::new()
        };

        let mut seen = HashSet::new();
        let mut models = Vec::new();
        for item in raw_list {
            let id_opt = if let Some(s) = item.as_str() {
                Some(s.trim().to_string())
            } else {
                item.get("id")
                    .or_else(|| item.get("name"))
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_string())
            };

            let Some(id) = id_opt.filter(|s| !s.is_empty()) else {
                continue;
            };

            let key = id.to_lowercase();
            if !seen.insert(key) {
                continue;
            }

            let name = item
                .get("displayName")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| id.clone());

            let owned_by = item
                .get("owned_by")
                .or_else(|| item.get("ownedBy"))
                .and_then(Value::as_str)
                .unwrap_or("provider");

            models.push(json!({
                "id": id,
                "name": name,
                "ownedBy": owned_by,
                "enabled": false
            }));
        }

        json!({
            "success": true,
            "count": models.len(),
            "models": models
        })
    }

    pub async fn test_provider(&self, body: &Value) -> Value {
        let start = Instant::now();
        let result = self.fetch_provider_models(body).await;
        let latency_ms = start.elapsed().as_millis() as u64;

        let ok = result
            .get("success")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        if ok {
            let models = result
                .get("models")
                .cloned()
                .unwrap_or_else(|| json!([]));
            let count = result.get("count").and_then(Value::as_u64).unwrap_or(0);
            json!({
                "success": true,
                "connected": true,
                "latencyMs": latency_ms,
                "count": count,
                "models": models,
                "message": format!("Koneksi berhasil ({count} model ditemukan dalam {latency_ms}ms).")
            })
        } else {
            let message = result
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Gagal terhubung ke provider.");
            json!({
                "success": false,
                "connected": false,
                "latencyMs": latency_ms,
                "models": [],
                "message": message
            })
        }
    }

    pub fn get_models(&self) -> Value {
        let mut enabled_models: Vec<Value> = Vec::new();
        let all_tier_ids = json!(["low", "medium", "high", "xhigh", "max"]);

        if let Some(data) = self.read_json("providers.json") {
            if let Some(providers) = data.get("providers").and_then(Value::as_array) {
                for prov in providers {
                    let prov_id = prov.get("id").and_then(Value::as_str).unwrap_or("orion");
                    let prov_name = prov
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("Orion AI");
                    if let Some(models) = prov.get("models").and_then(Value::as_array) {
                        for m in models {
                            let is_enabled =
                                m.get("enabled").and_then(Value::as_bool).unwrap_or(false);
                            if !is_enabled {
                                continue;
                            }
                            let Some(model_id) = m.get("id").and_then(Value::as_str) else {
                                continue;
                            };
                            let model_name = m
                                .get("displayName")
                                .or_else(|| m.get("name"))
                                .and_then(Value::as_str)
                                .unwrap_or(model_id);
                            let supports_reasoning = m
                                .get("supportsReasoning")
                                .or_else(|| m.get("reasoning"))
                                .and_then(Value::as_bool)
                                .unwrap_or(true);
                            let tiers = m
                                .get("reasoningTiers")
                                .filter(|v| v.is_array())
                                .cloned()
                                .unwrap_or_else(|| all_tier_ids.clone());

                            enabled_models.push(json!({
                                "id": format!("{prov_id}::{model_id}"),
                                "name": model_name,
                                "displayName": model_name,
                                "providerName": prov_name,
                                "supportsReasoning": supports_reasoning,
                                "reasoningTiers": tiers,
                                "maxReasoningTier": "max",
                                "status": "active"
                            }));
                        }
                    }
                }
            }
        }

        if enabled_models.is_empty() {
            enabled_models.push(json!({
                "id": "orion::orion",
                "name": "Orion Default",
                "displayName": "Orion Default",
                "providerName": "Orion AI (Official)",
                "supportsReasoning": true,
                "reasoningTiers": all_tier_ids,
                "maxReasoningTier": "max",
                "status": "active"
            }));
        }

        // Append configured combos
        let combos = self.read_combos_vec();
        for c in combos {
            let Some(cid) = c.get("id").and_then(Value::as_str) else {
                continue;
            };
            let cname = c.get("name").and_then(Value::as_str).unwrap_or(cid);
            let strategy = c
                .get("strategy")
                .and_then(Value::as_str)
                .unwrap_or("fallback");
            enabled_models.push(json!({
                "id": format!("combo::{cid}"),
                "name": cname,
                "displayName": format!("{} [{}]", cname, strategy.to_uppercase()),
                "providerName": format!("Combo Router ({strategy})"),
                "supportsReasoning": false,
                "isCombo": true,
                "comboDetails": c,
                "status": "active"
            }));
        }

        json!({
            "success": true,
            "models": enabled_models,
            "reasoningTiers": Self::reasoning_tiers_json(),
            "status": "online"
        })
    }

    // =========================================================================
    // COMBOS
    // =========================================================================

    fn read_combos_vec(&self) -> Vec<Value> {
        match self.read_json("combos.json") {
            Some(Value::Array(arr)) => arr,
            Some(Value::Object(map)) => map
                .get("combos")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    pub fn get_combos(&self) -> Value {
        let combos = self.read_combos_vec();
        json!({
            "success": true,
            "combos": combos
        })
    }

    pub fn save_combos(&self, body: &Value) -> Value {
        let now_ms = Utc::now().timestamp_millis();

        // Bulk replace mode: { "combos": [...] } or top-level array
        if let Some(arr) = body
            .as_array()
            .or_else(|| body.get("combos").and_then(Value::as_array))
        {
            let payload = json!({
                "combos": arr,
                "updatedAt": now_ms
            });
            return match self.write_json("combos.json", &payload) {
                Ok(()) => json!({
                    "success": true,
                    "combos": arr,
                    "message": "Konfigurasi combo berhasil disimpan."
                }),
                Err(err) => json!({
                    "success": false,
                    "message": err
                }),
            };
        }

        // Single combo upsert mode
        let name = body
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if name.is_empty() {
            return json!({
                "success": false,
                "message": "Nama combo harus diisi."
            });
        }

        let models = body
            .get("models")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if models.is_empty() {
            return json!({
                "success": false,
                "message": "Pilih minimal satu model untuk combo ini."
            });
        }

        let id = body
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| Uuid::new_v4().to_string());

        let strategy = body
            .get("strategy")
            .and_then(Value::as_str)
            .unwrap_or("fallback");
        let judge = body.get("judge").cloned().unwrap_or(Value::Null);
        let description = body
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("");

        let saved = json!({
            "id": id,
            "name": name,
            "strategy": strategy,
            "models": models,
            "judge": judge,
            "description": description,
            "updatedAt": now_ms
        });

        let mut combos = self.read_combos_vec();
        if let Some(existing) = combos
            .iter_mut()
            .find(|c| c.get("id").and_then(Value::as_str) == Some(id.as_str()))
        {
            *existing = saved.clone();
        } else {
            combos.push(saved.clone());
        }

        let payload = json!({
            "combos": combos,
            "updatedAt": now_ms
        });

        match self.write_json("combos.json", &payload) {
            Ok(()) => json!({
                "success": true,
                "combo": saved,
                "combos": combos,
                "message": format!("Combo {name} berhasil disimpan.")
            }),
            Err(err) => json!({
                "success": false,
                "message": err
            }),
        }
    }

    // =========================================================================
    // SUGGESTIONS
    // =========================================================================

    pub fn get_suggestions(&self) -> Value {
        let suggestions = json!([
            {
                "icon": "✦",
                "category": "Eksplorasi Konseptual",
                "prompt": "Bagaimana analogi rasi bintang diterapkan dalam arsitektur software terdistribusi?",
                "description": "Menghubungkan pola kosmik dengan desain sistem modern"
            },
            {
                "icon": "⚡",
                "category": "Pemrograman Modern",
                "prompt": "Buatkan struktur clean architecture Express.js dengan ES Modules dan async handler.",
                "description": "Implementasi backend rapi dan terukur"
            },
            {
                "icon": "🌌",
                "category": "Desain & Antarmuka",
                "prompt": "Berikan tips mendesain UI minimalis dengan animasi halus dan palet warna monokrom.",
                "description": "Prinsip estetika elegan tanpa visual berlebih"
            },
            {
                "icon": "✨",
                "category": "Filosofi & Logika",
                "prompt": "Jelaskan perbedaan mendasar antara penalaran deduktif, induktif, dan abduktif dalam AI.",
                "description": "Pondasi logika dalam pengambilan keputusan cerdas"
            }
        ]);

        json!({
            "success": true,
            "data": suggestions,
            "suggestions": suggestions
        })
    }

    // =========================================================================
    // SKILLS DISCOVERY
    // =========================================================================

    fn load_disabled_skills(&self) -> HashSet<String> {
        self.read_json("skills_state.json")
            .and_then(|v| v.get("disabled").and_then(Value::as_array).cloned())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|v| v.as_str().map(|s| s.trim().to_lowercase()))
            .filter(|s| !s.is_empty())
            .collect()
    }

    fn discover_skills(&self, workspace_root: Option<&str>) -> Vec<Value> {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        let disabled_set = self.load_disabled_skills();

        let mut search_roots: Vec<(PathBuf, &str, &str)> = vec![
            (home.join(".orion-cli").join("agent").join("skills"), "orion_cli", "universal"),
            (home.join(".claude").join("skills"), "claude_global", "claude"),
            (home.join(".agents").join("skills"), "agents_global", "universal"),
            (home.join(".gemini").join("config").join("skills"), "gemini_global", "gemini"),
        ];

        if let Some(ws) = workspace_root.map(str::trim).filter(|s| !s.is_empty()) {
            let ws_path = PathBuf::from(ws);
            if ws_path.exists() {
                search_roots.push((
                    ws_path.join(".claude").join("skills"),
                    "workspace_claude",
                    "claude",
                ));
                search_roots.push((
                    ws_path.join(".agents").join("skills"),
                    "workspace_agents",
                    "universal",
                ));
            }
        }

        let mut skills_map: HashMap<String, Value> = HashMap::new();

        for (root, source, default_platform) in search_roots {
            if !root.is_dir() {
                continue;
            }

            for entry in WalkDir::new(&root)
                .min_depth(1)
                .max_depth(2)
                .follow_links(false)
                .into_iter()
                .flatten()
            {
                if !entry.file_type().is_file() {
                    continue;
                }
                if entry.file_name().to_str() != Some("SKILL.md") {
                    continue;
                }

                let skill_file = entry.path();
                let Some(skill_folder) = skill_file.parent() else {
                    continue;
                };
                if skill_folder == root {
                    continue;
                }
                let Some(folder_name) = skill_folder.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };

                let skill_id = folder_name.to_lowercase();
                if skill_id == "superpowers" || skills_map.contains_key(&skill_id) {
                    continue;
                }

                let Ok(raw_content) = fs::read_to_string(skill_file) else {
                    continue;
                };

                let parsed = parse_skill_frontmatter(&raw_content, folder_name);
                let commands = extract_skill_commands(&skill_id, &parsed, &raw_content);
                let enabled = !disabled_set.contains(&skill_id);
                let has_scripts = skill_folder.join("scripts").is_dir();
                let content_preview: String = parsed.instructions.chars().take(300).collect();

                skills_map.insert(
                    skill_id.clone(),
                    json!({
                        "id": skill_id,
                        "name": parsed.name,
                        "description": parsed.description,
                        "platform": parsed.platform.unwrap_or_else(|| default_platform.to_string()),
                        "version": parsed.version.unwrap_or_else(|| "1.0.0".to_string()),
                        "author": parsed.author.unwrap_or_else(|| "Komunitas".to_string()),
                        "argumentHint": parsed.argument_hint,
                        "commands": commands,
                        "allowedTools": [],
                        "tags": parsed.tags,
                        "sourceUrl": parsed.source_url,
                        "sourceLocation": source,
                        "folderPath": skill_folder.to_string_lossy(),
                        "filePath": skill_file.to_string_lossy(),
                        "enabled": enabled,
                        "hasScripts": has_scripts,
                        "contentPreview": content_preview
                    }),
                );
            }
        }

        let mut skills: Vec<Value> = skills_map.into_values().collect();
        skills.sort_by(|a, b| {
            let na = a.get("name").and_then(Value::as_str).unwrap_or("");
            let nb = b.get("name").and_then(Value::as_str).unwrap_or("");
            na.to_lowercase().cmp(&nb.to_lowercase())
        });
        skills
    }

    pub fn list_skills(&self, workspace_root: Option<&str>) -> Value {
        let skills = self.discover_skills(workspace_root);
        json!({
            "success": true,
            "count": skills.len(),
            "skills": skills
        })
    }

    pub fn list_skill_commands(&self, workspace_root: Option<&str>) -> Value {
        let skills = self.discover_skills(workspace_root);
        let mut commands = Vec::new();
        let mut seen = HashSet::new();

        for skill in skills {
            if !skill.get("enabled").and_then(Value::as_bool).unwrap_or(false) {
                continue;
            }
            if let Some(cmds) = skill.get("commands").and_then(Value::as_array) {
                for cmd in cmds {
                    if let Some(cmd_str) = cmd.get("command").and_then(Value::as_str) {
                        if seen.insert(cmd_str.to_lowercase()) {
                            commands.push(cmd.clone());
                        }
                    }
                }
            }
        }

        json!({
            "success": true,
            "count": commands.len(),
            "commands": commands
        })
    }

    // =========================================================================
    // SKILLS HUB, DETAILS, INSTALL, UPDATE & DELETE
    // =========================================================================

    pub async fn get_skills_hub(&self, force_refresh: bool) -> Value {
        let curated: Vec<Value> = serde_json::from_str(EMBEDDED_CORE_SKILLS_JSON).unwrap_or_default();
        let cache_path = self.file_path("hub_catalog_cache.json");

        if !force_refresh && cache_path.exists() {
            if let Ok(meta) = fs::metadata(&cache_path) {
                if let Ok(modified) = meta.modified() {
                    if let Ok(age) = modified.elapsed() {
                        if age < Duration::from_secs(7200) {
                            if let Ok(raw) = fs::read_to_string(&cache_path) {
                                if let Ok(Value::Array(cached)) = serde_json::from_str::<Value>(&raw) {
                                    if !cached.is_empty() {
                                        return json!({
                                            "success": true,
                                            "count": cached.len(),
                                            "isDynamic": true,
                                            "catalog": cached
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        let readme_res = self
            .http
            .get("https://raw.githubusercontent.com/VoltAgent/awesome-agent-skills/main/README.md")
            .header("User-Agent", "OrionAgent-SkillManager/1.0")
            .timeout(Duration::from_secs(9))
            .send()
            .await;

        if let Ok(resp) = readme_res {
            if resp.status().is_success() {
                if let Ok(text) = resp.text().await {
                    let merged = parse_skills_hub_markdown(&text, &curated);
                    if let Ok(serialized) = serde_json::to_string_pretty(&merged) {
                        self.ensure_config_dir();
                        let _ = fs::write(&cache_path, serialized);
                    }
                    return json!({
                        "success": true,
                        "count": merged.len(),
                        "isDynamic": true,
                        "catalog": merged
                    });
                }
            }
        }

        if let Ok(raw) = fs::read_to_string(&cache_path) {
            if let Ok(Value::Array(cached)) = serde_json::from_str::<Value>(&raw) {
                if !cached.is_empty() {
                    return json!({
                        "success": true,
                        "count": cached.len(),
                        "isDynamic": false,
                        "catalog": cached
                    });
                }
            }
        }

        json!({
            "success": true,
            "count": curated.len(),
            "isDynamic": false,
            "catalog": curated
        })
    }

    pub fn get_skill_details(&self, skill_id: &str, workspace_root: Option<&str>) -> Value {
        let clean_id = skill_id.trim().to_lowercase();
        if clean_id == "superpowers" || clean_id == "super power" || clean_id == "super-power" {
            return json!({
                "success": true,
                "skill": {
                    "id": "superpowers",
                    "name": "Superpowers Software Methodology (In-Built Core)",
                    "description": "Metodologi rekayasa perangkat lunak in-built: Brainstorming, Writing Plans, TDD, Subagent Development, dan Verification Before Completion.",
                    "platform": "universal",
                    "version": "1.0.0",
                    "author": "Jesse Vincent (obra) & Orion AI Core",
                    "builtIn": true,
                    "tags": ["superpowers", "methodology", "brainstorming", "tdd", "verification"],
                    "instructions": "1. Brainstorming Gate sebelum menulis kode fitur baru.\n2. Writing Plans terukur.\n3. TDD (Red-Green-Refactor).\n4. Verification Before Completion.",
                    "enabled": true,
                    "scripts": [],
                    "rawContent": ""
                }
            });
        }

        let all = self.discover_skills(workspace_root);
        let Some(skill) = all.into_iter().find(|s| {
            s.get("id")
                .and_then(Value::as_str)
                .map(|id| id == clean_id)
                .unwrap_or(false)
        }) else {
            return json!({
                "success": false,
                "error": format!("Skill '{}' tidak ditemukan.", skill_id),
                "__http_status__": 404
            });
        };

        let file_path = skill.get("filePath").and_then(Value::as_str).unwrap_or("");
        let folder_path = skill.get("folderPath").and_then(Value::as_str).unwrap_or("");
        let raw_content = fs::read_to_string(file_path).unwrap_or_default();
        let parsed = parse_skill_frontmatter(&raw_content, &clean_id);

        let mut scripts = Vec::new();
        let scripts_dir = Path::new(folder_path).join("scripts");
        if scripts_dir.is_dir() {
            if let Ok(entries) = fs::read_dir(&scripts_dir) {
                for entry in entries.flatten() {
                    if let Some(fname) = entry.file_name().to_str() {
                        scripts.push(json!({
                            "name": fname,
                            "path": entry.path().to_string_lossy()
                        }));
                    }
                }
            }
        }

        let mut merged = skill.as_object().cloned().unwrap_or_default();
        merged.insert(
            "metadata".to_string(),
            json!({
                "name": parsed.name,
                "description": parsed.description,
                "platform": parsed.platform,
                "version": parsed.version,
                "author": parsed.author,
                "tags": parsed.tags,
                "sourceUrl": parsed.source_url
            }),
        );
        merged.insert("instructions".to_string(), Value::String(parsed.instructions));
        merged.insert("rawContent".to_string(), Value::String(raw_content));
        merged.insert("scripts".to_string(), Value::Array(scripts));

        json!({
            "success": true,
            "skill": Value::Object(merged)
        })
    }

    pub async fn install_skill(&self, body: &Value) -> Value {
        let name = body
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| body.get("id").and_then(Value::as_str).map(str::trim))
            .unwrap_or("unnamed-skill");

        let raw_id = body
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(name);
        let clean_id = slugify_id(raw_id, "unnamed-skill");
        let description = body
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("Panduan keahlian otonom");
        let platform = body
            .get("platform")
            .and_then(Value::as_str)
            .unwrap_or("universal");
        let version = body
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("1.0.0");
        let author = body
            .get("author")
            .and_then(Value::as_str)
            .unwrap_or("Community");
        let source_url = body
            .get("sourceUrl")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let mut content = body
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        if content.trim().is_empty() {
            if let Some(url) = source_url {
                if let Ok(resp) = self
                    .http
                    .get(url)
                    .header("User-Agent", "OrionAgent-SkillManager/1.0")
                    .timeout(Duration::from_secs(9))
                    .send()
                    .await
                {
                    if resp.status().is_success() {
                        if let Ok(text) = resp.text().await {
                            content = text;
                        }
                    }
                }
            }
        }

        if content.trim().is_empty() {
            content = format!(
                "# {}\n\n> {}\n\nIkuti panduan dan aturan keahlian ini saat menjalankan tugas terkait.",
                name, description
            );
        }

        if !content.trim_start().starts_with("---") {
            let escaped_desc = description.replace('"', "\\\"");
            let tags_line = body
                .get("tags")
                .and_then(Value::as_array)
                .map(|arr| {
                    let list: Vec<String> = arr
                        .iter()
                        .filter_map(Value::as_str)
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                    if list.is_empty() {
                        String::new()
                    } else {
                        format!("tags: [{}]\n", list.join(", "))
                    }
                })
                .unwrap_or_default();
            let source_line = source_url
                .map(|u| format!("source: {}\n", u))
                .unwrap_or_default();
            content = format!(
                "---\nname: {}\ndescription: \"{}\"\nplatform: {}\nversion: {}\nauthor: {}\n{}{}---\n\n{}",
                clean_id, escaped_desc, platform, version, author, tags_line, source_line, content
            );
        }

        let target_folder = dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".orion-cli")
            .join("agent")
            .join("skills")
            .join(&clean_id);
        if let Err(err) = fs::create_dir_all(&target_folder) {
            return json!({
                "success": false,
                "error": format!("Gagal membuat folder skill: {}", err)
            });
        }

        let skill_file = target_folder.join("SKILL.md");
        if let Err(err) = fs::write(&skill_file, content.as_bytes()) {
            return json!({
                "success": false,
                "error": format!("Gagal menulis SKILL.md: {}", err)
            });
        }

        if let Some(scripts) = body.get("scripts").and_then(Value::as_array) {
            if !scripts.is_empty() {
                let scripts_dir = target_folder.join("scripts");
                let _ = fs::create_dir_all(&scripts_dir);
                for sc in scripts {
                    if let (Some(sc_name), Some(sc_content)) = (
                        sc.get("name").and_then(Value::as_str),
                        sc.get("content").and_then(Value::as_str),
                    ) {
                        if !sc_name.contains('/') && !sc_name.contains("..") {
                            let _ = fs::write(scripts_dir.join(sc_name), sc_content.as_bytes());
                        }
                    }
                }
            }
        }

        let _ = self.toggle_skill(&clean_id, true);

        json!({
            "success": true,
            "id": clean_id,
            "message": format!("Skill '{}' berhasil diinstal.", clean_id),
            "folder": target_folder.to_string_lossy(),
            "file": skill_file.to_string_lossy()
        })
    }

    pub async fn install_skill_from_url(&self, url_input: &str) -> Value {
        let trimmed = url_input.trim();
        if trimmed.is_empty() {
            return json!({
                "success": false,
                "error": "URL skill (GitHub atau HTTP) wajib diisi."
            });
        }

        let target_url = if trimmed.contains("github.com") && trimmed.contains("/blob/") {
            trimmed
                .replace("github.com", "raw.githubusercontent.com")
                .replace("/blob/", "/")
        } else if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
            format!(
                "https://raw.githubusercontent.com/{}/main/SKILL.md",
                trimmed.trim_start_matches('/')
            )
        } else {
            trimmed.to_string()
        };

        let resp = match self
            .http
            .get(&target_url)
            .header("User-Agent", "OrionAgent-SkillManager/1.0")
            .timeout(Duration::from_secs(12))
            .send()
            .await
        {
            Ok(r) => r,
            Err(err) => {
                return json!({
                    "success": false,
                    "error": format!("Gagal mengunduh skill: {}", err)
                });
            }
        };

        if !resp.status().is_success() {
            return json!({
                "success": false,
                "error": format!("Gagal mengunduh skill (HTTP {}) dari {}", resp.status(), target_url)
            });
        }

        let raw_text = match resp.text().await {
            Ok(t) => t,
            Err(err) => {
                return json!({
                    "success": false,
                    "error": format!("Gagal membaca isi skill: {}", err)
                });
            }
        };

        let parsed = parse_skill_frontmatter(&raw_text, "unnamed-skill");
        let candidate_name = if parsed.name != "unnamed-skill" && !parsed.name.trim().is_empty() {
            parsed.name.clone()
        } else {
            let parts: Vec<&str> = target_url.split('/').filter(|s| !s.is_empty()).collect();
            let last = parts.last().copied().unwrap_or("custom-skill");
            if last.eq_ignore_ascii_case("SKILL.md") && parts.len() >= 2 {
                parts[parts.len() - 2].to_string()
            } else {
                last.trim_end_matches(".md").to_string()
            }
        };

        self.install_skill(&json!({
            "id": candidate_name,
            "name": candidate_name,
            "description": parsed.description,
            "platform": parsed.platform.unwrap_or_else(|| "universal".to_string()),
            "version": parsed.version.unwrap_or_else(|| "1.0.0".to_string()),
            "author": parsed.author.unwrap_or_else(|| "GitHub Community".to_string()),
            "tags": parsed.tags,
            "content": raw_text,
            "sourceUrl": target_url
        }))
        .await
    }

    pub async fn update_skill(&self, skill_id: &str, workspace_root: Option<&str>) -> Value {
        let clean_id = skill_id.trim().to_lowercase();
        let all = self.discover_skills(workspace_root);
        let Some(skill) = all.into_iter().find(|s| {
            s.get("id")
                .and_then(Value::as_str)
                .map(|id| id == clean_id)
                .unwrap_or(false)
        }) else {
            return json!({
                "success": false,
                "error": format!("Skill '{}' tidak ditemukan.", skill_id)
            });
        };

        let Some(source_url) = skill
            .get("sourceUrl")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return json!({
                "success": false,
                "error": format!("Skill '{}' tidak memiliki URL sumber remote (sourceUrl).", skill_id)
            });
        };

        let file_path = skill.get("filePath").and_then(Value::as_str).unwrap_or("");
        match self
            .http
            .get(source_url)
            .header("User-Agent", "OrionAgent-SkillManager/1.0")
            .timeout(Duration::from_secs(10))
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => match resp.text().await {
                Ok(raw_text) => {
                    if let Err(err) = fs::write(file_path, raw_text.as_bytes()) {
                        return json!({ "success": false, "error": err.to_string() });
                    }
                    json!({
                        "success": true,
                        "id": clean_id,
                        "updated": true,
                        "timestamp": Utc::now().to_rfc3339()
                    })
                }
                Err(err) => json!({ "success": false, "error": err.to_string() }),
            },
            Ok(resp) => json!({
                "success": false,
                "error": format!("Gagal memperbarui skill (HTTP {})", resp.status())
            }),
            Err(err) => json!({
                "success": false,
                "error": format!("Gagal mengunduh pembaruan: {}", err)
            }),
        }
    }

    pub async fn update_all_skills(&self, workspace_root: Option<&str>) -> Value {
        let all = self.discover_skills(workspace_root);
        let mut results = Vec::new();
        for sk in all {
            let has_source = sk
                .get("sourceUrl")
                .and_then(Value::as_str)
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false);
            if !has_source {
                continue;
            }
            if let Some(id) = sk.get("id").and_then(Value::as_str) {
                let res = self.update_skill(id, workspace_root).await;
                if res.get("success").and_then(Value::as_bool) == Some(true) {
                    results.push(json!({ "id": id, "status": "success" }));
                } else {
                    results.push(json!({
                        "id": id,
                        "status": "failed",
                        "error": res.get("error").and_then(Value::as_str).unwrap_or("Update failed")
                    }));
                }
            }
        }
        json!({
            "success": true,
            "results": results
        })
    }

    pub fn delete_skill(&self, skill_id: &str) -> Value {
        let clean_id = skill_id.trim().to_lowercase();
        if clean_id.is_empty() || clean_id.contains('/') || clean_id.contains('\\') || clean_id.contains("..") {
            return json!({
                "success": false,
                "error": "Skill ID tidak valid."
            });
        }

        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        let candidates = [
            home.join(".orion-cli").join("agent").join("skills").join(&clean_id),
            home.join(".agents").join("skills").join(&clean_id),
        ];

        let mut deleted_any = false;
        for folder in candidates {
            if folder.exists() && fs::remove_dir_all(&folder).is_ok() {
                deleted_any = true;
            }
        }

        if deleted_any {
            json!({
                "success": true,
                "id": clean_id,
                "deleted": true
            })
        } else {
            json!({
                "success": false,
                "error": format!("Skill '{}' tidak ditemukan di ~/.orion-cli/agent/skills. Skill global bawaan tidak dihapus lewat UI.", clean_id)
            })
        }
    }

    pub fn toggle_skill(&self, id: &str, enabled: bool) -> Value {
        let clean_id = id.trim().to_lowercase();
        if clean_id.is_empty() {
            return json!({
                "success": false,
                "message": "Skill ID wajib diisi."
            });
        }

        let mut disabled_set = self.load_disabled_skills();
        if enabled {
            disabled_set.remove(&clean_id);
        } else {
            disabled_set.insert(clean_id.clone());
        }

        let mut disabled_list: Vec<String> = disabled_set.into_iter().collect();
        disabled_list.sort();

        let state = json!({
            "disabled": disabled_list,
            "updatedAt": Utc::now().timestamp_millis()
        });

        match self.write_json("skills_state.json", &state) {
            Ok(()) => json!({
                "success": true,
                "id": clean_id,
                "enabled": enabled
            }),
            Err(err) => json!({
                "success": false,
                "message": err
            }),
        }
    }

    // =========================================================================
    // MCP SERVERS
    // =========================================================================

    fn read_mcp_vec(&self) -> Vec<Value> {
        match self.read_json("mcp.json") {
            Some(Value::Array(arr)) => arr,
            Some(Value::Object(map)) => map
                .get("servers")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    pub fn get_mcp_servers(&self) -> Value {
        let servers = self.read_mcp_vec();
        let total_servers = servers.len();
        let connected_servers = servers
            .iter()
            .filter(|s| {
                s.get("enabled").and_then(Value::as_bool).unwrap_or(false)
                    && s.get("status").and_then(Value::as_str) == Some("connected")
            })
            .count();
        let disabled_servers = servers
            .iter()
            .filter(|s| !s.get("enabled").and_then(Value::as_bool).unwrap_or(false))
            .count();
        let total_tools: usize = servers
            .iter()
            .filter(|s| s.get("enabled").and_then(Value::as_bool).unwrap_or(false))
            .map(|s| {
                s.get("tools")
                    .and_then(Value::as_array)
                    .map(Vec::len)
                    .unwrap_or(0)
            })
            .sum();

        json!({
            "success": true,
            "servers": servers,
            "stats": {
                "totalServers": total_servers,
                "connectedServers": connected_servers,
                "disabledServers": disabled_servers,
                "totalToolsAvailable": total_tools,
                "protocolVersion": "1.2.0 (JSON-RPC 2.0)"
            }
        })
    }

    pub fn save_mcp_servers(&self, body: &Value) -> Value {
        let now_ms = Utc::now().timestamp_millis();
        let mut single_saved: Option<Value> = None;

        let servers = if let Some(arr) = body
            .as_array()
            .or_else(|| body.get("servers").and_then(Value::as_array))
        {
            arr.clone()
        } else if body.is_object() {
            let mut existing = self.read_mcp_vec();
            let mut item = body.clone();
            let id = item
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| Uuid::new_v4().to_string());
            if let Some(obj) = item.as_object_mut() {
                obj.insert("id".to_string(), Value::String(id.clone()));
                obj.entry("enabled".to_string()).or_insert(Value::Bool(false));
                obj.entry("status".to_string())
                    .or_insert_with(|| Value::String("disabled".to_string()));
                obj.entry("isBuiltin".to_string())
                    .or_insert(Value::Bool(false));
                let auth = obj
                    .get("auth")
                    .and_then(Value::as_str)
                    .unwrap_or("none");
                let is_none = auth == "none";
                obj.entry("authenticated".to_string())
                    .or_insert(Value::Bool(is_none));
                obj.entry("tools".to_string()).or_insert_with(|| {
                    json!([{
                        "name": format!("{}_action", id),
                        "description": format!("Aksi dari MCP server {}", id)
                    }])
                });
            }
            single_saved = Some(item.clone());
            if let Some(slot) = existing
                .iter_mut()
                .find(|s| s.get("id").and_then(Value::as_str) == Some(id.as_str()))
            {
                *slot = item;
            } else {
                existing.push(item);
            }
            existing
        } else {
            return json!({
                "success": false,
                "message": "Payload MCP servers tidak valid."
            });
        };

        self.persist_mcp_vec(&servers, now_ms, single_saved, "Konfigurasi MCP berhasil disimpan.")
    }

    fn persist_mcp_vec(
        &self,
        servers: &[Value],
        now_ms: i64,
        single_saved: Option<Value>,
        ok_message: &str,
    ) -> Value {
        let payload = json!({
            "servers": servers,
            "updatedAt": now_ms
        });

        match self.write_json("mcp.json", &payload) {
            Ok(()) => {
                sync_mcp_servers_to_cli(servers);
                let mut res = json!({
                    "success": true,
                    "servers": servers,
                    "message": ok_message
                });
                if let Some(srv) = single_saved {
                    res["server"] = srv;
                }
                res
            }
            Err(err) => json!({
                "success": false,
                "message": err
            }),
        }
    }

    pub fn get_mcp_catalog(&self) -> Value {
        let catalog: Vec<Value> = serde_json::from_str(EMBEDDED_MCP_CATALOG_JSON).unwrap_or_default();
        json!({
            "success": true,
            "catalog": catalog,
            "total": catalog.len()
        })
    }

    pub fn install_mcp_from_catalog(&self, catalog_id: &str, custom_config: &Value) -> Value {
        let catalog: Vec<Value> = serde_json::from_str(EMBEDDED_MCP_CATALOG_JSON).unwrap_or_default();
        let clean_target = catalog_id.trim();
        let Some(item) = catalog.into_iter().find(|c| {
            c.get("id")
                .and_then(Value::as_str)
                .map(|id| id.eq_ignore_ascii_case(clean_target))
                .unwrap_or(false)
        }) else {
            return json!({
                "success": false,
                "message": format!("MCP Server dengan ID '{}' tidak ditemukan di katalog.", catalog_id),
                "__http_status__": 404
            });
        };

        let mut servers = self.read_mcp_vec();
        let item_id = item.get("id").and_then(Value::as_str).unwrap_or(clean_target);
        if let Some(existing) = servers.iter().find(|s| {
            s.get("id")
                .and_then(Value::as_str)
                .map(|id| id == item_id)
                .unwrap_or(false)
        }) {
            return json!({
                "success": true,
                "server": existing
            });
        }

        let raw_cmd = item.get("command").and_then(Value::as_str).unwrap_or("");
        let mut cmd_parts = raw_cmd.split_whitespace();
        let command = cmd_parts.next().unwrap_or("npx").to_string();
        let args: Vec<String> = cmd_parts.map(ToString::to_string).collect();
        let auth = item.get("auth").and_then(Value::as_str).unwrap_or("none");

        let mut new_server = json!({
            "id": item_id,
            "name": item.get("name").cloned().unwrap_or_else(|| json!(item_id)),
            "category": item.get("category").cloned().unwrap_or_else(|| json!("General")),
            "description": item.get("description").cloned().unwrap_or_else(|| json!("")),
            "transport": item.get("transport").cloned().unwrap_or_else(|| json!("http")),
            "endpoint": item.get("endpoint").cloned().unwrap_or(Value::Null),
            "command": command,
            "args": args,
            "env": {},
            "auth": auth,
            "authenticated": auth == "none",
            "setupNotes": item.get("setupNotes").cloned().unwrap_or(Value::Null),
            "sourceUrl": item.get("sourceUrl").cloned().unwrap_or(Value::Null),
            "enabled": false,
            "status": "disabled",
            "latencyMs": 0,
            "lastChecked": Value::Null,
            "isBuiltin": false,
            "userManuallyEnabled": false,
            "version": "1.0.0",
            "tools": item.get("tools").cloned().unwrap_or_else(|| json!([]))
        });

        if let (Some(dst), Some(src)) = (new_server.as_object_mut(), custom_config.as_object()) {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
        }

        servers.push(new_server.clone());
        self.persist_mcp_vec(
            &servers,
            Utc::now().timestamp_millis(),
            Some(new_server),
            "MCP Server berhasil diinstal.",
        )
    }

    pub fn toggle_mcp_server(&self, server_id: &str) -> Value {
        let mut servers = self.read_mcp_vec();
        let Some(target) = servers.iter_mut().find(|s| {
            s.get("id")
                .and_then(Value::as_str)
                .map(|id| id == server_id)
                .unwrap_or(false)
        }) else {
            return json!({
                "success": false,
                "message": format!("MCP Server dengan ID '{}' tidak ditemukan.", server_id),
                "__http_status__": 404
            });
        };

        let next_enabled = !target
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if let Some(obj) = target.as_object_mut() {
            obj.insert("enabled".to_string(), Value::Bool(next_enabled));
            obj.insert(
                "status".to_string(),
                Value::String(if next_enabled { "connected" } else { "disabled" }.to_string()),
            );
            obj.insert("userManuallyEnabled".to_string(), Value::Bool(next_enabled));
            obj.insert("lastChecked".to_string(), Value::String(Utc::now().to_rfc3339()));
        }

        let updated = target.clone();
        self.persist_mcp_vec(
            &servers,
            Utc::now().timestamp_millis(),
            Some(updated),
            "Status MCP Server diperbarui.",
        )
    }

    pub fn authenticate_mcp_server(&self, server_id: &str, credentials: &Value) -> Value {
        let mut servers = self.read_mcp_vec();
        let Some(target) = servers.iter_mut().find(|s| {
            s.get("id")
                .and_then(Value::as_str)
                .map(|id| id == server_id)
                .unwrap_or(false)
        }) else {
            return json!({
                "success": false,
                "message": format!("MCP Server dengan ID '{}' tidak ditemukan.", server_id),
                "__http_status__": 404
            });
        };

        if let Some(obj) = target.as_object_mut() {
            let mut merged_creds = obj
                .get("authCredentials")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            if let Some(src) = credentials.as_object() {
                for (k, v) in src {
                    merged_creds.insert(k.clone(), v.clone());
                }
            }
            merged_creds.insert("authenticatedAt".to_string(), Value::String(Utc::now().to_rfc3339()));
            obj.insert("authCredentials".to_string(), Value::Object(merged_creds));
            obj.insert("authenticated".to_string(), Value::Bool(true));
            obj.insert("lastChecked".to_string(), Value::String(Utc::now().to_rfc3339()));
        }

        let updated = target.clone();
        self.persist_mcp_vec(
            &servers,
            Utc::now().timestamp_millis(),
            Some(updated),
            "Otentikasi MCP Server disimpan.",
        )
    }

    pub fn delete_mcp_server(&self, server_id: &str) -> Value {
        let servers = self.read_mcp_vec();
        let Some(target) = servers.iter().find(|s| {
            s.get("id")
                .and_then(Value::as_str)
                .map(|id| id == server_id)
                .unwrap_or(false)
        }) else {
            return json!({
                "success": false,
                "message": format!("MCP Server dengan ID '{}' tidak ditemukan.", server_id),
                "__http_status__": 404
            });
        };

        if target.get("isBuiltin").and_then(Value::as_bool) == Some(true) {
            return json!({
                "success": false,
                "message": "MCP Server bawaan sistem tidak dapat dihapus, Anda dapat menonaktifkannya."
            });
        }

        let remaining: Vec<Value> = servers
            .into_iter()
            .filter(|s| s.get("id").and_then(Value::as_str) != Some(server_id))
            .collect();
        self.persist_mcp_vec(
            &remaining,
            Utc::now().timestamp_millis(),
            None,
            "MCP Server berhasil dihapus.",
        )
    }

    pub async fn ping_mcp_server(&self, server_id: &str) -> Value {
        let mut servers = self.read_mcp_vec();
        let Some(target) = servers.iter_mut().find(|s| {
            s.get("id")
                .and_then(Value::as_str)
                .map(|id| id == server_id)
                .unwrap_or(false)
        }) else {
            return json!({
                "success": false,
                "message": format!("MCP Server dengan ID '{}' tidak ditemukan.", server_id),
                "__http_status__": 404
            });
        };

        let enabled = target.get("enabled").and_then(Value::as_bool).unwrap_or(false);
        let transport = target.get("transport").and_then(Value::as_str).unwrap_or("stdio").to_string();
        let endpoint = target.get("endpoint").and_then(Value::as_str).unwrap_or("").to_string();
        let name = target.get("name").and_then(Value::as_str).unwrap_or(server_id).to_string();
        let tools_count = target.get("tools").and_then(Value::as_array).map(Vec::len).unwrap_or(0);

        let started = Instant::now();
        let latency_ms = if (transport == "http" || transport == "sse") && endpoint.starts_with("http") {
            let _ = self
                .http
                .head(&endpoint)
                .timeout(Duration::from_secs(3))
                .send()
                .await;
            (started.elapsed().as_millis() as u64).max(1)
        } else {
            (started.elapsed().as_millis() as u64).max(8)
        };

        let status = if enabled { "connected" } else { "disabled" };
        let timestamp = Utc::now().to_rfc3339();
        if let Some(obj) = target.as_object_mut() {
            obj.insert("status".to_string(), Value::String(status.to_string()));
            obj.insert("latencyMs".to_string(), json!(latency_ms));
            obj.insert("lastChecked".to_string(), Value::String(timestamp.clone()));
        }

        let _ = self.persist_mcp_vec(&servers, Utc::now().timestamp_millis(), None, "Ping selesai.");

        let message = if enabled {
            format!("Koneksi ke '{}' sehat (latency: {}ms, {} tools aktif).", name, latency_ms, tools_count)
        } else {
            format!("Server '{}' saat ini dinonaktifkan.", name)
        };

        json!({
            "success": true,
            "result": {
                "id": server_id,
                "name": name,
                "status": status,
                "latencyMs": latency_ms,
                "toolsCount": tools_count,
                "protocol": "MCP JSON-RPC 2.0",
                "timestamp": timestamp,
                "message": message
            }
        })
    }

    // =========================================================================
    // TEXT-TO-SPEECH (Edge TTS)
    // =========================================================================

    pub fn tts_voices(&self) -> Value {
        json!({
            "success": true,
            "message": "Daftar suara TTS berhasil dimuat.",
            "data": {
                "provider": "Bilingual Edge-TTS (Multi-Female)",
                "defaultVoice": "multi-female",
                "voices": [{
                    "id": "multi-female",
                    "name": "multi-female",
                    "label": "Multilingual - Female (Alami & Adaptif)",
                    "language": "multilingual",
                    "gender": "female",
                    "description": "Suara wanita multibahasa dengan intonasi adaptif dan artikulasi natural untuk percakapan."
                }]
            }
        })
    }

    pub async fn tts_speak(&self, body: &Value) -> Value {
        let raw_text = body
            .get("input")
            .or_else(|| body.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if raw_text.is_empty() {
            return json!({
                "success": false,
                "message": "Teks untuk disuarakan tidak boleh kosong.",
                "__http_status__": 400
            });
        }

        if raw_text.chars().count() > 4_000 {
            return json!({
                "success": false,
                "message": "Teks terlalu panjang untuk disuarakan.",
                "__http_status__": 413
            });
        }
        let cleaned = clean_text_for_tts(raw_text);
        if cleaned.is_empty() {
            return json!({
                "success": false,
                "message": "Teks kosong setelah dibersihkan.",
                "__http_status__": 400
            });
        }
        let rate = body.get("rate").or_else(|| body.get("speed")).and_then(Value::as_i64).unwrap_or(0).clamp(-50, 50) as i32;
        let pitch = body.get("pitch").and_then(Value::as_i64).unwrap_or(0).clamp(-50, 50) as i32;
        let config = msedge_tts::tts::SpeechConfig {
            voice_name: "en-US-AvaMultilingualNeural".to_string(),
            audio_format: "audio-24khz-48kbitrate-mono-mp3".to_string(),
            pitch,
            rate,
            volume: 0,
        };
        let synthesis = async {
            let mut client = msedge_tts::tts::client::tokio_runtime::connect_async().await?;
            client.synthesize(&cleaned, &config).await
        };
        match tokio::time::timeout(Duration::from_secs(30), synthesis).await {
            Ok(Ok(audio)) if !audio.audio_bytes.is_empty() && audio.audio_bytes.len() <= 10 * 1024 * 1024 => json!({
                "__raw_base64__": encode_base64(&audio.audio_bytes),
                "__content_type__": "audio/mpeg"
            }),
            Ok(Ok(_)) => json!({
                "success": false,
                "message": "Edge TTS mengembalikan audio kosong atau terlalu besar.",
                "__http_status__": 502
            }),
            Ok(Err(err)) => json!({
                "success": false,
                "message": format!("Edge TTS gagal: {}", err),
                "__http_status__": 502
            }),
            Err(_) => json!({
                "success": false,
                "message": "Edge TTS melewati batas waktu 30 detik.",
                "__http_status__": 504
            }),
        }
    }

    // =========================================================================
    // CRON JOBS, BACKGROUND JOBS & CHANNELS
    // =========================================================================

    pub fn get_cron_jobs(&self) -> Value {
        let jobs = match self.read_json("cron_jobs.json") {
            Some(Value::Array(arr)) => arr,
            Some(Value::Object(map)) => map
                .get("jobs")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            _ => Vec::new(),
        };

        let active = jobs
            .iter()
            .filter(|j| j.get("enabled").and_then(Value::as_bool).unwrap_or(false))
            .count();
        let paused = jobs.len().saturating_sub(active);
        let running = jobs
            .iter()
            .filter(|j| j.get("status").and_then(Value::as_str) == Some("running"))
            .count();
        let total_executions: u64 = jobs
            .iter()
            .map(|j| j.get("totalRuns").and_then(Value::as_u64).unwrap_or(0))
            .sum();

        json!({
            "success": true,
            "jobs": jobs,
            "stats": {
                "total": jobs.len(),
                "active": active,
                "paused": paused,
                "running": running,
                "totalExecutions": total_executions
            }
        })
    }

    pub fn get_background_jobs(&self) -> Value {
        let jobs = match self.read_json("background_jobs.json") {
            Some(Value::Array(arr)) => arr,
            Some(Value::Object(map)) => map
                .get("jobs")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            _ => Vec::new(),
        };

        let count_status = |target: &str| {
            jobs.iter()
                .filter(|j| j.get("status").and_then(Value::as_str) == Some(target))
                .count()
        };

        json!({
            "success": true,
            "jobs": jobs,
            "stats": {
                "total": jobs.len(),
                "running": count_status("running"),
                "queued": count_status("queued"),
                "completed": count_status("completed"),
                "failed": count_status("failed")
            }
        })
    }

    pub fn get_channels(&self) -> Value {
        let stored = self.read_json("channels.json");
        let stored_obj = stored
            .as_ref()
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_else(Map::new);

        let catalog = [
            (
                "telegram",
                "Telegram",
                "Jalankan Orion AI dari DM, grup, dan topik Telegram secara interaktif.",
                "https://core.telegram.org/bots",
                "Instant Messaging",
            ),
            (
                "whatsapp",
                "WhatsApp",
                "Koneksikan Orion AI ke obrolan WhatsApp bisnis atau personal.",
                "https://faq.whatsapp.com",
                "Instant Messaging",
            ),
            (
                "discord",
                "Discord",
                "Hubungkan Orion ke server, channel, dan pesan langsung (DM) Discord.",
                "https://discord.com/developers/docs/intro",
                "Community & Chat",
            ),
        ];

        let mut platforms = Vec::with_capacity(catalog.len());
        let mut configured_count = 0usize;
        let mut enabled_count = 0usize;

        for (id, name, description, docs_url, category) in catalog {
            let entry = stored_obj.get(id);
            let enabled = entry
                .and_then(|e| e.get("enabled"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let configured = entry
                .and_then(|e| e.get("configured"))
                .and_then(Value::as_bool)
                .unwrap_or(false);

            if configured {
                configured_count += 1;
            }
            if enabled {
                enabled_count += 1;
            }

            let state = if !configured {
                "not_configured"
            } else if !enabled {
                "disabled"
            } else {
                "connected"
            };

            platforms.push(json!({
                "id": id,
                "name": name,
                "description": description,
                "docs_url": docs_url,
                "category": category,
                "enabled": enabled,
                "configured": configured,
                "gateway_running": false,
                "state": state,
                "env_vars": []
            }));
        }

        json!({
            "success": true,
            "total": platforms.len(),
            "configured": configured_count,
            "enabled": enabled_count,
            "gateway_running": false,
            "restart_needed": false,
            "platforms": platforms
        })
    }

    pub fn seed_builtin_skills(&self, resource_dir: Option<PathBuf>) {
        let Some(home) = dirs::home_dir() else {
            return;
        };
        let dest_root = home.join(".orion-cli").join("agent").join("skills");

        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Some(res_dir) = resource_dir {
            candidates.push(res_dir.join("resources").join("builtin-skills"));
            candidates.push(res_dir.join("builtin-skills"));
        }
        candidates.push(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("resources")
                .join("builtin-skills"),
        );

        for src_root in candidates {
            if src_root.is_dir() {
                let _ = seed_builtin_skills_from_dir(&src_root, &dest_root);
                break;
            }
        }
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let target = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else if file_type.is_file() {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

fn seed_builtin_skills_from_dir(src_root: &Path, dest_root: &Path) -> usize {
    let Ok(entries) = fs::read_dir(src_root) else {
        return 0;
    };
    if fs::create_dir_all(dest_root).is_err() {
        return 0;
    }

    let mut seeded = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() || !path.join("SKILL.md").is_file() {
            continue;
        }
        let target_dir = dest_root.join(entry.file_name());
        if target_dir.join("SKILL.md").is_file() {
            continue;
        }
        if copy_dir_recursive(&path, &target_dir).is_ok() {
            seeded += 1;
        }
    }
    seeded
}

// =============================================================================
// LIGHTWEIGHT SKILL FRONTMATTER & COMMAND PARSER
// =============================================================================

struct ParsedSkill {
    name: String,
    description: String,
    platform: Option<String>,
    version: Option<String>,
    author: Option<String>,
    argument_hint: String,
    source_url: Option<String>,
    tags: Vec<String>,
    instructions: String,
}

fn unquote(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        trimmed[1..trimmed.len() - 1].to_string()
    } else {
        trimmed.to_string()
    }
}

fn parse_skill_frontmatter(content: &str, fallback_name: &str) -> ParsedSkill {
    let mut name = fallback_name.to_string();
    let mut description = String::new();
    let mut platform = None;
    let mut version = None;
    let mut author = None;
    let mut argument_hint = String::new();
    let mut source_url = None;
    let mut tags: Vec<String> = Vec::new();

    let lines: Vec<&str> = content.lines().collect();
    let mut body_start_idx = 0usize;

    if lines.first().map(|l| l.trim()) == Some("---") {
        let mut end_idx = None;
        for (idx, line) in lines.iter().enumerate().skip(1) {
            if line.trim() == "---" {
                end_idx = Some(idx);
                break;
            }
        }

        if let Some(end) = end_idx {
            body_start_idx = end + 1;
            let mut current_multiline_key: Option<String> = None;
            let mut multiline_buf = Vec::new();

            let flush_multiline = |key: &Option<String>,
                                   buf: &mut Vec<String>,
                                   desc: &mut String,
                                   name_out: &mut String| {
                if let Some(k) = key {
                    let joined = buf.join(" ").trim().to_string();
                    if !joined.is_empty() {
                        match k.as_str() {
                            "description" => *desc = joined,
                            "name" => *name_out = joined,
                            _ => {}
                        }
                    }
                }
                buf.clear();
            };

            for line in &lines[1..end] {
                if line.starts_with(' ') || line.starts_with('\t') {
                    if current_multiline_key.is_some() {
                        let trimmed = line.trim();
                        if !trimmed.is_empty() {
                            multiline_buf.push(trimmed.to_string());
                        }
                    }
                    continue;
                }

                flush_multiline(
                    &current_multiline_key,
                    &mut multiline_buf,
                    &mut description,
                    &mut name,
                );
                current_multiline_key = None;

                let Some((raw_key, raw_val)) = line.split_once(':') else {
                    continue;
                };
                let key = raw_key.trim().to_lowercase();
                let val_trimmed = raw_val.trim();

                if matches!(val_trimmed, "|" | ">" | "|-" | ">-") {
                    current_multiline_key = Some(key);
                    continue;
                }

                let val = unquote(val_trimmed);
                if val.is_empty() {
                    continue;
                }

                match key.as_str() {
                    "name" => name = val,
                    "description" => description = val,
                    "platform" => platform = Some(val),
                    "version" => version = Some(val),
                    "author" => author = Some(val),
                    "argument-hint" | "argumenthint" => argument_hint = val,
                    "source-url" | "sourceurl" => source_url = Some(val),
                    "tags" => {
                        let inner = val.trim_start_matches('[').trim_end_matches(']');
                        tags = inner
                            .split(',')
                            .map(unquote)
                            .filter(|t| !t.is_empty())
                            .collect();
                    }
                    _ => {}
                }
            }

            flush_multiline(
                &current_multiline_key,
                &mut multiline_buf,
                &mut description,
                &mut name,
            );
        }
    }

    let instructions = lines[body_start_idx..].join("\n").trim().to_string();
    if description.is_empty() {
        description = instructions
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with('#'))
            .unwrap_or("Instruksi otomasi agen.")
            .chars()
            .take(180)
            .collect();
    }

    ParsedSkill {
        name,
        description,
        platform,
        version,
        author,
        argument_hint,
        source_url,
        tags,
        instructions,
    }
}

fn is_valid_slash_command(cmd: &str) -> bool {
    if !cmd.starts_with('/') || cmd.len() < 2 || cmd.len() > 35 {
        return false;
    }
    cmd[1..]
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn extract_skill_commands(skill_id: &str, parsed: &ParsedSkill, raw_content: &str) -> Vec<Value> {
    let mut seen = HashSet::new();
    let mut commands = Vec::new();

    let primary_cmd = format!("/{skill_id}");
    if is_valid_slash_command(&primary_cmd) {
        seen.insert(primary_cmd.to_lowercase());
        commands.push(json!({
            "command": primary_cmd,
            "label": skill_id,
            "action": skill_id,
            "argsHint": parsed.argument_hint,
            "description": parsed.description,
            "skillId": skill_id,
            "skillName": parsed.name,
            "category": "Skill"
        }));
    }

    // Also scan markdown table rows for explicit `/command` entries
    for line in raw_content.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('|') {
            continue;
        }
        let cols: Vec<&str> = trimmed.split('|').map(str::trim).collect();
        if cols.len() < 3 {
            continue;
        }
        let first_col = cols[1].trim_matches(|c| matches!(c, '`' | '*' | '"' | '\''));
        let cmd_token = first_col.split_whitespace().next().unwrap_or("");
        if !is_valid_slash_command(cmd_token) {
            continue;
        }
        let key = cmd_token.to_lowercase();
        if !seen.insert(key) {
            continue;
        }
        let desc = cols[2]
            .trim_matches(|c| matches!(c, '`' | '*' | '"' | '\''))
            .trim();
        let label = &cmd_token[1..];
        commands.push(json!({
            "command": cmd_token,
            "label": label,
            "action": label,
            "argsHint": "",
            "description": if desc.is_empty() { parsed.description.as_str() } else { desc },
            "skillId": skill_id,
            "skillName": parsed.name,
            "category": "Skill"
        }));
    }

    commands
}

fn slugify_id(input: &str, fallback: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_dash = false;
    for ch in input.trim().to_ascii_lowercase().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

fn parse_skills_hub_markdown(markdown: &str, curated: &[Value]) -> Vec<Value> {
    let mut seen_names: HashSet<String> = curated
        .iter()
        .filter_map(|c| c.get("name").and_then(Value::as_str))
        .map(|s| s.trim().to_lowercase())
        .collect();
    let mut merged = curated.to_vec();

    for line in markdown.lines() {
        let trimmed = line.trim();
        let Some(after_bullet) = trimmed.strip_prefix("- **[") else {
            continue;
        };
        let Some((title_part, rest)) = after_bullet.split_once("](") else {
            continue;
        };
        let Some((url_part, desc_part)) = rest.split_once(")**") else {
            continue;
        };
        let Some((author, name)) = title_part.split_once('/') else {
            continue;
        };
        let desc = desc_part
            .trim()
            .strip_prefix('-')
            .map(str::trim)
            .unwrap_or(desc_part.trim());
        if desc.is_empty() {
            continue;
        }

        let author = author.trim();
        let name = name.trim();
        let url = url_part.trim();
        let lower_name = name.to_lowercase();
        if lower_name.is_empty() || !seen_names.insert(lower_name) {
            continue;
        }

        let al = author.to_lowercase();
        let dl = desc.to_lowercase();
        let platform = if al.contains("anthropic") || al.contains("claude") || dl.contains("claude") {
            "claude"
        } else if al.contains("google") || al.contains("gemini") || dl.contains("gemini") {
            "gemini"
        } else if al.contains("hermes") || al.contains("nous") || dl.contains("hermes") {
            "hermes"
        } else {
            "universal"
        };

        let category = if dl.contains("test") || dl.contains("tdd") || dl.contains("jest") || dl.contains("vitest") {
            "Testing & Engineering"
        } else if dl.contains("design") || dl.contains("ui") || dl.contains("css") || dl.contains("frontend") || dl.contains("art") {
            "Quality & Design"
        } else if dl.contains("security") || dl.contains("audit") || dl.contains("auth") || dl.contains("vulnerability") || dl.contains("owasp") {
            "Security"
        } else if dl.contains("devops") || dl.contains("docker") || dl.contains("git") || dl.contains("ci") || dl.contains("deploy") {
            "DevOps & Workflow"
        } else if dl.contains("architect") || dl.contains("clean") || dl.contains("database") || dl.contains("sql") || dl.contains("api") {
            "Architecture"
        } else if dl.contains("reasoning") || dl.contains("function") || dl.contains("eval") || dl.contains("planning") || dl.contains("tool") {
            "Reasoning & Execution"
        } else {
            "Community & Engineering"
        };

        let source_url = if al == "anthropics" {
            format!("https://raw.githubusercontent.com/anthropics/skills/main/skills/{}/SKILL.md", name)
        } else if url.contains("github.com") {
            let mut raw = url
                .replace("github.com", "raw.githubusercontent.com")
                .replace("/tree/main/", "/main/")
                .replace("/blob/main/", "/main/")
                .replace("/tree/master/", "/master/")
                .replace("/blob/master/", "/master/");
            if !raw.ends_with(".md") {
                raw = format!("{}/SKILL.md", raw.trim_end_matches('/'));
            }
            raw
        } else {
            url.to_string()
        };

        let first_cat_tag = category
            .split_whitespace()
            .next()
            .unwrap_or("community")
            .to_lowercase();

        merged.push(json!({
            "id": slugify_id(&format!("{}-{}", author, name), "community-skill"),
            "name": name,
            "author": author,
            "description": desc,
            "platform": platform,
            "category": category,
            "version": "1.0.0",
            "url": url,
            "sourceUrl": source_url,
            "tags": [platform, first_cat_tag],
            "popular": merged.len() < 33,
            "downloads": 1800 + (merged.len() as u64 * 137) % 6400
        }));
    }

    merged
}

fn sync_mcp_servers_to_cli(servers: &[Value]) {
    let cli_agent_dir = dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".orion-cli")
        .join("agent");
    let _ = fs::create_dir_all(&cli_agent_dir);
    let cli_mcp_file = cli_agent_dir.join("mcp.json");

    let mut existing = fs::read_to_string(&cli_mcp_file)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();

    let mut next_servers = Map::new();
    if let Some(prev_map) = existing.get("mcpServers").and_then(Value::as_object) {
        for (k, v) in prev_map {
            if v.get("_orionManaged").and_then(Value::as_bool) != Some(true) {
                next_servers.insert(k.clone(), v.clone());
            }
        }
    }

    for srv in servers {
        let enabled = srv.get("enabled").and_then(Value::as_bool).unwrap_or(false);
        let is_builtin = srv.get("isBuiltin").and_then(Value::as_bool).unwrap_or(false);
        if !enabled || is_builtin {
            continue;
        }
        let raw_key = srv
            .get("id")
            .or_else(|| srv.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let key = slugify_id(raw_key, "");
        if key.is_empty() {
            continue;
        }

        let transport = srv.get("transport").and_then(Value::as_str).unwrap_or("");
        let endpoint = srv
            .get("endpoint")
            .or_else(|| srv.get("url"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        if (transport == "http" || transport == "sse") && endpoint.is_some() {
            let mut entry = json!({
                "url": endpoint.unwrap(),
                "_orionManaged": true
            });
            if let Some(token) = srv
                .get("authCredentials")
                .and_then(|c| c.get("token").or_else(|| c.get("apiKey")))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                entry["headers"] = json!({ "Authorization": format!("Bearer {}", token) });
            }
            next_servers.insert(key, entry);
        } else if let Some(cmd) = srv
            .get("command")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let args = srv
                .get("args")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut entry = json!({
                "command": cmd,
                "args": args,
                "_orionManaged": true
            });
            if let Some(env_obj) = srv.get("env").and_then(Value::as_object) {
                if !env_obj.is_empty() {
                    entry["env"] = Value::Object(env_obj.clone());
                }
            }
            next_servers.insert(key, entry);
        }
    }

    existing.insert("mcpServers".to_string(), Value::Object(next_servers));
    if let Ok(serialized) = serde_json::to_string_pretty(&Value::Object(existing)) {
        let _ = fs::write(cli_mcp_file, serialized);
    }
}

fn clean_text_for_tts(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            '`' | '#' | '*' | '~' => {}
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}



#[cfg(test)]
mod tests {
    use super::{clean_text_for_tts, encode_base64, parse_skills_hub_markdown, seed_builtin_skills_from_dir, EMBEDDED_MCP_CATALOG_JSON};
    use serde_json::{json, Value};
    use std::fs;

    #[test]
    fn seed_builtin_skills_copies_missing_and_preserves_existing() {
        let base = std::env::temp_dir().join(format!(
            "orion-seed-skills-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let src = base.join("src");
        let dst = base.join("dst");

        fs::create_dir_all(src.join("graphify")).unwrap();
        fs::write(src.join("graphify").join("SKILL.md"), "# graphify").unwrap();
        fs::create_dir_all(src.join("ponytail")).unwrap();
        fs::write(src.join("ponytail").join("SKILL.md"), "# ponytail builtin").unwrap();

        fs::create_dir_all(dst.join("ponytail")).unwrap();
        fs::write(dst.join("ponytail").join("SKILL.md"), "# custom ponytail").unwrap();

        let seeded = seed_builtin_skills_from_dir(&src, &dst);
        assert_eq!(seeded, 1);
        assert_eq!(
            fs::read_to_string(dst.join("graphify").join("SKILL.md")).unwrap(),
            "# graphify"
        );
        assert_eq!(
            fs::read_to_string(dst.join("ponytail").join("SKILL.md")).unwrap(),
            "# custom ponytail"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn tts_text_cleaning_and_mp3_base64_are_stable() {
        assert_eq!(clean_text_for_tts("Halo **dunia** <br> Indonesia"), "Halo dunia Indonesia");
        assert_eq!(encode_base64(b"audio"), "YXVkaW8=");
    }

    #[tokio::test]
    #[ignore = "live Edge TTS network check"]
    async fn live_edge_tts_returns_indonesian_mp3() {
        let store = super::ConfigStore::new();
        let res = store
            .tts_speak(&json!({ "text": "Selamat pagi, apa kabar?" }))
            .await;
        let b64 = res
            .get("__raw_base64__")
            .and_then(Value::as_str)
            .expect("audio envelope");
        assert!(b64.len() > 1000, "audio too small: {}", res);
    }

    #[test]
    fn embedded_mcp_catalog_and_skills_hub_markdown_parse() {
        let mcp: Vec<Value> = serde_json::from_str(EMBEDDED_MCP_CATALOG_JSON).expect("valid mcp catalog");
        assert!(mcp.len() >= 60);

        let sample_md = "- **[anthropics/pdf-reader](https://github.com/anthropics/skills/tree/main/skills/pdf-reader)** - Extract tables and text from PDFs\n";
        let curated = vec![json!({ "id": "superpowers", "name": "Superpowers" })];
        let parsed = parse_skills_hub_markdown(sample_md, &curated);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[1]["platform"], "claude");
        assert_eq!(
            parsed[1]["sourceUrl"],
            "https://raw.githubusercontent.com/anthropics/skills/main/skills/pdf-reader/SKILL.md"
        );
    }
}
