//! Settings, appearance, AI settings and pricing endpoints.

use std::path::Path;

use serde_json::{json, Value};

use super::{body_json, query_param, Response};
use lunac_core::{agent, appearance, auto_start, capability_pack, chat_settings, hotkey, mcp_config, settings, skills_admin, usage};
use crate::routes::core::fs_open;

fn json_or_empty(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or_else(|_| json!({}))
}

pub fn snapshot(root: &Path) -> Response {
    let update = settings::update_config(root);
    let update_json = json!({
        "checkOnStartup": update.check_on_startup,
        "autoInstall": update.auto_install,
    });
    Response::ok(json!({
        "ok": true,
        "searchEngine": settings::current(),
        "update": update_json,
        "appearance": json_or_empty(&appearance::config_json(root)),
        "themes": json_or_empty(&appearance::themes_json(root)),
        "systemTheme": json_or_empty(&appearance::system_theme_json()),
        "autoStart": json_or_empty(&auto_start::info_json()),
        // The settings window reads `snap.hotkey.combo`. This used to be the bare
        // string, so the UI never saw the saved combo and kept showing the default
        // one -- which then got re-saved and reset the user's real hotkey.
        "hotkey": json!({ "combo": hotkey::current_combo(root) }),
        "chat": json_or_empty(&chat_settings::snapshot_json(root)),
    }))
}

pub fn search_engine_get() -> Response {
    Response::ok(json!({ "ok": true, "engine": settings::current() }))
}

pub fn search_engine_set(body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(engine) = value.get("engine").and_then(Value::as_str) else {
        return Response::error("400 Bad Request", "engine is required");
    };
    if settings::set(engine) {
        Response::ok(json!({ "ok": true, "engine": settings::current() }))
    } else {
        Response::error("400 Bad Request", format!("unknown search engine: {engine}"))
    }
}

pub fn update_get(root: &Path) -> Response {
    let update = settings::update_config(root);
    Response::ok(json!({
        "ok": true,
        "checkOnStartup": update.check_on_startup,
        "autoInstall": update.auto_install,
    }))
}

