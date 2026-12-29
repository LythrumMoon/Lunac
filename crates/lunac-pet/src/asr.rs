//! 桌宠「语音输入」：Windows 内置离线语音识别（一次一句）。
//!
//! 与 v1 `commands::recognize_speech` 同口径：调用 `Windows.Media.SpeechRecognition`，
//! 不做云端上传、不引入第三方 ASR。识别在后台线程跑（`pet.rs` 收到页面指令后 spawn），
//! 完成后通过跨线程消息队列把结果送回桌宠 WebView。
//!
//! 返回 JSON：`{ok, text, reason, error}`；`reason` 是稳定英文短词（页面翻成人话）：
//! `ok` / `no-speech` / `canceled` / `microphone-unavailable` /
//! `language-not-supported` / `failed` / `unsupported`。
//!
//! 架构解耦切片 D1：本文件原在 `lunac-core/src/pet_asr.rs`，整体搬进 `lunac-pet`
//! 子 crate（代码与单测逐行不变，未依赖任何宿主模块）。宿主侧保留
//! `crate::pet_asr` 同名转发模块，`recognize_json()` 调用路径不变。

/// 识别一次（阻塞当前线程，最长几秒）。**不要在 UI 线程直接调**。
pub fn recognize_json() -> String {
    #[cfg(windows)]
    {
        imp::recognize_json()
    }
    #[cfg(not(windows))]
    {
        serde_json::json!({
            "ok": false,
            "reason": "unsupported",
            "error": "语音输入目前只支持 Windows",
        })
        .to_string()
    }
}

#[cfg(windows)]
mod imp {
    use serde_json::json;
    use windows::Media::SpeechRecognition::{
        SpeechRecognitionResultStatus, SpeechRecognizer,
    };
    use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};

    pub fn recognize_json() -> String {
        // WinRT 激活要求调用线程初始化 COM 套间；这个函数跑在专用后台线程里，
        // 用 MTA 最省事，结束时成对 RoUninitialize。
        let initialized = unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok();
        let result = run();
        if initialized {
            unsafe { RoUninitialize() };
        }
        result
    }

    fn run() -> String {
        let recognizer = match SpeechRecognizer::new() {
            Ok(value) => value,
            Err(e) => {
                // 0x80070005 = E_ACCESSDENIED：通常是 Windows 隐私设置关了麦克风；
                // 其余常见原因是系统没装语音识别语言包。
                let reason = if e.code().0 as u32 == 0x8007_0005 {
                    "microphone-unavailable"
                } else {
                    "language-not-supported"
                };
                return json!({
                    "ok": false,
                    "reason": reason,
                    "error": format!("系统语音识别不可用：{e}"),
                })
                .to_string();
            }
        };
        // 默认听写语法：没有显式 constraint 时 Windows 使用自由文本 dictation。
        match recognizer.CompileConstraintsAsync() {
            Ok(operation) => match operation.get() {
                Ok(compiled) => {
                    if let Ok(status) = compiled.Status() {
                        if status != SpeechRecognitionResultStatus::Success {
                            return map_status(status, "");
                        }
                    }
                }
                Err(e) => {
                    return json!({
                        "ok": false,
                        "reason": "failed",
                        "error": format!("编译语音约束失败：{e}"),
                    })
                    .to_string()
                }
            },
            Err(e) => {
                return json!({
                    "ok": false,
                    "reason": "failed",
                    "error": format!("启动语音识别失败：{e}"),
                })
                .to_string()
            }
        }
        let operation = match recognizer.RecognizeAsync() {
            Ok(value) => value,
            Err(e) => {
                return json!({
                    "ok": false,
                    "reason": "failed",
                    "error": format!("语音识别失败：{e}"),
                })
                .to_string()
            }
        };
        let result = match operation.get() {
            Ok(value) => value,
            Err(e) => {
                return json!({
                    "ok": false,
                    "reason": "failed",
                    "error": format!("等待识别结果失败：{e}"),
                })
                .to_string()
            }
        };
        let status = result
            .Status()
            .unwrap_or(SpeechRecognitionResultStatus::Unknown);
        if status != SpeechRecognitionResultStatus::Success {
            return map_status(status, "");
        }
        let text = result
            .Text()
            .map(|value| value.to_string())
            .unwrap_or_default();
        if text.trim().is_empty() {
            return json!({
                "ok": false,
                "reason": "no-speech",
                "error": "没有识别到文字",
            })
            .to_string();
        }
        json!({ "ok": true, "text": text, "reason": "ok", "error": "" }).to_string()
    }

    pub(super) fn map_status(status: SpeechRecognitionResultStatus, detail: &str) -> String {
        let reason = if status == SpeechRecognitionResultStatus::UserCanceled {
            "canceled"
        } else if status == SpeechRecognitionResultStatus::MicrophoneUnavailable {
            "microphone-unavailable"
        } else if status == SpeechRecognitionResultStatus::TopicLanguageNotSupported
            || status == SpeechRecognitionResultStatus::GrammarLanguageMismatch
        {
            "language-not-supported"
        } else if status == SpeechRecognitionResultStatus::TimeoutExceeded
            || status == SpeechRecognitionResultStatus::PauseLimitExceeded
            || status == SpeechRecognitionResultStatus::AudioQualityFailure
            || status == SpeechRecognitionResultStatus::Unknown
        {
            "no-speech"
        } else {
            "failed"
        };
        json!({ "ok": false, "reason": reason, "error": detail }).to_string()
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::imp::map_status;
    use serde_json::Value;
    use windows::Media::SpeechRecognition::SpeechRecognitionResultStatus as Status;

    fn reason(status: Status) -> String {
        let parsed: Value = serde_json::from_str(&map_status(status, "")).unwrap();
        parsed["reason"].as_str().unwrap_or("").to_string()
    }

    #[test]
    fn recognition_status_maps_to_the_ui_reasons() {
        assert_eq!(reason(Status::UserCanceled), "canceled");
        assert_eq!(reason(Status::MicrophoneUnavailable), "microphone-unavailable");
        assert_eq!(
            reason(Status::TopicLanguageNotSupported),
            "language-not-supported"
        );
        assert_eq!(
            reason(Status::GrammarLanguageMismatch),
            "language-not-supported"
        );
        assert_eq!(reason(Status::TimeoutExceeded), "no-speech");
        assert_eq!(reason(Status::PauseLimitExceeded), "no-speech");
        assert_eq!(reason(Status::AudioQualityFailure), "no-speech");
        assert_eq!(reason(Status::Unknown), "no-speech");
        assert_eq!(reason(Status::NetworkFailure), "failed");
    }
}
