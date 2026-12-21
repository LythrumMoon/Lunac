//! Network proxy state + safe system-proxy toggle.
//!
//! The daemon never touches OS proxy settings directly in this layer; it keeps a
//! backup snapshot before enabling and restores it on disable, so a crash or a
//! failed engine start cannot leave the machine without its original proxy.

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use super::{body_json, Response};
use lunac_core::paths;

/// R2：代理状态只写 `state/proxy/proxy-state.json`。
fn state_path(root: &Path) -> PathBuf {
    paths::proxy_state_path(root)
}

/// 旧位置只做一次性只读回退；迁移本体在 `migration.rs`。
fn legacy_state_path(root: &Path) -> PathBuf {
    paths::legacy_module_data_dir(root)
        .join("proxy")
        .join("proxy-state.json")
}

fn default_state() -> Value {
    json!({
        "config": {
            "linksText": "",
            "port": 7890,
            "mode": "rule",
            "ruleMode": "blacklist",
            "active": 0,
            "tunEnabled": false,
            "ruleDomains": [],
            "extraRules": []
        },
        "status": {
            "running": false,
            "tunRunning": false,
            "exitCountry": "",
            "uploadBps": 0,
            "downloadBps": 0
        },
        "systemProxy": {
            "enabled": false,
            "server": "",
            "backup": null
        },
        "logs": []
    })
}

fn load_state(root: &Path) -> Value {
    let raw = std::fs::read_to_string(state_path(root))
        .ok()
        .or_else(|| std::fs::read_to_string(legacy_state_path(root)).ok());
    match raw.and_then(|text| serde_json::from_str::<Value>(&text).ok()) {
        Some(Value::Object(map)) => {
            let mut state = default_state();
            merge_object(state.as_object_mut().unwrap(), &map);
            state
        }
        _ => default_state(),
    }
}

fn save_state(root: &Path, state: &Value) -> Result<(), String> {
    let path = state_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let text = serde_json::to_string_pretty(state).map_err(|error| error.to_string())?;
    std::fs::write(path, text).map_err(|error| error.to_string())
}

fn merge_object(target: &mut Map<String, Value>, patch: &Map<String, Value>) {
    for (key, value) in patch {
        match (target.get_mut(key), value) {
            (Some(Value::Object(existing)), Value::Object(incoming)) => {
                merge_object(existing, incoming);
            }
            _ => {
                target.insert(key.clone(), value.clone());
            }
        }
    }
}

/// Split pasted subscription / share-link text into non-empty unique lines.
#[cfg(test)]
pub fn parse_proxy_links(text: &str) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    text.lines()
        .map(|line| line.trim().to_string())
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter(|line| seen.insert(line.clone()))
        .collect()
}

fn patch_config(root: &Path, body: &[u8]) -> Response {
    let patch = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let Some(patch) = patch.as_object() else {
        return Response::error("400 Bad Request", "body must be a JSON object");
    };
    let allowed = [
        "linksText",
        "port",
        "mode",
        "ruleMode",
        "active",
        "tunEnabled",
        "ruleDomains",
        "extraRules",
    ];
    if patch.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Response::error("400 Bad Request", "unknown proxy config field");
    }
    if let Some(port) = patch.get("port").and_then(Value::as_i64) {
        if !(1..=65535).contains(&port) {
            return Response::error("400 Bad Request", "port out of range");
        }
    }
    if let Some(mode) = patch.get("mode").and_then(Value::as_str) {
        if mode != "rule" && mode != "global" {
            return Response::error("400 Bad Request", "mode must be rule or global");
        }
    }
    let mut state = load_state(root);
    let Some(config) = state.get_mut("config").and_then(Value::as_object_mut) else {
        return Response::error("500 Internal Server Error", "proxy state is corrupt");
    };
    merge_object(config, patch);
    if let Err(error) = save_state(root, &state) {
        return Response::error("500 Internal Server Error", error);
    }
    Response::ok(json!({ "ok": true, "config": state["config"].clone() }))
}

