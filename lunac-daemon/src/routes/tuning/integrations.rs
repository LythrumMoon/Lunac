//! 外部设备与麦克风附属路由：VB-Cable 下载、Equalizer APO 导入导出、
//! 麦克风链配置与音效板删除。

use super::*;

pub(super) fn vbcable_download(root: &Path) -> Response {
    let started = core_global::start_vbcable_download(root);
    Response::ok(json!({ "ok": true, "started": started }))
}

pub(super) fn vbcable_progress(root: &Path) -> Response {
    Response::ok(json!({ "ok": true, "progress": core_global::download_progress(root) }))
}

pub(super) fn vbcable_cancel() -> Response {
    let _ = core_global::cancel_vbcable_download();
    Response::ok(json!({ "ok": true, "cancelled": true }))
}

pub(super) fn eapo_import(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let text = match string_at(&value, &["text"]) {
        Some(text) => text,
        None => return Response::error("400 Bad Request", "text is required"),
    };
    if let Err(error) = core_result(&core_tuning::eapo_import_json(root, &text)) {
        return Response::error("400 Bad Request", error);
    }
    match (state_view(root), response_view(root)) {
        (Ok(state), Ok(response)) => Response::ok(json!({
            "ok": true,
            "state": state,
            "response": response,
        })),
        (Err(error), _) | (_, Err(error)) => Response::error("500 Internal Server Error", error),
    }
}

pub(super) fn eapo_export(root: &Path) -> Response {
    match core_data_of(&core_tuning::eapo_export_json(root)) {
        Ok(data) => Response::ok(json!({
            "ok": true,
            "text": data.get("text").and_then(Value::as_str).unwrap_or(""),
        })),
        Err(error) => Response::error("500 Internal Server Error", error),
    }
}

pub(super) fn mic_config_route(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    match core_mic::set_mic_config(root, &value) {
        core_mic::MicConfigOutcome::Applied(value) => Response::ok(value),
        core_mic::MicConfigOutcome::ChannelConflict(value) => Response::json("409 Conflict", value),
        core_mic::MicConfigOutcome::Invalid(error) => {
            Response::error("400 Bad Request", error)
        }
    }
}

pub(super) fn soundboard_delete(root: &Path, sub: &str, target: &str, body: &[u8]) -> Response {
    let id = if let Some(rest) = sub.strip_prefix("clips/") {
        percent_decode(rest)
    } else if let Some(id) = query_param(target, "clipId")
        .or_else(|| query_param(target, "clip_id"))
        .or_else(|| query_param(target, "id"))
    {
        id
    } else {
        match body_json(body) {
            Ok(value) => value
                .get("clipId")
                .or_else(|| value.get("clip_id"))
                .or_else(|| value.get("id"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            Err(_) => String::new(),
        }
    };
    match core_mic::delete_soundboard_clip(root, &id) {
        Ok(value) => Response::ok(value),
        Err(error) => Response::error("400 Bad Request", error),
    }
}

/// `GET /api/tuning/mic/sessions`：活跃音源快照（类音量合成器视图）。
pub(super) fn mic_sessions(root: &Path) -> Response {
    Response::ok(core_mic::list_audio_sessions(root))
}

/// `POST /api/tuning/soundboard/update`：按 `id` 实时更新片段的
/// `gainDb` / `sendToMic` / `monitorLocal`（正在播放的片段立刻生效）。
pub(super) fn soundboard_update(root: &Path, body: &[u8]) -> Response {
    match body_json(body) {
        Ok(value) => value_or_bad_request(core_mic::update_soundboard_clip(root, &value)),
        Err(error) => Response::error("400 Bad Request", error),
    }
}
