//! 严格死循环熔断：完全相同工具 + 完全相同参数 + 完全相同报错连续 ≥ 4 次
//! 时只给一句轻提示，绝不反复打断正常探索。

use serde_json::Value;

pub(crate) const LOOP_BREAKER_THRESHOLD: usize = 4;
pub(crate) const LOOP_BREAKER_HINT: &str = "[loop-guard] 同一工具、同一参数与同一报错已连续重复 4 次，请停止重复调用并换一种思路或直接报告卡点。";

#[derive(Debug, Default)]
pub(crate) struct LoopBreaker {
    last_key: Option<String>,
    streak: usize,
    hinted: bool,
}

impl LoopBreaker {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// 观察一轮工具结果；达到阈值时只在首次返回 `true`。
    pub(crate) fn observe_round(
        &mut self,
        calls: &[(String, String, Value)],
        results: &[Value],
    ) -> bool {
        let Some(key) = identical_failure_key(calls, results) else {
            self.last_key = None;
            self.streak = 0;
            self.hinted = false;
            return false;
        };
        if self.last_key.as_deref() == Some(key.as_str()) {
            self.streak += 1;
        } else {
            self.last_key = Some(key);
            self.streak = 1;
            self.hinted = false;
        }
        if self.streak >= LOOP_BREAKER_THRESHOLD && !self.hinted {
            self.hinted = true;
            return true;
        }
        false
    }
}

fn identical_failure_key(
    calls: &[(String, String, Value)],
    results: &[Value],
) -> Option<String> {
    if calls.len() != 1 || results.len() != 1 {
        return None;
    }
    let (_, name, input) = &calls[0];
    let result = &results[0];
    if !result
        .get("is_error")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return None;
    }
    let error = result_text(result)?;
    let error = error.trim();
    if error.is_empty() {
        return None;
    }
    let input_json = serde_json::to_string(input).unwrap_or_default();
    Some(format!("{name}\u{1}{input_json}\u{1}{error}"))
}

fn result_text(result: &Value) -> Option<String> {
    match result.get("content")? {
        Value::String(s) => Some(s.clone()),
        Value::Array(parts) => {
            let joined = parts
                .iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n");
            (!joined.is_empty()).then_some(joined)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(name: &str, input: Value) -> (String, String, Value) {
        ("id".to_string(), name.to_string(), input)
    }

    fn error_result(text: &str) -> Value {
        json!({ "type": "tool_result", "tool_use_id": "id", "is_error": true, "content": text })
    }

    #[test]
    fn loop_breaker_fires_only_at_four_identical_failures_once() {
        let mut breaker = LoopBreaker::new();
        let calls = vec![call("Cmd", json!({ "command": "cargo check" }))];
        let results = vec![error_result("error: boom")];
        for _ in 0..3 {
            assert!(!breaker.observe_round(&calls, &results));
        }
        assert!(breaker.observe_round(&calls, &results), "第 4 次才提示");
        assert!(!breaker.observe_round(&calls, &results), "同一轮次不重复刷屏");
    }

    #[test]
    fn loop_breaker_resets_on_changed_args_error_or_success() {
        let mut breaker = LoopBreaker::new();
        let calls = vec![call("Cmd", json!({ "command": "cargo check" }))];
        let err = vec![error_result("error: boom")];
        for _ in 0..3 {
            breaker.observe_round(&calls, &err);
        }
        // 参数变了 ⇒ 从头计数。
        let other = vec![call("Cmd", json!({ "command": "cargo check -j 1" }))];
        assert!(!breaker.observe_round(&other, &err));
        for _ in 0..2 {
            assert!(!breaker.observe_round(&other, &err));
        }
        // 报错变了 ⇒ 清空。
        assert!(!breaker.observe_round(&other, &[error_result("error: other")]));
        // 成功 ⇒ 清空。
        let ok = vec![json!({ "type": "tool_result", "content": "ok" })];
        assert!(!breaker.observe_round(&other, &ok));
        for _ in 0..3 {
            assert!(!breaker.observe_round(&other, &err));
        }
        assert!(breaker.observe_round(&other, &err));
    }
}