/// Enable the simulated system proxy, preserving the previous value exactly once.
fn enable_system_proxy(root: &Path, server: String) -> Response {
    let mut state = load_state(root);
    let Some(system) = state.get_mut("systemProxy").and_then(Value::as_object_mut) else {
        return Response::error("500 Internal Server Error", "proxy state is corrupt");
    };
    if system.get("backup").map(Value::is_null).unwrap_or(true) {
        let backup = json!({
            "enabled": system.get("enabled").and_then(Value::as_bool).unwrap_or(false),
            "server": system.get("server").cloned().unwrap_or_else(|| json!("")),
        });
        system.insert("backup".to_string(), backup);
    }
    system.insert("enabled".to_string(), json!(true));
    system.insert("server".to_string(), json!(server));
    if let Err(error) = save_state(root, &state) {
        return Response::error("500 Internal Server Error", error);
    }
    Response::ok(json!({ "ok": true, "systemProxy": state["systemProxy"].clone() }))
}

fn disable_system_proxy(root: &Path) -> Response {
    let mut state = load_state(root);
    let Some(system) = state.get_mut("systemProxy").and_then(Value::as_object_mut) else {
        return Response::error("500 Internal Server Error", "proxy state is corrupt");
    };
    let backup = system.get("backup").cloned().unwrap_or(Value::Null);
    if !backup.is_null() {
        system.insert(
            "enabled".to_string(),
            backup.get("enabled").cloned().unwrap_or_else(|| json!(false)),
        );
        system.insert(
            "server".to_string(),
            backup.get("server").cloned().unwrap_or_else(|| json!("")),
        );
    } else {
        system.insert("enabled".to_string(), json!(false));
        system.insert("server".to_string(), json!(""));
    }
    system.insert("backup".to_string(), Value::Null);
    if let Err(error) = save_state(root, &state) {
        return Response::error("500 Internal Server Error", error);
    }
    Response::ok(json!({ "ok": true, "systemProxy": state["systemProxy"].clone() }))
}

/// 退出路径（daemon 关闭 / 宿主 `before-quit` 的通知没赶上）的最后一道保险：
/// 停掉运行态并把系统代理还原到启用前的备份快照，然后清掉备份。
///
/// 幂等、绝不抛错：没有状态文件 / 没开过系统代理时直接返回。与
/// `global_audio::restore_default_output` 在 `main.rs` 的收尾位置对齐。
pub fn restore_on_exit(root: &Path) -> bool {
    if !state_path(root).exists() && !legacy_state_path(root).exists() {
        return false;
    }
    let mut state = load_state(root);
    let mut changed = false;
    if let Some(status) = state.get_mut("status").and_then(Value::as_object_mut) {
        let running = status.get("running").and_then(Value::as_bool).unwrap_or(false);
        let tun_running = status
            .get("tunRunning")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if running || tun_running {
            status.insert("running".to_string(), json!(false));
            status.insert("tunRunning".to_string(), json!(false));
            changed = true;
        }
    }
    if let Some(system) = state.get_mut("systemProxy").and_then(Value::as_object_mut) {
        let backup = system.get("backup").cloned().unwrap_or(Value::Null);
        if !backup.is_null() {
            system.insert(
                "enabled".to_string(),
                backup.get("enabled").cloned().unwrap_or_else(|| json!(false)),
            );
            system.insert(
                "server".to_string(),
                backup.get("server").cloned().unwrap_or_else(|| json!("")),
            );
            system.insert("backup".to_string(), Value::Null);
            changed = true;
        }
    }
    if !changed {
        return false;
    }
    save_state(root, &state).is_ok()
}

/// 核心返回的 JSON 文本 → `Value`（解析失败如实标注，不猜）。
fn core_json(raw: String) -> Value {
    serde_json::from_str::<Value>(&raw)
        .unwrap_or_else(|_| json!({ "ok": false, "error": "核心返回了无法解析的结果" }))
}

/// 实时 TUN / Wintun 状态：纯读（不加载 DLL、不改任何全局状态）。
///
/// 数据源是 `lunac_core::proxy_native::tun_status_json`（驱动是否安装、
/// 是否已提权、会话是否在跑），界面据此决定显示哪个按钮。
fn tun_status_value(root: &Path) -> Value {
    core_json(lunac_core::proxy_native::tun_status_json(root))
}

