//! 全局/内部音频模式：全局环回状态、模式切换与恢复默认输出。

use super::*;

// ---------------------------------------------------------------------------
// Global / Internal audio (VB-Cable loopback)
// ---------------------------------------------------------------------------

pub(super) fn global_status(root: &Path) -> Response {
    match serde_json::to_value(core_global::status(root)) {
        Ok(mut value) => {
            value["ok"] = json!(true);
            Response::ok(value)
        }
        Err(error) => Response::error("500 Internal Server Error", error.to_string()),
    }
}

/// 退出应用 / 关闭全局模式的保险丝：停桥并把 Windows 默认播放设备切回物理扬声器。
///
/// 纯 quit 路径不经过调音窗口，所以 `app-electron` 的 `before-quit` 会以短超时
/// fire-and-forget 调一次这里；daemon 自己的优雅退出也走同一个函数。
pub(super) fn global_restore(root: &Path) -> Response {
    match core_global::restore_default_output(root) {
        Ok(restored) => Response::ok(json!({ "ok": true, "restored": restored })),
        Err(error) => Response::json(
            "500 Internal Server Error",
            json!({ "ok": false, "code": "RESTORE_FAILED", "error": error }),
        ),
    }
}

pub(super) fn global_mode(root: &Path, body: &[u8]) -> Response {
    let value = match body_json(body) {
        Ok(value) => value,
        Err(error) => return Response::error("400 Bad Request", error),
    };
    let mode = string_at(&value, &["mode"])
        .map(|mode| mode.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let global = match mode.as_str() {
        "global" => true,
        "internal" => false,
        _ => {
            return Response::error("400 Bad Request", "mode must be internal or global")
        }
    };
    let output = string_at(&value, &["outputDevice", "output_device"])
        .filter(|output| !output.trim().is_empty());
    let buffer_profile = string_at(&value, &["bufferProfile", "buffer_profile"])
        .filter(|profile| !profile.trim().is_empty());
    let anti_ducking = bool_at(&value, &["antiDucking", "anti_ducking"]);
    let dac_direct = bool_at(&value, &["dacDirect", "dac_direct"]);
    if global {
        if let Some(reason) = core_mic::global_activation_conflict(root) {
            return Response::json(
                "409 Conflict",
                json!({
                    "ok": false,
                    "code": "CHANNEL_CONFLICT",
                    "channelConflict": true,
                    "channel_conflict": true,
                    "conflictReason": reason,
                    "conflict_reason": reason,
                }),
            );
        }
    }
    let outcome = match core_global::set_mode(
        root,
        global,
        output.as_deref(),
        buffer_profile.as_deref(),
    ) {
        Ok(_status) if anti_ducking.is_some() || dac_direct.is_some() => {
            core_global::apply_audio_options(root, anti_ducking, dac_direct)
        }
        other => other,
    };
    match outcome {
        Ok(status) => match serde_json::to_value(status) {
            Ok(mut value) => {
                value["ok"] = json!(true);
                Response::ok(value)
            }
            Err(error) => Response::error("500 Internal Server Error", error.to_string()),
        },
        Err(error) => Response::json(
            if error.code == "VBCABLE_NOT_INSTALLED" {
                "409 Conflict"
            } else {
                "500 Internal Server Error"
            },
            json!({ "ok": false, "code": error.code, "error": error.error }),
        ),
    }
}
