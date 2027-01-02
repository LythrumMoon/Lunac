//! 调音控制面（重建 v1 `app/src-tauri/src/player.rs` 的 tuning 部分 + 预设 / A-B 快照）。
//!
//! **与 v1 的关系**：v1 的调音状态机全部写在 `player.rs` 里（与 rodio 的播放源同文件），
//! 本模块把**控制面**原样搬过来：配置（`<exe 根>\config\tuning.json`）、内置预设、
//! 用户预设（`config\tuning\presets\preset-*.json`）、A/B 盲测快照、频响曲线 DTO。
//! **DSP 内核一行都不重写** —— 直接依赖仓库里那棵 `tuning-engine/`（v1 也是库依赖）。
//!
//! 本模块**不含播放**：出声链路（rodio）是下一步的 `player`；这里只保证「链能编出来、
//! 配置能存、曲线能算」。`build_chain_from` 就是那条唯一的合法性入口
//! （`ChainConfig::from_json` 的 `deny_unknown_fields` + 逐段校验兜底）。
//!
//! 口径与 v1 逐条一致：
//!   · 默认预设 = `flat`（2026-10-03 用户口径：不主动调就什么都不加）；
//!   · 默认**关闭**（DSP 改声音，必须用户主动打开）；
//!   · `on=false` 的段保留在配置里、下发前摘掉（关/开无损往返）；
//!   · 低音 / 高音是**快捷增益**，由 `effective_json` 追加成 low_shelf / high_shelf；
//!   · 校验一律用 **44.1kHz**（Nyquist 最窄的常用档，过了就等于 48k / 96k 都过）；
//!   · 写顺序 = 先校验 → 再落盘 → 最后改内存并自增版本号（失败不会留下「界面已生效、
//!     重启就没了」的分裂状态）。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use tuning_engine::chain::Chain;
use tuning_engine::config::{
    ChainConfig, LimiterConfig, LoudnessConfig, SubBassConfig, TubeWarmthConfig, VirtualSpeaker,
    MAX_EQ_BANDS,
};

mod apo_shm;
mod commands;
mod constants;
mod dialog;
mod dto;
mod engine;
mod patch;
mod preset_cmd;
mod presets;
mod serde_util;
mod store;
mod types;

pub use self::commands::{
    apply_preset_json, eapo_export_json, eapo_import_json, get_json, meter_json, publish_meter,
    set_chain_json, set_enabled_json, set_preset_json,
};
pub use self::dialog::{pick_export_json, pick_ir_json, pick_preset_json};
pub use self::dto::reference_db;
pub use self::engine::build_chain;
pub use self::preset_cmd::{
    ab_apply_json, ab_save_json, ab_state_json, preset_delete_json, preset_export_json,
    preset_import_json, preset_rename_json, preset_save_json,
};
pub use self::store::{for_channels, TuningShared};
pub use self::types::{TuningCondBlock, TuningConfig, TuningCopy, TuningFilter};

pub(crate) use self::constants::METER_FRAME_INTERVAL;
pub(crate) use self::store::shared_handle;