pub fn dispatch(root: &Path, method: &str, rest: &str, _target: &str, body: &[u8]) -> Response {
    let mut parts = rest.split('/');
    let action = parts.next().unwrap_or("");
    let sub = parts.next().unwrap_or("");
    match (method, action, sub) {
        ("GET", "state", _) => {
            let state = load_state(root);
            // TUN 摘要跟着状态一起下发：界面一次读取就能同时刷新引擎与 Wintun 徽标。
            Response::ok(json!({ "ok": true, "state": state, "tun": tun_status_value(root) }))
        }
        ("GET", "tun", _) => Response::ok(json!({ "ok": true, "tun": tun_status_value(root) })),
        ("POST", "tun", _) => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let action = value.get("action").and_then(Value::as_str).unwrap_or("");
            let result = match action {
                "install" => core_json(lunac_core::proxy_native::tun_install_driver_json(root)),
                "start" => core_json(lunac_core::proxy_native::tun_start_json(root)),
                "stop" => core_json(lunac_core::proxy_native::tun_stop_json()),
                "elevate" => core_json(lunac_core::proxy_native::relaunch_elevated_json()),
                _ => return Response::error("400 Bad Request", "unknown tun action"),
            };
            Response::ok(json!({ "ok": true, "result": result, "tun": tun_status_value(root) }))
        }
        ("POST", "delay", _) => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let index = value.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            // 真实探针：经节点请求固定明文目标的首个响应字节耗时（服务端口径在核心内）。
            Response::ok(json!({
                "ok": true,
                "probe": core_json(lunac_core::proxy_native::delay_json(index)),
            }))
        }
        ("GET", "config", _) => {
            let state = load_state(root);
            Response::ok(json!({ "ok": true, "config": state["config"].clone() }))
        }
        ("POST", "config", _) => patch_config(root, body),
        ("GET", "status", _) => {
            let state = load_state(root);
            Response::ok(json!({ "ok": true, "status": state["status"].clone() }))
        }
        ("GET", "logs", _) => {
            let state = load_state(root);
            Response::ok(json!({ "ok": true, "logs": state["logs"].clone() }))
        }
        ("POST", "logs", _) => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let Some(line) = value.get("line").and_then(Value::as_str) else {
                return Response::error("400 Bad Request", "line is required");
            };
            let mut state = load_state(root);
            let Some(logs) = state.get_mut("logs").and_then(Value::as_array_mut) else {
                return Response::error("500 Internal Server Error", "proxy state is corrupt");
            };
            logs.push(json!({ "text": line, "at": std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_millis())
                .unwrap_or(0) }));
            while logs.len() > 200 {
                logs.remove(0);
            }
            if let Err(error) = save_state(root, &state) {
                return Response::error("500 Internal Server Error", error);
            }
            Response::ok(json!({ "ok": true, "logs": state["logs"].clone() }))
        }
        ("POST", "start", _) => {
            let mut state = load_state(root);
            state["status"]["running"] = json!(true);
            state["status"]["tunRunning"] = state["config"]["tunEnabled"].clone();
            if let Err(error) = save_state(root, &state) {
                return Response::error("500 Internal Server Error", error);
            }
            Response::ok(json!({ "ok": true, "status": state["status"].clone() }))
        }
        ("POST", "stop", _) => {
            let mut state = load_state(root);
            state["status"]["running"] = json!(false);
            state["status"]["tunRunning"] = json!(false);
            if let Err(error) = save_state(root, &state) {
                return Response::error("500 Internal Server Error", error);
            }
            Response::ok(json!({ "ok": true, "status": state["status"].clone() }))
        }
        ("POST", "system-proxy", _) => {
            let value = match body_json(body) {
                Ok(value) => value,
                Err(error) => return Response::error("400 Bad Request", error),
            };
            let enabled = value.get("enabled").and_then(Value::as_bool).unwrap_or(false);
            if enabled {
                let server = value
                    .get("server")
                    .and_then(Value::as_str)
                    .unwrap_or("127.0.0.1:7890")
                    .to_string();
                enable_system_proxy(root, server)
            } else {
                disable_system_proxy(root)
            }
        }
        _ => Response::error("404 Not Found", "unknown proxy action"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "lunac-proxy-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn parses_unique_link_lines() {
        assert_eq!(
            parse_proxy_links("ss://a\n# comment\nss://a\n  trojan://b  \n"),
            vec!["ss://a".to_string(), "trojan://b".to_string()]
        );
    }

    #[test]
    fn merges_config_and_validates_ranges() {
        let root = temp_root("config");
        let response = dispatch(&root, "POST", "config", "", br#"{"port":1080,"mode":"global"}"#);
        assert_eq!(response.status, "200 OK");
        let state = load_state(&root);
        assert_eq!(state["config"]["port"], 1080);
        assert_eq!(state["config"]["mode"], "global");
        let response = dispatch(&root, "POST", "config", "", br#"{"port":70000}"#);
        assert_eq!(response.status, "400 Bad Request");
        let response = dispatch(&root, "POST", "config", "", br#"{"bogus":1}"#);
        assert_eq!(response.status, "400 Bad Request");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn system_proxy_backup_is_restored_on_disable() {
        let root = temp_root("backup");
        dispatch(
            &root,
            "POST",
            "system-proxy",
            "",
            br#"{"enabled":true,"server":"127.0.0.1:7890"}"#,
        );
        let state = load_state(&root);
        assert_eq!(state["systemProxy"]["enabled"], true);
        assert_eq!(state["systemProxy"]["backup"]["enabled"], false);

        dispatch(&root, "POST", "system-proxy", "", br#"{"enabled":false}"#);
        let state = load_state(&root);
        assert_eq!(state["systemProxy"]["enabled"], false);
        assert!(state["systemProxy"]["backup"].is_null());
        let _ = std::fs::remove_dir_all(root);
    }

    /// Batch C（BE-1）：退出兜底要把运行态停掉并还原启用前的系统代理备份。
    #[test]
    fn exit_restore_returns_backup_to_original_and_is_idempotent() {
        let root = temp_root("exit-restore");
        // 没有状态文件时是空操作，不写盘、不报错。
        assert!(!restore_on_exit(&root));

        dispatch(&root, "POST", "start", "", b"{}");
        dispatch(
            &root,
            "POST",
            "system-proxy",
            "",
            br#"{"enabled":true,"server":"127.0.0.1:7890"}"#,
        );
        assert_eq!(load_state(&root)["status"]["running"], true);
        assert_eq!(load_state(&root)["systemProxy"]["enabled"], true);

        assert!(restore_on_exit(&root));
        let state = load_state(&root);
        assert_eq!(state["status"]["running"], false);
        assert_eq!(state["status"]["tunRunning"], false);
        assert_eq!(state["systemProxy"]["enabled"], false);
        assert!(state["systemProxy"]["backup"].is_null());

        // 再调一次：幂等（没有可还原的东西就不写盘）。
        assert!(!restore_on_exit(&root));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn start_stop_and_logs_roundtrip() {
        let root = temp_root("runtime");
        dispatch(&root, "POST", "start", "", b"{}");
        dispatch(&root, "POST", "logs", "", br#"{"line":"example.com -> direct"}"#);
        let state = load_state(&root);
        assert_eq!(state["status"]["running"], true);
        assert_eq!(state["logs"][0]["text"], "example.com -> direct");
        dispatch(&root, "POST", "stop", "", b"{}");
        assert_eq!(load_state(&root)["status"]["running"], false);
        let _ = std::fs::remove_dir_all(root);
    }

    /// TUN 状态 / 延迟探针两条路由都只反映核心真实返回，不编造字段。
    #[test]
    fn tun_status_and_delay_routes_wrap_the_core() {
        let root = temp_root("tun");
        let response = dispatch(&root, "GET", "tun", "", b"");
        assert_eq!(response.status, "200 OK");
        let value: Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(value["ok"], true);
        assert!(value["tun"]["supported"].is_boolean());
        assert!(value["tun"]["installed"].is_boolean());

        let response = dispatch(&root, "POST", "tun", "", br#"{"action":"bogus"}"#);
        assert_eq!(response.status, "400 Bad Request");

        // 越界索引不会发起任何网络探针，只回核心的「节点序号越界」。
        let response = dispatch(&root, "POST", "delay", "", br#"{"index":999999}"#);
        assert_eq!(response.status, "200 OK");
        let value: Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(value["ok"], true);
        assert_eq!(value["probe"]["ok"], false);
        assert_eq!(value["probe"]["ms"], 0);

        let response = dispatch(&root, "GET", "state", "", b"");
        let value: Value = serde_json::from_str(&response.body).unwrap();
        assert!(value["tun"].is_object());
        let _ = std::fs::remove_dir_all(root);
    }
}
