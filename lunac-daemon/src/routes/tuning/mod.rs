//! Audio tuning endpoints backed by the real `lunac_core::tuning` engine.
//!
//! The daemon is intentionally thin here: every validation, persistence and
//! version bump happens inside `lunac_core::tuning` (`set_chain_json`,
//! `set_preset_json`, `set_enabled_json`, `build_chain`). This module only
//! translates the renderer's camelCase/snake_case JSON into the core's wire
//! shape and exposes the resulting `TuningConfig` plus the real 240-point
//! frequency response.

use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;

use serde_json::{json, Map, Value};

use super::{body_json, query_param, Response};
use lunac_core::global_audio as core_global;
use lunac_core::mic_pipeline as core_mic;
use lunac_core::tuning as core_tuning;

const DEFAULT_SAMPLE_RATE: f64 = 48_000.0;
const DEFAULT_CHANNELS: usize = 2;
const DEFAULT_Q: f64 = std::f64::consts::FRAC_1_SQRT_2;

const BUILTIN_PRESETS: [&str; 5] = ["flat", "bass", "vocal", "treble", "loudness"];

const GAIN_KINDS: [&str; 3] = ["peaking", "low_shelf", "high_shelf"];
const FIRST_ORDER_KINDS: [&str; 2] = ["low_pass_1", "high_pass_1"];
const ALL_KINDS: [&str; 10] = [
    "peaking",
    "low_shelf",
    "high_shelf",
    "low_pass",
    "high_pass",
    "band_pass",
    "notch",
    "all_pass",
    "low_pass_1",
    "high_pass_1",
];

#[cfg(test)]
fn temporary_root(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("lunac-daemon-tuning-{name}-{}", std::process::id()))
}

// ── 子模块 ─────────────────────────────────────────────────────
//
// 本文件只保留共享常量、`temporary_root` 与 `dispatch` 分发入口；
// 各实现按域拆到下面的子模块，对外仍走 `routes::tuning::*`。
mod bridge;
mod fr;
mod global;
mod integrations;
mod normalize;
mod presets;
mod state;
mod views;

#[cfg(test)]
mod tests;

use bridge::*;
use fr::*;
use global::*;
use integrations::*;
use normalize::*;
use presets::*;
use state::*;
use views::*;