// 子模块之间共享的内部件：集中提到本模块的命名空间，
// 子模块与单测一律用 `use super::*;` 取（与拆分前同文件内可见性等价）。
#[allow(unused_imports)]
use self::commands::{fail, ok};
#[allow(unused_imports)]
use self::constants::{
    BASS_SHELF_HZ, CROSSFEED_MODES, CROSSFEED_OFF, CUSTOM_PRESET, DEFAULT_CROSSFEED_STRENGTH,
    DEFAULT_PRESET, EAPO_RATE, PRESET_FILE_PREFIX, RESPONSE_POINTS, TREBLE_SHELF_HZ,
    TUNING_PRESETS, VALIDATE_RATE,
};
#[allow(unused_imports)]
use self::dialog::{pick_open_path, pick_save_path, picked};
#[allow(unused_imports)]
use self::dto::{dto, log_spaced_freqs, response_of};
#[allow(unused_imports)]
use self::engine::{
    default_tuning_config, effective_json, engine_filters, filters_from_preset, migrate_tuning,
    preset_json,
};
#[allow(unused_imports)]
use self::patch::{
    key_of, parse_virtual_speakers, patch_limiter, patch_loudness, patch_phase2, patch_sub_bass,
    patch_tube_warmth,
};
#[allow(unused_imports)]
use self::presets::{
    ab_state, delete_user_preset, find_user_preset, find_user_preset_path, list_user_presets,
    preset_file_name, read_preset_file, rename_user_preset, resolve_preset, save_user_preset,
};
#[allow(unused_imports)]
use self::serde_util::{
    default_crossfeed_mode, default_crossfeed_strength, default_preset, default_stereo_width,
    is_crossfeed_off, is_default_crossfeed_strength, is_default_limiter, is_default_loudness,
    is_default_sub_bass, is_default_tube_warmth, is_false, is_one, is_zero, number_or, yes,
};
#[allow(unused_imports)]
use self::store::{
    ab_slot_path, apply, config_path, current, load_config, presets_dir, save_config, shared,
    shared_root, SHARED,
};
#[allow(unused_imports)]
use self::types::TuningPreset;

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lunac-tuning-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn default_config_is_flat_and_disabled() {
        let cfg = default_tuning_config();
        assert!(!cfg.enabled, "DSP 默认必须关（opt-in）");
        assert_eq!(cfg.preset, "flat");
        assert_eq!(cfg.preamp_db, 0.0);
        assert!(cfg.filters.is_empty(), "flat 展开就是空链");
    }

    #[test]
    fn legacy_config_is_migrated_to_expanded_filters() {
        // 老配置只有 {enabled, preset}：升级后必须把 bass 那档展开出来
        let legacy: TuningConfig =
            serde_json::from_str(r#"{ "enabled": true, "preset": "bass" }"#).unwrap();
        let cfg = migrate_tuning(legacy);
        assert_eq!(cfg.filters.len(), 2);
        assert_eq!(cfg.preamp_db, -6.0);
        assert_eq!(cfg.filters[0].kind, "low_shelf");
        // 认不出的 preset ⇒ 没有可展开的段，配置原样留着（CMD-060 Item 8：
        // 旧实现回落 `default_tuning_config()`，连 `enabled: true` 都会被抹掉）。
        let broken: TuningConfig =
            serde_json::from_str(r#"{ "enabled": true, "preset": "nope" }"#).unwrap();
        let migrated = migrate_tuning(broken);
        assert_eq!(migrated.preset, "nope", "preset 字符串不该被改写");
        assert!(migrated.enabled, "回落也不能关掉 DSP");
        assert!(migrated.filters.is_empty(), "认不出的预设展不开，保持空链");
    }

    #[test]
    fn empty_filters_do_not_wipe_the_rest_of_the_config() {
        // CMD-058：参数段被删光、只剩五项效果器的配置必须原样存活。
        // 旧实现在这里回落 `default_tuning_config()`，用户看到的就是「设置回默认」。
        let root = temp_root("keep-effects");
        let cfg = TuningConfig {
            enabled: true,
            preset: "custom".into(),
            preamp_db: -2.0,
            bass_db: 4.5,
            treble_db: 2.0,
            filters: Vec::new(),
            graphic_eq: Vec::new(),
            delay_ms: 15.0,
            channel_copy: Vec::new(),
            convolution: None,
            if_else: vec![TuningCondBlock {
                channel: 0,
                then: vec![TuningFilter {
                    kind: "peaking".into(),
                    freq_hz: 220.0,
                    gain_db: Some(-3.0),
                    q: Some(1.2),
                    on: true,
                }],
                else_filters: Vec::new(),
            }],
            ..TuningConfig::default()
        };
        save_config(&root, &cfg).unwrap();
        let loaded = load_config(&root);
        assert!(loaded.enabled, "enabled 必须保住");
        assert_eq!(loaded.preset, "custom");
        assert_eq!(loaded.preamp_db, -2.0);
        assert_eq!(loaded.bass_db, 4.5);
        assert_eq!(loaded.treble_db, 2.0);
        assert_eq!(loaded.delay_ms, 15.0);
        assert!(loaded.filters.is_empty(), "空 filters 不能被预设悄悄填满");
        assert_eq!(loaded.if_else.len(), 1, "if_else 必须保住");
        assert_eq!(loaded.if_else[0].then.len(), 1);
        assert_eq!(loaded.if_else[0].then[0].freq_hz, 220.0);
        // 直接过一遍迁移（不落盘）也要保住
        let migrated = migrate_tuning(serde_json::from_str::<TuningConfig>(
            r#"{ "enabled": true, "preset": "custom", "preamp_db": -2.0,
                 "bass_db": 4.5, "treble_db": 2.0, "filters": [], "delay_ms": 15.0 }"#,
        )
        .unwrap());
        assert_eq!(migrated.preamp_db, -2.0);
        assert_eq!(migrated.bass_db, 4.5);
        assert_eq!(migrated.treble_db, 2.0);
        assert_eq!(migrated.delay_ms, 15.0);
        assert!(migrated.filters.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// CMD-060 Item 8：`migrate_tuning` 的回落分支必须返回**原配置**。
    ///
    /// `{enabled: true, preset: "flat"}` 没有可展开的预设段（`filters_from_preset("flat")`
    /// 给的是空链），旧实现直接 `default_tuning_config()` —— 连 `enabled: true` 一起
    /// 抹成 `false`，用户重开就被静默关掉。
    #[test]
    fn migrate_fallback_keeps_the_config_instead_of_resetting_it() {
        // flat 预设：展开是空链 ⇒ 走回落分支。
        let cfg: TuningConfig =
            serde_json::from_str(r#"{ "enabled": true, "preset": "flat" }"#).unwrap();
        let migrated = migrate_tuning(cfg);
        assert!(migrated.enabled, "回落不能把 enabled 抹成 false");
        assert_eq!(migrated.preset, "flat");
        assert!(migrated.filters.is_empty());

        // 认不出的 preset 同样保留其余字段（只丢掉「展开预设」这件事）。
        let unknown: TuningConfig = serde_json::from_str(
            r#"{ "enabled": true, "preset": "nope", "bass_db": 3.0, "delay_ms": 8.0 }"#,
        )
        .unwrap();
        let migrated = migrate_tuning(unknown);
        assert!(migrated.enabled, "未知 preset 也要保住 enabled");
        assert_eq!(migrated.preset, "nope", "preset 字符串原样留着");
        assert_eq!(migrated.bass_db, 3.0);
        assert_eq!(migrated.delay_ms, 8.0);
        // 老版 `{enabled, preset}` 仍然要展开（bass 两段）——回落放宽不等于取消迁移。
        let legacy: TuningConfig =
            serde_json::from_str(r#"{ "enabled": true, "preset": "bass" }"#).unwrap();
        assert_eq!(migrate_tuning(legacy).filters.len(), 2);
    }

    #[test]
    fn effective_json_drops_off_filters_and_appends_shelf_gains() {
        let root = temp_root("effective");
        let cfg = TuningConfig {
            enabled: true,
            preset: "custom".into(),
            preamp_db: -3.0,
            bass_db: 4.0,
            treble_db: -2.0,
            filters: vec![
                TuningFilter {
                    kind: "peaking".into(),
                    freq_hz: 1000.0,
                    gain_db: Some(2.0),
                    q: Some(1.0),
                    on: true,
                },
                TuningFilter {
                    kind: "peaking".into(),
                    freq_hz: 3000.0,
                    gain_db: Some(9.0),
                    q: None,
                    on: false,
                },
            ],
            ..TuningConfig::default()
        };
        let json = effective_json(&root, &cfg);
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        let filters = value["filters"].as_array().unwrap();
        assert_eq!(filters.len(), 3, "关闭的段必须被摘掉，低/高音各追加一条");
        assert_eq!(filters[0]["freq_hz"], 1000.0);
        assert_eq!(filters[1]["kind"], "low_shelf");
        assert_eq!(filters[1]["freq_hz"], BASS_SHELF_HZ);
        assert_eq!(filters[2]["kind"], "high_shelf");
        assert_eq!(filters[2]["freq_hz"], TREBLE_SHELF_HZ);
        // 引擎必须能认这份 JSON
        build_chain(&root, &cfg, VALIDATE_RATE).expect("引擎应接受这条链");
    }

    #[test]
    fn invalid_chain_is_rejected_with_a_reason() {
        let root = temp_root("invalid");
        // 未知字段：引擎 `deny_unknown_fields` 必定拒绝
        let mut cfg = default_tuning_config();
        cfg.filters = vec![TuningFilter {
            kind: "peaking".into(),
            freq_hz: 1000.0,
            gain_db: Some(1.0),
            q: Some(1.0),
            on: true,
        }];
        cfg.graphic_eq = vec![serde_json::json!({ "bogus": 1 })];
        assert!(build_chain(&root, &cfg, VALIDATE_RATE).is_err(), "未知效果器字段必须报错");
    }

    #[test]
    fn response_curve_shows_the_bass_shelf() {
        let root = temp_root("response");
        let preset = resolve_preset(&root, "bass").unwrap();
        let cfg = TuningConfig::from_preset(&preset, true);
        let (freqs, db, _) = response_of(&root, &cfg, 48_000.0);
        assert_eq!(freqs.len(), RESPONSE_POINTS);
        assert_eq!(db.len(), RESPONSE_POINTS);
        // 120Hz 附近应明显高于 10kHz（低音 +6 / 高音 −2，preamp −6）
        let near = |hz: f64| {
            let index = freqs
                .iter()
                .enumerate()
                .min_by(|a, b| {
                    (a.1 - hz).abs().partial_cmp(&(b.1 - hz).abs()).unwrap()
                })
                .map(|(i, _)| i)
                .unwrap();
            db[index]
        };
        assert!(near(120.0) > near(10_000.0) + 3.0, "低音必须明显高于高音");
    }

    #[test]
    fn user_presets_round_trip_and_require_overwrite() {
        let dir = temp_root("presets").join("presets");
        let cfg = TuningConfig {
            preset: "mine".into(),
            preamp_db: -1.5,
            filters: vec![TuningFilter {
                kind: "low_shelf".into(),
                freq_hz: 120.0,
                gain_db: Some(3.0),
                q: None,
                on: true,
            }],
            ..TuningConfig::default()
        };
        save_user_preset(&dir, &TuningPreset::snapshot(&cfg, "我的链"), false).unwrap();
        assert!(save_user_preset(&dir, &TuningPreset::snapshot(&cfg, "我的链"), false).is_err());
        save_user_preset(&dir, &TuningPreset::snapshot(&cfg, "我的链"), true).unwrap();
        let listed = list_user_presets(&dir);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "我的链");
        assert_eq!(listed[0].filters.len(), 1);
        // 重命名后旧文件必须消失、按新名字能找到
        rename_user_preset(&dir, "我的链", "改名后").unwrap();
        assert!(find_user_preset(&dir, "我的链").is_none());
        assert!(find_user_preset(&dir, "改名后").is_some());
        delete_user_preset(&dir, "改名后").unwrap();
        assert!(list_user_presets(&dir).is_empty());
    }

    #[test]
    fn preset_file_names_avoid_windows_reserved_words_and_illegal_chars() {
        assert_eq!(preset_file_name("我的链"), Some("preset-我的链.json".to_string()));
        assert_eq!(preset_file_name("a/b:c"), Some("preset-a_b_c.json".to_string()));
        assert_eq!(preset_file_name("   "), None);
        // 前缀保证 `CON` 这类保留名不会被当成设备名
        assert_eq!(preset_file_name("CON"), Some("preset-CON.json".to_string()));
    }

    // ── Phase 2（Batch 2）───────────────────────────────────────────────

    fn phase2_config() -> TuningConfig {
        let mut cfg = default_tuning_config();
        cfg.enabled = true;
        cfg.preset = CUSTOM_PRESET.to_string();
        cfg.balance = -0.25;
        cfg.left_damping_db = -3.0;
        cfg.right_damping_db = -1.5;
        cfg.left_delay_us = 120.0;
        cfg.right_delay_us = 40.0;
        cfg.crossfeed_mode = "jan_meier".into();
        cfg.crossfeed_strength = 0.8;
        cfg.stereo_width = 1.6;
        cfg.auto_preamp = true;
        cfg
    }

    #[test]
    fn phase2_fields_default_to_neutral_and_stay_out_of_old_configs() {
        let cfg = default_tuning_config();
        assert_eq!(cfg.balance, 0.0);
        assert_eq!(cfg.crossfeed_mode, "off");
        assert_eq!(cfg.crossfeed_strength, DEFAULT_CROSSFEED_STRENGTH);
        assert_eq!(cfg.stereo_width, 1.0);
        assert!(!cfg.auto_preamp);
        // 老配置（只有 enabled / preset）读进来仍然是中性值
        let legacy: TuningConfig = serde_json::from_str(r#"{ "enabled": false }"#).unwrap();
        assert_eq!(legacy.stereo_width, 1.0, "缺省必须是 1.0，不能是 0");
        assert_eq!(legacy.crossfeed_strength, 0.5);
        assert_eq!(legacy.crossfeed_mode, "off");
        // 中性值不落盘：存出来的 JSON 里一个 Phase 2 字段都不该出现
        let text = serde_json::to_string(&default_tuning_config()).unwrap();
        for key in [
            "balance",
            "left_damping_db",
            "right_damping_db",
            "left_delay_us",
            "right_delay_us",
            "crossfeed_mode",
            "crossfeed_strength",
            "stereo_width",
            "auto_preamp",
        ] {
            assert!(!text.contains(key), "中性值不该写进文件：{key} 出现在 {text}");
        }
    }

    #[test]
    fn phase2_fields_round_trip_through_the_config_file() {
        let root = temp_root("phase2-roundtrip");
        let cfg = phase2_config();
        save_config(&root, &cfg).unwrap();
        let loaded = load_config(&root);
        assert_eq!(loaded.balance, -0.25);
        assert_eq!(loaded.left_damping_db, -3.0);
        assert_eq!(loaded.right_damping_db, -1.5);
        assert_eq!(loaded.left_delay_us, 120.0);
        assert_eq!(loaded.right_delay_us, 40.0);
        assert_eq!(loaded.crossfeed_mode, "jan_meier");
        assert_eq!(loaded.crossfeed_strength, 0.8);
        assert_eq!(loaded.stereo_width, 1.6);
        assert!(loaded.auto_preamp, "auto_preamp 必须活着回来");
        // 非中性值必须真的写进文件（否则「重启就没了」）
        let text = std::fs::read_to_string(config_path(&root)).unwrap();
        assert!(text.contains("\"balance\": -0.25"), "{text}");
        assert!(text.contains("\"crossfeed_mode\": \"jan_meier\""), "{text}");
        // 只调立体声、没有任何滤波器的配置不能被预设展开盖掉
        let mut stereo_only = TuningConfig::default();
        stereo_only.preset = "bass".into();
        stereo_only.balance = 0.4;
        let migrated = migrate_tuning(stereo_only);
        assert_eq!(migrated.balance, 0.4);
        assert!(migrated.filters.is_empty(), "手改过的配置不该被预设填满");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn phase2_values_reach_the_engine_and_are_validated() {
        let root = temp_root("phase2-engine");
        let cfg = phase2_config();
        let json = effective_json(&root, &cfg);
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["balance"], -0.25);
        assert_eq!(value["crossfeed_mode"], "jan_meier");
        assert_eq!(value["stereo_width"], 1.6);
        assert_eq!(value["auto_preamp"], true);
        let parsed = ChainConfig::from_json(&json, VALIDATE_RATE).expect("引擎应接受这条链");
        assert_eq!(parsed.balance, -0.25);
        assert_eq!(parsed.left_delay_us, 120.0);
        assert_eq!(parsed.crossfeed_strength, 0.8);
        // 中性值同样要下发（否则「拨回 0」到不了引擎）
        let neutral = effective_json(&root, &TuningConfig::default());
        let neutral: serde_json::Value = serde_json::from_str(&neutral).unwrap();
        assert_eq!(neutral["stereo_width"], 1.0);
        assert_eq!(neutral["crossfeed_mode"], "off");
        // 越界值由 `build_chain` 拒绝
        let mut bad = cfg.clone();
        bad.stereo_width = 5.0;
        assert!(build_chain(&root, &bad, VALIDATE_RATE).is_err(), "stereo_width 5.0 必须被拒");
        let mut bad_mode = cfg;
        bad_mode.crossfeed_mode = "nope".into();
        assert!(build_chain(&root, &bad_mode, VALIDATE_RATE).is_err(), "未知 crossfeed 模式必须被拒");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn set_chain_accepts_camel_and_snake_case_and_keeps_omitted_fields() {
        // 这条用例要动进程内唯一的那份共享状态，和别的用例一起跑会互相踩；
        // 所以它自己的断言全部串成一遍走完。
        let root = temp_root("phase2-set-chain");
        let camel = serde_json::json!({
            "preampDb": 0.0,
            "filters": [],
            "balance": -0.4,
            "leftDampingDb": -2.0,
            "leftDelayUs": 250.0,
            "crossfeedMode": "CHU_MOY",
            "crossfeedStrength": 0.9,
            "stereoWidth": 1.4,
            "autoPreamp": true,
        });
        let first: serde_json::Value =
            serde_json::from_str(&set_chain_json(&root, &camel.to_string())).unwrap();
        assert_eq!(first["ok"], true, "{}", first);
        let data = &first["data"];
        assert_eq!(data["balance"], -0.4);
        assert_eq!(data["leftDampingDb"], -2.0);
        assert_eq!(data["leftDelayUs"], 250.0);
        assert_eq!(data["crossfeedMode"], "chu_moy", "模式要归一成引擎认的小写名");
        assert_eq!(data["autoPreamp"], true);

        // 只给一个 snake_case 字段：其余八个必须原样保留
        let patch = serde_json::json!({
            "preampDb": 0.0,
            "filters": [],
            "right_delay_us": 75.0,
        });
        let second: serde_json::Value =
            serde_json::from_str(&set_chain_json(&root, &patch.to_string())).unwrap();
        assert_eq!(second["ok"], true, "{}", second);
        let data = &second["data"];
        assert_eq!(data["rightDelayUs"], 75.0);
        assert_eq!(data["leftDelayUs"], 250.0, "省略的字段必须保持原值");
        assert_eq!(data["balance"], -0.4);
        assert_eq!(data["stereoWidth"], 1.4);
        assert_eq!(data["crossfeedStrength"], 0.9);

        // 非法模式 / 越界值必须被拒（而且不能落盘改变状态）
        let bad_mode = serde_json::json!({ "preampDb": 0.0, "filters": [], "crossfeedMode": "nope" });
        let refused: serde_json::Value =
            serde_json::from_str(&set_chain_json(&root, &bad_mode.to_string())).unwrap();
        assert_eq!(refused["ok"], false);
        let bad_width = serde_json::json!({ "preampDb": 0.0, "filters": [], "stereoWidth": 3.0 });
        let refused: serde_json::Value =
            serde_json::from_str(&set_chain_json(&root, &bad_width.to_string())).unwrap();
        assert_eq!(refused["ok"], false);
        let after = current(&root).unwrap();
        assert_eq!(after.stereo_width, 1.4, "被拒的请求不能改动当前配置");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn meter_json_reports_the_latest_snapshot() {
        let root = temp_root("phase2-meter");
        let idle: serde_json::Value = serde_json::from_str(&meter_json(&root)).unwrap();
        assert_eq!(idle["ok"], true);
        assert_eq!(idle["data"]["peakL"], 0.0);
        assert_eq!(idle["data"]["clippedSamples"], 0);

        let snap = tuning_engine::chain::MeterSnapshot {
            peak_l: 0.5,
            peak_r: 0.25,
            rms_l: 0.2,
            rms_r: 0.1,
            peak_db_l: -6.02,
            peak_db_r: -12.04,
            rms_db_l: -13.98,
            rms_db_r: -20.0,
            clipped_samples: 7,
            auto_preamp_reduction_db: 1.5,
        };
        shared(&root).update_meter(snap);
        assert_eq!(shared(&root).meter_snapshot(), snap, "写进去什么就该读回什么");
        let live: serde_json::Value = serde_json::from_str(&meter_json(&root)).unwrap();
        let data = &live["data"];
        assert_eq!(data["peakL"], 0.5);
        assert_eq!(data["peakR"], 0.25);
        assert_eq!(data["rmsR"], 0.1);
        assert!((data["peakDbL"].as_f64().unwrap() - -6.02).abs() < 1e-9);
        assert_eq!(data["clippedSamples"], 7);
        assert_eq!(data["autoPreampReductionDb"], 1.5);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn eapo_import_replaces_the_chain_and_export_round_trips() {
        let root = temp_root("phase2-eapo");
        let text = "\
Preamp: -6.0 dB
Filter 1: ON PK Fc 105 Hz Gain 5.5 dB Q 0.70
Filter 2: ON LSC Fc 120 Hz Gain 3.0 dB Q 0.71
Filter 3: ON HPQ Fc 30 Hz Q 0.71
Filter 4: OFF PK Fc 3000 Hz Gain -2.0 dB Q 1.0
Delay: 12.5 ms
";
        let imported: serde_json::Value =
            serde_json::from_str(&eapo_import_json(&root, text)).unwrap();
        assert_eq!(imported["ok"], true, "{}", imported);
        let data = &imported["data"];
        assert_eq!(data["preset"], "custom");
        assert_eq!(data["preampDb"], -6.0);
        assert_eq!(data["delayMs"], 12.5);
        let filters = data["filters"].as_array().unwrap();
        assert_eq!(filters.len(), 3, "OFF 的那段解析期就该被丢掉");
        assert_eq!(filters[0]["kind"], "peaking");
        assert_eq!(filters[1]["kind"], "low_shelf");
        assert_eq!(filters[2]["kind"], "high_pass");
        assert_eq!(filters[0]["on"], true);

        let exported: serde_json::Value =
            serde_json::from_str(&eapo_export_json(&root)).unwrap();
        assert_eq!(exported["ok"], true, "{}", exported);
        let out = exported["data"]["text"].as_str().unwrap();
        assert!(out.starts_with("Preamp: -6 dB"), "{out}");
        assert!(out.contains("Filter 1: ON PK Fc 105 Hz"), "{out}");
        assert!(out.contains("Delay: 12.5 ms"), "{out}");
        // 导出的文本读回来必须还是同一条链
        let reparsed = tuning_engine::eapo::parse_eapo_txt(out, EAPO_RATE).unwrap();
        assert_eq!(reparsed.preamp_db, -6.0);
        assert_eq!(reparsed.filters.len(), 3);
        assert_eq!(reparsed.delay_ms, 12.5);

        // 坏文本：报错且不动当前配置
        let broken: serde_json::Value =
            serde_json::from_str(&eapo_import_json(&root, "Filter 1: ON PK Fc 999999 Hz Gain 1 dB Q 1\n"))
                .unwrap();
        assert_eq!(broken["ok"], false, "越过 Nyquist 的频点必须被拒");
        assert_eq!(current(&root).unwrap().delay_ms, 12.5);
        let _ = std::fs::remove_dir_all(&root);
    }

    // ── 32 段 EQ 上限 + 新增 4 枚效果器 + 虚拟扬声器阵列（Slice T1）──

    #[test]
    fn eq_band_cap_is_thirty_two_and_set_chain_trims_the_excess() {
        let root = temp_root("eq-32-cap");
        let bands: Vec<serde_json::Value> = (0..40)
            .map(|i| {
                serde_json::json!({
                    "kind": "peaking",
                    "freq_hz": 40.0 * 1.1_f64.powi(i),
                    "gain_db": 1.0,
                    "q": 2.0,
                    "on": true,
                })
            })
            .collect();
        let payload = serde_json::json!({ "preampDb": 0.0, "filters": bands });
        let response: serde_json::Value =
            serde_json::from_str(&set_chain_json(&root, &payload.to_string())).unwrap();
        assert_eq!(response["ok"], true, "{}", response);
        let filters = response["data"]["filters"].as_array().unwrap();
        assert_eq!(filters.len(), MAX_EQ_BANDS, "超过 32 段的部分必须被裁剪");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn new_effects_are_neutral_by_default_and_do_not_touch_old_configs() {
        let cfg = default_tuning_config();
        assert_eq!(cfg.limiter, LimiterConfig::default());
        assert_eq!(cfg.sub_bass.cutoff_hz, 85.0);
        assert!(cfg.virtual_speakers.is_empty());
        // 中性值不落盘：旧配置文件格式一个字节都不多。
        let text = serde_json::to_string(&cfg).unwrap();
        for key in ["limiter", "loudness", "tube_warmth", "sub_bass", "virtual_speakers"] {
            assert!(!text.contains(key), "中性值不该写进文件：{key} 出现在 {text}");
        }
        // 老配置（只有 enabled）读进来落到同样的缺省值。
        let legacy: TuningConfig = serde_json::from_str(r#"{ "enabled": true }"#).unwrap();
        assert_eq!(legacy.limiter.ceiling_db, -0.5);
        assert_eq!(legacy.limiter.threshold_db, -12.0);
        assert_eq!(legacy.limiter.ratio, 4.0);
        assert_eq!(legacy.sub_bass.cutoff_hz, 85.0);
        // 只开了新效果器、没有任何滤波器的配置不能被预设展开盖掉。
        let mut only = default_tuning_config();
        only.preset = "bass".into();
        only.sub_bass.enabled = true;
        only.sub_bass.amount = 0.5;
        let migrated = migrate_tuning(only);
        assert!(migrated.sub_bass.enabled, "手开的效果器不能被预设擦掉");
        assert!(migrated.filters.is_empty(), "没调滤波器就不该展开预设");
    }

    #[test]
    fn new_effects_patch_dto_and_reach_the_engine() {
        let root = temp_root("new-effects-engine");
        let mut cfg = default_tuning_config();
        let payload = serde_json::json!({
            "limiter": { "enabled": true, "ceilingDb": -1.0, "thresholdDb": -10.0, "ratio": 6.0 },
            "loudness": { "enabled": true, "amount": 0.4 },
            "tubeWarmth": { "enabled": true, "drive": 0.3 },
            "subBass": { "enabled": true, "amount": 0.5, "cutoffHz": 90 },
            "virtualSpeakers": [
                { "id": "fl", "name": "Front Left", "role": "front", "azimuth": -30,
                  "elevation": 0, "distance": 1.2, "feed": "FL", "gainDb": -2.0,
                  "delayMs": 0.2, "mute": false, "solo": true }
            ],
        });
        patch_phase2(&mut cfg, &payload).expect("新效果器补丁应被接受");
        assert!(cfg.limiter.enabled);
        assert_eq!(cfg.limiter.ceiling_db, -1.0);
        assert_eq!(cfg.loudness.amount, 0.4);
        assert_eq!(cfg.tube_warmth.drive, 0.3);
        assert_eq!(cfg.sub_bass.cutoff_hz, 90.0);
        assert_eq!(cfg.virtual_speakers.len(), 1);
        assert_eq!(cfg.virtual_speakers[0].gain_db, -2.0);
        assert!(cfg.virtual_speakers[0].solo && !cfg.virtual_speakers[0].mute);

        // 生效到引擎：effective_json 里的蛇形字段被 ChainConfig 接受。
        let json = effective_json(&root, &cfg);
        let parsed = ChainConfig::from_json(&json, VALIDATE_RATE).expect("引擎应接受新效果器字段");
        assert!(parsed.limiter.enabled);
        assert_eq!(parsed.limiter.ratio, 6.0);
        assert_eq!(parsed.loudness.amount, 0.4);
        assert_eq!(parsed.tube_warmth.drive, 0.3);
        assert_eq!(parsed.sub_bass.cutoff_hz, 90.0);
        assert_eq!(parsed.virtual_speakers.len(), 1);
        assert_eq!(parsed.virtual_speakers[0].feed, "FL");
        build_chain(&root, &cfg, VALIDATE_RATE).expect("整条链应能编出来");

        // 越界值必须被拒（由 build_chain 报错，不能静默落到引擎）。
        let mut bad = cfg.clone();
        bad.loudness.amount = 2.0;
        assert!(build_chain(&root, &bad, VALIDATE_RATE).is_err());
        let mut bad_speaker = cfg.clone();
        bad_speaker.virtual_speakers[0].azimuth = 400.0;
        assert!(build_chain(&root, &bad_speaker, VALIDATE_RATE).is_err());

        // DTO 必须暴露 camelCase 结构与虚拟扬声器数组（值取决于进程内共享状态，这里只查形状）。
        let state: serde_json::Value = serde_json::from_str(&get_json(&root)).unwrap();
        let data = &state["data"];
        assert!(data["limiter"].get("ceilingDb").is_some());
        assert!(data["tubeWarmth"].get("drive").is_some());
        assert!(data["subBass"].get("cutoffHz").is_some());
        assert!(data["virtualSpeakers"].is_array());
        let _ = std::fs::remove_dir_all(&root);
    }
}
