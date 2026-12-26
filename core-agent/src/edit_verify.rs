//! 改代码后的验证底线：记录本轮修改过 `.rs` / `.ts` / `.tsx` 后，
//! 必须在最后一次写入之后至少成功跑过一次编译 / 类型检查命令。

pub(crate) const VERIFY_REMINDER: &str =
    "[verify-reminder] 本轮修改过 .rs/.ts/.tsx 代码，但自最后一次写入后还没有成功跑过编译或类型检查；收尾前请运行一次验证命令（如 cargo check / tsc --noEmit）。";

#[derive(Debug, Default)]
pub(crate) struct EditVerifyGate {
    needs_verify: bool,
}

impl EditVerifyGate {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// 记一次成功落盘的写入；只关心 `.rs` / `.ts` / `.tsx`。
    pub(crate) fn note_write(&mut self, raw_path: &str) {
        if is_tracked_source(raw_path) {
            self.needs_verify = true;
        }
    }

    /// 记一次命令结果：成功的编译 / 类型检查才清除待验证状态。
    pub(crate) fn note_command(&mut self, command: &str, succeeded: bool) {
        if succeeded && is_verify_command(command) {
            self.needs_verify = false;
        }
    }

    pub(crate) fn needs_verify(&self) -> bool {
        self.needs_verify
    }

    pub(crate) fn reminder(&self) -> Option<&'static str> {
        self.needs_verify.then_some(VERIFY_REMINDER)
    }

    /// 已发出一次收尾提醒后避免本轮反复纠缠。
    pub(crate) fn mark_reminded(&mut self) {
        self.needs_verify = false;
    }
}

/// 只跟踪任务明确要求的三种源码扩展名（大小写不敏感）。
pub(crate) fn is_tracked_source(path: &str) -> bool {
    let lower = path.trim().trim_matches('"').trim_matches('\'').to_ascii_lowercase();
    lower.ends_with(".rs") || lower.ends_with(".ts") || lower.ends_with(".tsx")
}

/// 编译 / 类型检查类命令（成功才算验证过）。
pub(crate) fn is_verify_command(command: &str) -> bool {
    let lower = command.to_ascii_lowercase();
    const MARKERS: &[&str] = &[
        "cargo check",
        "cargo test",
        "cargo build",
        "cargo clippy",
        "cargo rustc",
        "check-backend-gate",
        "tsc",
        "typecheck",
        "type-check",
        "npm run build",
        "npm run check",
        "pnpm build",
        "pnpm check",
        "yarn build",
        "yarn check",
        "vite build",
        "go build",
        "go test",
    ];
    MARKERS.iter().any(|marker| lower.contains(marker))
}

/// 从 shell 输出里判断命令是否成功（`exit code: 0` / `exit=0`）。
/// 没有退出码信息时退回 `!is_error`。
pub(crate) fn command_succeeded(output: &str, is_error: bool) -> bool {
    if is_error {
        return false;
    }
    if let Some(code) = parse_exit_code(output) {
        return code == 0;
    }
    !is_error
}

fn parse_exit_code(output: &str) -> Option<i32> {
    for line in output.lines().take(8) {
        let trimmed = line.trim();
        if let Some(rest) = trimmed
            .strip_prefix("exit code:")
            .or_else(|| trimmed.strip_prefix("exit code ="))
        {
            if let Ok(code) = rest.trim().parse::<i32>() {
                return Some(code);
            }
        }
        if let Some(pos) = trimmed.find(" exit=") {
            let rest = &trimmed[pos + 6..];
            let digits: String = rest
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '-')
                .collect();
            if let Ok(code) = digits.parse::<i32>() {
                return Some(code);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_verify_tracks_only_rs_ts_tsx_and_successful_verify_after_write() {
        let mut gate = EditVerifyGate::new();
        gate.note_write("src/main.py");
        assert!(!gate.needs_verify());
        gate.note_write("core-agent/src/lib.rs");
        assert!(gate.needs_verify());
        // 失败 / 非校验命令不清除。
        gate.note_command("cargo check --lib", false);
        assert!(gate.needs_verify());
        gate.note_command("git status", true);
        assert!(gate.needs_verify());
        gate.note_command("cargo check --lib", true);
        assert!(!gate.needs_verify());
        // 验证后再次写入 ⇒ 重新待验证。
        gate.note_write("app/src/App.tsx");
        assert!(gate.needs_verify());
        assert!(gate.reminder().is_some());
        gate.mark_reminded();
        assert!(!gate.needs_verify());
    }

    #[test]
    fn edit_verify_detects_exit_code_success() {
        assert!(command_succeeded("exit code: 0\nok", false));
        assert!(!command_succeeded("exit code: 101\nerror", false));
        assert!(!command_succeeded("exit code: 0", true));
        assert!(command_succeeded("[sandbox: token | mode=workspace-write | exit=0]\nok", false));
    }
}