pub fn update_set(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(enabled) = value.get("enabled").and_then(Value::as_bool) else {
        return Response::error("400 Bad Request", "enabled is required");
    };
    match settings::set_update_auto(root, enabled) {
        Ok(update) => Response::ok(json!({
            "ok": true,
            "checkOnStartup": update.check_on_startup,
            "autoInstall": update.auto_install,
        })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

pub fn appearance_get(root: &Path) -> Response {
    Response::ok(json!({ "ok": true, "config": json_or_empty(&appearance::config_json(root)) }))
}

pub fn appearance_set(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    match appearance::save_config_patch(root, &value) {
        Ok(config) => Response::ok(json!({ "ok": true, "config": config })),
        Err(error) => Response::error("400 Bad Request", error),
    }
}

pub fn themes(root: &Path) -> Response {
    Response::ok(json!({ "ok": true, "themes": json_or_empty(&appearance::themes_json(root)) }))
}

pub fn theme_set(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(id) = value.get("id").and_then(Value::as_str) else {
        return Response::error("400 Bad Request", "id is required");
    };
    match appearance::set_theme_id(root, id) {
        Ok(actual) => Response::ok(json!({ "ok": true, "themeId": actual })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

pub fn system_theme() -> Response {
    Response::ok(json!({ "ok": true, "theme": json_or_empty(&appearance::system_theme_json()) }))
}

pub fn auto_start_get() -> Response {
    Response::ok(json!({ "ok": true, "info": json_or_empty(&auto_start::info_json()) }))
}

pub fn auto_start_set(body: &[u8]) -> Response {
    if std::env::var("LUNAC_DAEMON_ALLOW_SYSTEM").ok().as_deref() != Some("1") {
        return Response::error(
            "409 Conflict",
            "auto-start changes are owned by the desktop shell; set LUNAC_DAEMON_ALLOW_SYSTEM=1 to allow",
        );
    }
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(enabled) = value.get("enabled").and_then(Value::as_bool) else {
        return Response::error("400 Bad Request", "enabled is required");
    };
    match auto_start::set_enabled(enabled) {
        Ok(()) => Response::ok(json!({ "ok": true, "info": json_or_empty(&auto_start::info_json()) })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

pub fn hotkey_get(root: &Path) -> Response {
    Response::ok(json!({ "ok": true, "combo": hotkey::current_combo(root) }))
}

pub fn hotkey_set(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(combo) = value.get("combo").and_then(Value::as_str) else {
        return Response::error("400 Bad Request", "combo is required");
    };
    match hotkey::set_combo(root, combo) {
        Ok(()) => Response::ok(json!({ "ok": true, "combo": hotkey::current_combo(root) })),
        Err((code, error)) => Response::json(
            if code == 1 { "400 Bad Request" } else { "409 Conflict" },
            json!({ "ok": false, "error": error, "code": code }),
        ),
    }
}

// ── AI settings ─────────────────────────────────────────────────────

pub fn ai_models(root: &Path) -> Response {
    let routing = agent::load_routing_config(root);
    let routing_configured = routing.is_some();
    let routing_value = routing
        .map(|config| serde_json::to_value(&config).unwrap_or_else(|_| json!({})))
        .unwrap_or_else(|| {
            json!({
                "tiers": {},
                "fallbackChain": [],
                "budget": {},
            })
        });
    Response::ok(json!({
        "ok": true,
        "config": agent::config_value(root),
        "models": agent::models_snapshot(root),
        // M10：设置面板读回「分级路由与容灾」；未保存过时给出空配置。
        "routing": routing_value,
        "routingConfigured": routing_configured,
        "routingPath": agent::routing_config_path(root).display().to_string(),
    }))
}

pub fn ai_models_save(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    if !value.is_object() {
        return Response::error("400 Bad Request", "models payload must be an object");
    }
    // 路由配置与模型列表共用同一条写入路径（`POST /api/ai/models` 的
    // `routing` 字段）；模型先落盘，路由校验失败时不会把模型改坏。
    let routing_patch = value.get("routing").cloned();
    match agent::apply_models_patch(root, &value) {
        Ok(()) => {
            if let Some(patch) = routing_patch {
                if let Err(error) = agent::save_routing_config(root, &patch) {
                    return Response::error("400 Bad Request", error);
                }
            }
            ai_models(root)
        }
        Err(error) => Response::error("400 Bad Request", error),
    }
}

/// `POST /api/ai/models/test`：轻量连通性探测。
///
/// 接受 `{ id }`（已保存模型）或 `{ url, key, model, provider }`（弹窗草稿）。
pub fn ai_model_test(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let input = if let Some(id) = value
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        let snapshot = agent::models_snapshot(root);
        let Some(model) = snapshot
            .get("savedModels")
            .and_then(Value::as_array)
            .and_then(|items| {
                items.iter().find(|item| {
                    item.get("id").and_then(Value::as_str) == Some(id)
                })
            })
            .cloned()
        else {
            return Response::error("404 Not Found", format!("没有找到模型：{id}"));
        };
        model
    } else {
        value
    };
    let result = lunac_core::model_probe::probe_json(&input);
    Response::ok(json!({ "ok": true, "result": result }))
}

pub fn ai_personas(root: &Path) -> Response {
    Response::ok(json!({ "ok": true, "personas": json_or_empty(&chat_settings::personas_json(root)) }))
}

pub fn ai_personas_save(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    match chat_settings::save_personas(root, &value) {
        Ok(saved) => Response::ok(json!({ "ok": true, "personas": json_or_empty(&saved) })),
        Err(error) => Response::error("400 Bad Request", error),
    }
}

pub fn ai_personas_activate(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    match chat_settings::activate_persona(root, &value) {
        Ok(saved) => Response::ok(json!({ "ok": true, "personas": json_or_empty(&saved) })),
        Err(error) => Response::error("400 Bad Request", error),
    }
}

pub fn ai_skills(root: &Path) -> Response {
    Response::ok(json!({
        "ok": true,
        "skills": json_or_empty(&skills_admin::list_json(root)),
        "dir": skills_admin::skills_dir(root).display().to_string(),
    }))
}

pub fn ai_skills_save(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let result = skills_admin::save_json(root, &value);
    Response::ok(json!({ "ok": true, "result": json_or_empty(&result) }))
}

pub fn ai_skills_delete(root: &Path, target: &str) -> Response {
    let Some(key) = query_param(target, "key") else {
        return Response::error("400 Bad Request", "key query parameter is required");
    };
    let result = skills_admin::delete_json(root, &key);
    Response::ok(json!({ "ok": true, "result": json_or_empty(&result) }))
}

pub fn ai_skills_read(root: &Path, target: &str) -> Response {
    let Some(key) = query_param(target, "key") else {
        return Response::error("400 Bad Request", "key query parameter is required");
    };
    Response::ok(json!({ "ok": true, "skill": json_or_empty(&skills_admin::read_json(root, &key)) }))
}

pub fn ai_mcp(root: &Path) -> Response {
    Response::ok(json!({ "ok": true, "mcp": json_or_empty(&mcp_config::load_json(root)) }))
}

pub fn ai_mcp_save(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    match mcp_config::save_json(root, &value) {
        Ok(()) => Response::ok(json!({ "ok": true })),
        Err(error) => Response::error("400 Bad Request", error),
    }
}

/// 外部 MCP 服务器登记表（`config/ai/mcp-servers.json`）。
pub fn ai_mcp_servers(root: &Path) -> Response {
    Response::ok(json!({
        "ok": true,
        "servers": json_or_empty(&mcp_config::servers_json(root)),
    }))
}

pub fn ai_mcp_servers_save(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    match mcp_config::servers_save(root, &value) {
        Ok(()) => ai_mcp_servers(root),
        Err(error) => Response::error("400 Bad Request", error),
    }
}

/// 外部 SKILL.md / `.mdc` 引用登记表（`config/ai/external-skills.json`）。
pub fn ai_external_skills(root: &Path) -> Response {
    Response::ok(json!({
        "ok": true,
        "skills": json_or_empty(&skills_admin::external_json(root)),
    }))
}

pub fn ai_external_skills_save(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    match skills_admin::external_save(root, &value) {
        Ok(()) => ai_external_skills(root),
        Err(error) => Response::error("400 Bad Request", error),
    }
}

/// Persist chat preferences (run mode, thinking switch, workspace guard…).
/// The agent reads these at launch, so a saved value reaches the next turn.
pub fn ai_chat_settings_save(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    match chat_settings::save_patch(root, &value) {
        Ok(_) => Response::ok(json!({
            "ok": true,
            "chat": json_or_empty(&chat_settings::snapshot_json(root)),
        })),
        Err(error) => Response::error("400 Bad Request", error),
    }
}

pub fn ai_blacklist(root: &Path) -> Response {
    let snapshot = json_or_empty(&chat_settings::snapshot_json(root));
    Response::ok(json!({
        "ok": true,
        "toolBlacklist": snapshot.get("toolBlacklist").cloned().unwrap_or_else(|| json!([])),
        "toolCandidates": snapshot.get("toolCandidates").cloned().unwrap_or_else(|| json!([])),
    }))
}

pub fn ai_blacklist_save(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    match chat_settings::save_patch(root, &value) {
        Ok(_) => Response::ok(json!({
            "ok": true,
            "chat": json_or_empty(&chat_settings::snapshot_json(root)),
        })),
        Err(error) => Response::error("400 Bad Request", error),
    }
}

/// 内置工具清单 + 当前黑名单。`tools[]` 直接把候选表变成开关状态。
pub fn ai_tools(root: &Path) -> Response {
    let snapshot = json_or_empty(&chat_settings::snapshot_json(root));
    let blacklist = snapshot
        .get("toolBlacklist")
        .cloned()
        .unwrap_or_else(|| json!([]));
    let candidates = snapshot
        .get("toolCandidates")
        .cloned()
        .unwrap_or_else(|| json!([]));
    let blacklisted: Vec<String> = blacklist
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let tools: Vec<Value> = candidates
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str())
                .map(|name| {
                    json!({
                        "id": name,
                        "name": name,
                        "enabled": !blacklisted.iter().any(|entry| entry == name),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Response::ok(json!({
        "ok": true,
        "tools": tools,
        "toolBlacklist": blacklist,
        "toolCandidates": candidates,
    }))
}

/// 保存工具开关：接受 `{ tools: [{name, enabled}] }` 或 `{ blacklist: [...] }`。
pub fn ai_tools_save(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let mut blacklist: Vec<String> = Vec::new();
    if let Some(items) = value.get("blacklist").and_then(Value::as_array) {
        for item in items {
            if let Some(name) = item.as_str() {
                let name = name.trim();
                if !name.is_empty() && !blacklist.iter().any(|entry| entry == name) {
                    blacklist.push(name.to_string());
                }
            }
        }
    } else if let Some(items) = value.get("tools").and_then(Value::as_array) {
        for item in items {
            let Some(name) = item.get("name").and_then(Value::as_str) else {
                continue;
            };
            let name = name.trim();
            let enabled = item.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            if !name.is_empty() && !enabled && !blacklist.iter().any(|entry| entry == name) {
                blacklist.push(name.to_string());
            }
        }
    } else {
        return Response::error("400 Bad Request", "tools 或 blacklist 是必需的");
    }
    let patch = json!({ "toolBlacklist": blacklist });
    match chat_settings::save_patch(root, &patch) {
        Ok(_) => ai_tools(root),
        Err(error) => Response::error("400 Bad Request", error),
    }
}

pub fn ai_packs(root: &Path) -> Response {
    Response::ok(json!({ "ok": true, "packs": json_or_empty(&capability_pack::list_packs_json(root)) }))
}

pub fn ai_pack_install(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(dir) = value
        .get("dir")
        .or_else(|| value.get("path"))
        .and_then(Value::as_str)
    else {
        return Response::error("400 Bad Request", "dir is required");
    };
    match capability_pack::install_pack_from_dir(root, Path::new(dir)) {
        Ok(receipt) => Response::ok(json!({ "ok": true, "receipt": receipt.to_json() })),
        Err(error) => Response::error("400 Bad Request", error),
    }
}

pub fn ai_pack_uninstall(root: &Path, body: &[u8]) -> Response {    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(id) = value.get("id").and_then(Value::as_str) else {
        return Response::error("400 Bad Request", "id is required");
    };
    match capability_pack::uninstall_pack(root, id) {
        Ok(receipt) => Response::ok(json!({ "ok": true, "receipt": receipt.to_json() })),
        Err(error) => Response::error("400 Bad Request", error),
    }
}

/// 「编排 / 新建能力」：用户自组的能力组合（`config/ai/abilities.json`）。
pub fn ai_abilities(root: &Path) -> Response {
    Response::ok(json!({
        "ok": true,
        "abilities": json_or_empty(&capability_pack::abilities_json(root)),
    }))
}

pub fn ai_abilities_save(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    match capability_pack::abilities_save(root, &value) {
        Ok(()) => ai_abilities(root),
        Err(error) => Response::error("400 Bad Request", error),
    }
}

pub fn ai_usage(root: &Path, target: &str) -> Response {
    let dates: Vec<String> = query_param(target, "dates")
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|date| !date.is_empty())
        .map(str::to_string)
        .collect();
    let offset = query_param(target, "offset")
        .and_then(|value| value.parse::<i32>().ok())
        .unwrap_or(480);
    if dates.is_empty() {
        return Response::ok(json!({ "ok": true, "days": [] }));
    }
    let days = usage::read_range(root, &dates, offset);
    Response::ok(json!({ "ok": true, "days": days }))
}

pub fn ai_pricing(root: &Path) -> Response {
    Response::ok(json!({ "ok": true, "state": json_or_empty(&usage::pricing_state_json(root)) }))
}

pub fn ai_pricing_silent(root: &Path) -> Response {
    let result = usage::silent_update_pricing_json(root);
    Response::ok(json!({ "ok": true, "result": json_or_empty(&result) }))
}

/// 批次 3：一键填入内置**参考价**（人工整理，非官方实时价）。只补 `models` 里
/// 还没有的模型名，用户手动编辑过的条目原样保留；返回 `{ok, updated, error}`。
pub fn ai_pricing_reference(root: &Path) -> Response {
    // 空日期 = 不改顶层 `updated_at`（参考价不是「官方同步日」）。
    match usage::apply_reference_pricing_json(root, "") {
        Ok(updated) => Response::ok(json!({ "ok": true, "updated": updated, "error": "" })),
        Err(error) => Response::ok(json!({ "ok": false, "updated": 0, "error": error })),
    }
}

/// 让 agent 读取官方定价页并产出候选价格表。当前实现复用同一条
/// tool-free 模型请求（模型本身就是 agent 的在线取数通道），响应形状一致。
pub fn ai_pricing_agent(root: &Path) -> Response {
    let result = usage::silent_update_pricing_json(root);
    Response::ok(json!({ "ok": true, "result": json_or_empty(&result) }))
}

/// 打开 `config/pricing.json`：文件还没落盘就先写一份预置骨架，再用系统 shell
/// 打开，确保按钮 100% 能开。文件路径由 `usage::ensure_pricing_file` 在内部钉死，
/// 前端不能指定任意路径。
pub fn ai_pricing_open(root: &Path) -> Response {
    match usage::ensure_pricing_file(root) {
        Ok(path) => {
            let body = json!({ "path": path.display().to_string() }).to_string();
            fs_open(body.as_bytes())
        }
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

pub fn ai_snapshot(root: &Path) -> Response {
    Response::ok(json!({
        "ok": true,
        "models": agent::models_snapshot(root),
        "personas": json_or_empty(&chat_settings::personas_json(root)),
        "skills": json_or_empty(&skills_admin::list_json(root)),
        "mcp": json_or_empty(&mcp_config::load_json(root)),
        "chat": json_or_empty(&chat_settings::snapshot_json(root)),
        "packs": json_or_empty(&capability_pack::list_packs_json(root)),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "lunac-daemon-settings-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn body_value(response: &Response) -> Value {
        serde_json::from_str(&response.body).unwrap()
    }

    #[test]
    fn model_save_and_list_round_trip_projects_the_active_model() {
        let root = temp_root("models");
        let payload = json!({
            "savedModels": [
                {
                    "id": "m1",
                    "name": "Fast",
                    "provider": "openai",
                    "url": "https://api.openai.com/v1",
                    "key": "sk-one",
                    "model": "gpt-4o"
                },
                {
                    "id": "m2",
                    "name": "Pro",
                    "provider": "deepseek",
                    "url": "https://api.deepseek.com/v1",
                    "key": "sk-two",
                    "model": "deepseek-chat"
                }
            ],
            "activeModelId": "m2"
        });
        let response = ai_models_save(&root, serde_json::to_string(&payload).unwrap().as_bytes());
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let saved = body_value(&response);
        assert_eq!(saved["models"]["savedModels"].as_array().unwrap().len(), 2);
        assert_eq!(saved["models"]["activeModelId"], "m2");
        assert_eq!(saved["config"]["model"], "deepseek-chat", "生效字段投影回顶层");

        let response = ai_models(&root);
        let listed = body_value(&response);
        assert_eq!(listed["models"]["savedModels"].as_array().unwrap().len(), 2);
        assert_eq!(listed["models"]["savedModels"][1]["name"], "Pro");

        let response = ai_models_save(&root, br#"{"activeModelId":"m1"}"#);
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let switched = body_value(&response);
        assert_eq!(switched["config"]["model"], "gpt-4o");
        assert_eq!(switched["models"]["activeModelId"], "m1");

        let rejected = ai_models_save(&root, br#"{"savedModels":[]}"#);
        assert_eq!(rejected.status, "400 Bad Request");
        let missing = ai_models_save(&root, br#"{"activeModelId":"nope"}"#);
        assert_eq!(missing.status, "400 Bad Request");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn thinking_effort_is_stored_per_model_id() {
        let root = temp_root("per-model-effort");
        // Batch 5 / Model-1：每个模型条目独立存自己的思考力度。
        let saved = ai_models_save(
            &root,
            br#"{
                "savedModels": [
                    {"id":"m1","name":"Fast","provider":"openai","url":"https://a.test/v1","key":"sk-a","model":"gpt-fast","thinkingEffort":"low"},
                    {"id":"m2","name":"Deep","provider":"deepseek","url":"https://b.test/v1","key":"sk-b","model":"deepseek-chat","thinkingEffort":"high"}
                ],
                "activeModelId": "m1"
            }"#,
        );
        assert_eq!(saved.status, "200 OK", "{}", saved.body);
        let saved = body_value(&saved);
        assert_eq!(saved["models"]["savedModels"][0]["thinkingEffort"], "low");
        assert_eq!(saved["models"]["savedModels"][1]["thinkingEffort"], "high");
        // 顶层仍是「当前生效模型」的口径，老宿主照样能读到。
        assert_eq!(saved["config"]["thinkingEffort"], "low");

        // 只改 m1 的力度：m2 那一份不能被带着一起变。
        let saved = ai_models_save(
            &root,
            br#"{
                "savedModels": [
                    {"id":"m1","name":"Fast","provider":"openai","url":"https://a.test/v1","key":"sk-a","model":"gpt-fast","thinkingEffort":"off"},
                    {"id":"m2","name":"Deep","provider":"deepseek","url":"https://b.test/v1","key":"sk-b","model":"deepseek-chat","thinkingEffort":"high"}
                ],
                "activeModelId": "m1"
            }"#,
        );
        assert_eq!(saved.status, "200 OK", "{}", saved.body);
        let saved = body_value(&saved);
        assert_eq!(saved["models"]["savedModels"][0]["thinkingEffort"], "off");
        assert_eq!(saved["models"]["savedModels"][1]["thinkingEffort"], "high");

        // 切到 m2：顶层 thinkingEffort 跟着投影成 m2 自己那一档。
        let switched = ai_models_save(&root, br#"{"activeModelId":"m2"}"#);
        assert_eq!(switched.status, "200 OK", "{}", switched.body);
        let switched = body_value(&switched);
        assert_eq!(switched["models"]["savedModels"][1]["thinkingEffort"], "high");
        assert_eq!(switched["config"]["thinkingEffort"], "high");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn routing_config_round_trips_under_the_models_endpoint() {
        let root = temp_root("routing");
        // 先保存两个模型：路由槽位只能引用用户已保存的模型。
        let saved = ai_models_save(
            &root,
            br#"{
                "savedModels": [
                    {"id":"m1","name":"Fast","provider":"openai","url":"https://a.test/v1","key":"sk-a","model":"gpt-fast"},
                    {"id":"m2","name":"Deep","provider":"deepseek","url":"https://b.test/v1","key":"sk-b","model":"deepseek-chat"}
                ],
                "activeModelId": "m2"
            }"#,
        );
        assert_eq!(saved.status, "200 OK", "{}", saved.body);

        let empty = body_value(&ai_models(&root));
        assert_eq!(empty["routingConfigured"], false);
        assert_eq!(empty["routing"]["fallbackChain"], json!([]));

        let response = ai_models_save(
            &root,
            br#"{
                "routing": {
                    "tiers": {"fast":"m1","balanced":null,"deep":"m2"},
                    "fallbackChain": ["m2","m1"],
                    "budget": {"maxCostCny": 5.5, "maxTokens": 120000}
                }
            }"#,
        );
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let saved = body_value(&response);
        assert_eq!(saved["routingConfigured"], true);
        assert_eq!(saved["routing"]["tiers"]["fast"], "m1");
        assert_eq!(saved["routing"]["tiers"]["deep"], "m2");
        assert_eq!(saved["routing"]["fallbackChain"], json!(["m2", "m1"]));
        assert_eq!(saved["routing"]["budget"]["maxCostCny"], 5.5);
        assert_eq!(saved["routing"]["budget"]["maxTokens"], 120000);
        assert!(
            root.join("config").join("ai").join("routing.json").is_file(),
            "路由配置必须落到 config/ai/routing.json"
        );

        let read_back = body_value(&ai_models(&root));
        assert_eq!(read_back["routing"], saved["routing"], "保存后读回必须一致");

        let unknown_tier = ai_models_save(
            &root,
            br#"{"routing":{"tiers":{"fast":"ghost"}}}"#,
        );
        assert_eq!(unknown_tier.status, "400 Bad Request");
        assert!(body_value(&unknown_tier)["error"]
            .as_str()
            .unwrap_or_default()
            .contains("ghost"));

        let unknown_fallback = ai_models_save(
            &root,
            br#"{"routing":{"fallbackChain":["m1","ghost"]}}"#,
        );
        assert_eq!(unknown_fallback.status, "400 Bad Request");

        let negative_budget = ai_models_save(
            &root,
            br#"{"routing":{"budget":{"maxCostCny":-1}}}"#,
        );
        assert_eq!(negative_budget.status, "400 Bad Request");
        let zero_tokens = ai_models_save(
            &root,
            br#"{"routing":{"budget":{"maxTokens":0}}}"#,
        );
        assert_eq!(zero_tokens.status, "400 Bad Request");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn model_connectivity_test_rejects_invalid_urls() {
        let root = temp_root("probe");
        let response = ai_model_test(&root, br#"{"url":"not a url","key":"sk"}"#);
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let value = body_value(&response);
        assert_eq!(value["result"]["ok"], false);
        assert_eq!(value["result"]["category"], "invalid_url");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 「每次启动都重置唤起热键」的根因：`/api/settings` 过去把 hotkey 发成裸字符串，
    /// 设置窗口按 `snapshot.hotkey.combo` 取值永远拿到 undefined，于是显示默认键、
    /// 用户再点一次就把自定义键覆盖成默认键。快照必须给出与 GET /api/settings/hotkey
    /// 一致的嵌套结构。
    #[test]
    fn settings_snapshot_nests_hotkey_combo_for_the_settings_window() {
        let root = temp_root("hotkey-snapshot");
        let response = snapshot(&root);
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let value = body_value(&response);
        let combo = value["hotkey"]["combo"]
            .as_str()
            .unwrap_or_else(|| panic!("hotkey.combo missing: {}", response.body));
        assert!(!combo.trim().is_empty());

        // 存自定义键后，快照读回的必须是它，而不是默认键。
        let saved = hotkey::set_combo(&root, "Ctrl+Shift+F9");
        assert!(saved.is_ok(), "set_combo failed: {saved:?}");
        let value = body_value(&snapshot(&root));
        assert_eq!(value["hotkey"]["combo"], "Ctrl+Shift+F9");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn tools_blacklist_round_trips_through_the_daemon_route() {
        let root = temp_root("tools");
        let response = ai_tools_save(
            &root,
            br#"{"tools":[{"name":"Read","enabled":true},{"name":"Write","enabled":false}]}"#,
        );
        assert_eq!(response.status, "200 OK", "{}", response.body);
        let value = body_value(&response);
        assert_eq!(value["toolBlacklist"], json!(["Write"]));
        let tools = value["tools"].as_array().unwrap();
        let read = tools.iter().find(|tool| tool["name"] == "Read").unwrap();
        let write = tools.iter().find(|tool| tool["name"] == "Write").unwrap();
        assert_eq!(read["enabled"], true);
        assert_eq!(write["enabled"], false);
        assert!(tools.len() >= 37, "完整内置工具清单");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn skills_list_and_read_round_trip() {
        let root = temp_root("skills");
        let response = ai_skills(&root);
        let value = body_value(&response);
        let entries = value["skills"]["entries"].as_array().unwrap();
        assert!(!entries.is_empty(), "至少列出内置技能");
        let key = entries[0]["key"].as_str().unwrap();
        let target = format!("/api/ai/skills/read?key={key}");
        let read = ai_skills_read(&root, &target);
        let read = body_value(&read);
        assert_eq!(read["skill"]["ok"], true);
        assert!(read["skill"]["content"].as_str().unwrap().contains("---"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn usage_route_summarizes_a_real_log_line() {
        let root = temp_root("usage");
        usage::append(
            &root,
            "2026-12-01",
            &json!({
                "ts": 1_764_547_200_000u64,
                "model": "deepseek-v4.1-flash",
                "input": 100,
                "output": 50,
                "cacheRead": 300,
                "cacheCreate": 10,
                "requests": [{ "in": 100, "read": 300, "create": 10, "out": 50 }]
            }),
        )
        .unwrap();
        let response = ai_usage(&root, "/api/ai/usage?dates=2026-12-01&offset=480");
        let value = body_value(&response);
        let day = &value["days"][0];
        assert_eq!(day["requests"], 1);
        assert_eq!(day["output"], 50);
        assert_eq!(day["cacheRead"], 300);
        assert_eq!(day["models"][0]["model"], "deepseek-v4.1-flash");
        let _ = std::fs::remove_dir_all(&root);
    }
}