pub fn dispatch(root: &Path, method: &str, rest: &str, target: &str, body: &[u8]) -> Response {
    let mut parts = rest.splitn(2, '/');
    let action = parts.next().unwrap_or("");
    let sub = parts.next().unwrap_or("");
    match (method, action) {
        ("GET", "state") => match state_view(root) {
            Ok(state) => Response::ok(json!({ "ok": true, "state": state })),
            Err(error) => Response::error("500 Internal Server Error", error),
        },
        ("POST", "state") => set_state(root, body),
        ("POST", "enabled") => set_enabled(root, body),
        ("POST", "reset") => reset(root, body),
        ("GET", "response") => {
            let _ = query_param(target, "channel");
            match response_view(root) {
                Ok(response) => {
                    let mut body = response;
                    body["ok"] = json!(true);
                    Response::ok(body)
                }
                Err(error) => Response::error("500 Internal Server Error", error),
            }
        }
        ("GET", "meter") => meter_view(root),
        ("POST", "eapo") if sub == "import" => eapo_import(root, body),
        ("GET", "eapo") if sub == "export" => eapo_export(root),
        ("GET", "presets") => list_presets(root),
        ("POST", "presets") if sub == "apply" => apply_preset(root, body),
        ("POST", "presets") => save_or_apply_preset(root, body),
        ("DELETE", "presets") => delete_preset(root, &percent_decode(sub)),
        ("GET", "probe") => match probe_view(root) {
            Ok(probe) => {
                let mut body = probe.clone();
                body["ok"] = json!(true);
                body["probe"] = probe;
                Response::ok(body)
            }
            Err(error) => Response::error("500 Internal Server Error", error),
        },
        ("GET", "global") if sub == "status" => global_status(root),
        ("POST", "global") if sub == "mode" => global_mode(root, body),
        ("POST", "global") if sub == "restore" => global_restore(root),
        ("POST", "fr-predict") => fr_predict(root, body),
        ("POST", "vbcable") if sub == "download" => vbcable_download(root),
        ("GET", "vbcable") if sub == "progress" => vbcable_progress(root),
        ("POST", "vbcable") if sub == "cancel" => vbcable_cancel(),

        // ── A1 空间音效 ───────────────────────────────────────────────
        ("GET", "spatial") if sub == "presets" => Response::ok(core_mic::spatial_presets(root)),
        ("POST", "spatial") if sub == "config" => match body_json(body) {
            Ok(value) => value_or_bad_request(core_mic::set_spatial_config(root, &value)),
            Err(error) => Response::error("400 Bad Request", error),
        },

        // ── A2 麦克风链 + 音效板 ──────────────────────────────────────
        ("GET", "mic") if sub == "status" => Response::ok(core_mic::mic_status(root)),
        ("GET", "mic") if sub == "sessions" => mic_sessions(root),
        ("POST", "mic") if sub == "config" => mic_config_route(root, body),
        // Wave 3A：按应用（PID）混音开关 / 独立音量。
        ("POST", "mic") if sub == "app-mix" => mic_app_mix(body),
        ("GET", "soundboard") if sub == "clips" => Response::ok(core_mic::soundboard_clips(root)),
        ("POST", "soundboard") if sub == "clips" => match body_json(body) {
            Ok(value) => value_or_bad_request(core_mic::add_soundboard_clip(root, &value)),
            Err(error) => Response::error("400 Bad Request", error),
        },
        ("POST", "soundboard") if sub == "update" => soundboard_update(root, body),
        ("DELETE", "soundboard") if sub == "clips" || sub.starts_with("clips/") => {
            soundboard_delete(root, sub, target, body)
        }
        ("POST", "soundboard") if sub == "play" => match body_json(body) {
            Ok(value) => value_or_bad_request(core_mic::play_soundboard_clip(root, &value)),
            Err(error) => Response::error("400 Bad Request", error),
        },
        ("POST", "soundboard") if sub == "stop" => Response::ok(core_mic::stop_soundboard(root)),

        // ── A3 主人物声纹 ─────────────────────────────────────────────
        ("GET", "voiceprint") if sub == "prompt" => Response::ok(core_mic::voiceprint_prompt()),
        ("POST", "voiceprint") if sub == "enroll/start" => match body_json(body) {
            Ok(value) => value_or_bad_request(core_mic::start_enroll(root, &value)),
            Err(error) => Response::error("400 Bad Request", error),
        },
        ("POST", "voiceprint") if sub == "enroll/finish" => match body_json(body) {
            Ok(value) => value_or_bad_request(core_mic::finish_enroll(root, &value)),
            Err(error) => Response::error("400 Bad Request", error),
        },
        ("DELETE", "voiceprint") if sub.is_empty() => {
            Response::ok(core_mic::delete_voiceprint(root))
        }
        ("GET", "voiceprint") if sub == "status" => Response::ok(core_mic::voiceprint_status(root)),
        ("POST", "voiceprint") if sub == "config" => match body_json(body) {
            Ok(value) => value_or_bad_request(core_mic::set_voiceprint_config(root, &value)),
            Err(error) => Response::error("400 Bad Request", error),
        },

        // ── A4 实时变声器 ─────────────────────────────────────────────
        ("GET", "voice-fx") if sub == "presets" => {
            Response::ok(core_mic::voice_fx_presets(root))
        }
        ("POST", "voice-fx") if sub == "config" => match body_json(body) {
            Ok(value) => value_or_bad_request(core_mic::set_voice_fx_config(root, &value)),
            Err(error) => Response::error("400 Bad Request", error),
        },

        _ => Response::error("404 Not Found", "unknown tuning action"),
    }
}
