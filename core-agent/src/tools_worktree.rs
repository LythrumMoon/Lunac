// core-agent/src/tools_worktree.rs
// Batch 9（纯机械拆出，零行为变更）：EnterWorktree / ExitWorktree / SetWorkspace
// ＋ 文本与二进制判别（is_binary / TextEncoding / detect_text_encoding / decode_utf16）。
//
// 原样从 tools.rs 搬来，逻辑与错误文案一字未改；对外可见性由 tools.rs 的
// pub(crate) use 原样保底。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

use crate::tools::{
    effective_cwd, in_deny_read_dirs, resolve, strip_verbatim, Ctx, MAX_ENTRIES, MAX_DEPTH,
    SKIP_DIRS,
};
use crate::tools_repomap::worktree_root;
// ── EnterWorktree / ExitWorktree（A13，2026-10-11）──────────────────
//
// 「有效工作目录」的覆盖层见 `Ctx::worktree` / `effective_cwd`。这两个工具只做两件事：
// 建 worktree 并置覆盖、清覆盖。**保守边界**：绝不 `--force`、绝不删用户的 worktree /
// 分支（`ExitWorktree` 只切回、不动磁盘）。

/// 在 `dir` 下跑一次 git：成功返回 stdout（trim），失败返回 stderr（trim）。
///
/// CMD-028 P1-28：**清掉 git 的继承式环境变量**后才跑。`GIT_DIR` / `GIT_WORK_TREE` /
/// `GIT_INDEX_FILE` 是 git 透传给子进程的，父进程里若有一个（用户从自己的 hook 里启动
/// 过 agent、或者某个 shell 集成留下的），这里所有 `git` 调用都会指向**另一个仓库** ——
/// `EnterWorktree` 会在错的仓里建 worktree，`ExitWorktree` 会在错的仓里 checkout。
/// 症状是「凭空多出一个工作区 / 分支莫名其妙变了」，而日志里一切正常。
pub(crate) fn run_git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.args(args).current_dir(dir).stdin(Stdio::null());
    for k in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_COMMON_DIR",
        "GIT_NAMESPACE",
        "GIT_PREFIX",
    ] {
        cmd.env_remove(k);
    }
    // 明确的 `--git-dir` / `--work-tree` 反过来也要防：从环境里删掉之后再把工作目录钉死，
    // 让「跑哪个仓」只由 `dir` 决定。
    //
    // ⚠️ **不要**设 `GIT_CEILING_DIRECTORIES=dir`：ceiling 是「向上搜索到此为止」的边界，
    // 而 git 是在 `dir` **之上**找仓库，把它设成 `dir` 正好把 `dir` 自己的 `.git` 也挡在
    // 外面（实测：`rev-parse --show-toplevel` 返回空、退出码非零）。真正的隔离靠上面
    // 那几个 `env_remove`；`dir` 本身由 `current_dir` 钉死。
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW —— 同 Cmd / PowerShell，GUI 下不闪黑框
    }
    let child = cmd
        .spawn()
        .map_err(|e| format!("failed to run git (is it installed?): {e}"))?;
    // CMD-028 P1-26：`git` 会派生子进程（`git-remote-https`、编辑器、credential helper）。
    // 默认武装 ⇒ 走得早也不漏；正常收尾时 `disarm()`。
    let mut tree = crate::process_tree::ProcessTree::attach(&child);
    let out = child
        .wait_with_output()
        .map_err(|e| format!("failed to run git: {e}"))?;
    if out.status.success() {
        tree.disarm();
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        tree.disarm();
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() {
            format!("git {} failed", args.first().copied().unwrap_or(""))
        } else {
            err
        })
    }
}

/// worktree / 分支名的合法字符（同时挡住路径穿越与非法 git ref 名）。
fn valid_worktree_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains("..")
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/' | '.'))
}

/// worktree 目录名 = `<仓库目录名>-<name>`（2026-10-11）。
///
/// **为什么要仓库前缀**：worktree 统一落在数据根的共享目录 `<exe 根>\temp\worktrees\` 下，
/// 若目录名只用 `<name>`，**两个不同仓库用同一个名字就会撞名**（第二次 `git worktree add`
/// 会因目标目录已存在而被拒）。用**仓库根的目录名**前缀即可区分「哪个仓库 + 哪个名字」。
/// 分支名仍是 `<name>`（分支是每仓库独立的 ref，不会跨仓库撞名；同一仓库内同名再进仍按
/// 「目录已存在 ⇒ 转达 git 原文、不 `--force`」处理）。
///
/// `repo` 取仓库根路径（`git rev-parse --show-toplevel`）的末段；取不到时回退 `repo`。
pub(crate) fn worktree_dir_name(repo: &str, name: &str) -> String {
    let r = Path::new(repo)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("repo");
    format!("{r}-{name}")
}

/// `EnterWorktree`（A13，2026-10-11；落点 2026-10-11 改到数据根）：为当前仓库建一个 git
/// worktree，并把**有效工作目录**切过去（见 `Ctx::worktree` / `effective_cwd`）。
///
/// 落点 = `<exe 根>\temp\worktrees\<仓库目录名>-<name>`（见 [`worktree_root`] /
/// [`worktree_dir_name`]）—— **在用户仓库之外**，避免在仓库里显出未跟踪目录；该根目录由
/// main.rs 并进 `add_dirs` 放行（否则工作区锁会拒 worktree 内的写）。
/// 分支 = `git worktree add -b <name> <dir>` 新建。失败一律**状态不变**：
///   · 已在 worktree 里 ⇒ 报错要求先 `ExitWorktree`（可重入 / 幂等）；
///   · 非 git 仓库 / 找不到仓库根 ⇒ 报错；
///   · 目标目录已存在 / 分支已存在 ⇒ 转达 git 原文，**不 `--force`**。
///
/// 可观测：成功后写 INFO 日志，并把新 cwd 放进返回文本让模型知道相对路径从此落在哪
///（系统提示词**不重建** —— 规则 18 前缀不变量）。
pub(crate) fn enter_worktree(ctx: &Ctx, input: &Value) -> Result<String, String> {
    let name = input.get("name").and_then(Value::as_str).unwrap_or("").trim();
    if !valid_worktree_name(name) {
        return Err(
            "EnterWorktree needs a \"name\" of ASCII letters, digits, '-', '_', '/' or '.' \
             (and no '..')."
                .into(),
        );
    }
    // 已在某个 worktree 里 ⇒ 明确报错（可重入：不重复建、不乱改状态）。
    if let Ok(g) = ctx.worktree.lock() {
        if let Some(cur) = g.as_ref() {
            return Err(format!(
                "Already inside a worktree at {} — call ExitWorktree before entering another.",
                cur.display()
            ));
        }
    }
    // 必须是 git 仓库（`rev-parse --show-toplevel` 在非仓库里失败）。
    let base = effective_cwd(ctx);
    let toplevel = run_git(&base, &["rev-parse", "--show-toplevel"]).map_err(|e| {
        format!(
            "Not a git repository (or git is unavailable) at {}: {e}",
            base.display()
        )
    })?;
    if toplevel.is_empty() {
        return Err(format!("Not a git repository at {}.", base.display()));
    }
    let dir = worktree_root().join(worktree_dir_name(&toplevel, name));
    if dir.exists() {
        return Err(format!(
            "Worktree path already exists: {} — remove it or pick another name.",
            dir.display()
        ));
    }
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let dir_s = dir.to_string_lossy().to_string();
    run_git(&base, &["worktree", "add", "-b", name, &dir_s])
        .map_err(|e| format!("git worktree add failed: {e}"))?;
    if let Ok(mut g) = ctx.worktree.lock() {
        *g = Some(dir.clone());
    }
    crate::log::info(format!(
        "EnterWorktree：有效工作目录切到 {}（新分支 {}，仓库根 {}）",
        dir.display(),
        name,
        toplevel
    ));
    Ok(format!(
        "Entered a git worktree. Your effective working directory is now:\n{}\n\
         (new branch \"{}\"; repo root {}). The worktree lives under the app's data root, \
         outside your workspace — so it does not show up as an untracked directory in the repo. \
         Relative paths and shell commands now resolve inside this worktree; absolute paths are \
         unchanged and the original workspace stays readable. Call ExitWorktree to go back to {}. \
         Nothing is forced or deleted — the worktree and its branch are left on disk; remove it \
         later with `git worktree remove <path>` if you no longer need it.",
        dir.display(),
        name,
        toplevel,
        base.display()
    ))
}

/// `ExitWorktree`（A13，2026-10-11）：离开 `EnterWorktree` 建的 worktree，把**有效工作目录**
/// 切回原来的工作区根。**保守**：不删 worktree、不删分支（留给用户 `git worktree remove`）；
/// 未进入就调用 ⇒ 清晰报错，状态不变。
pub(crate) fn exit_worktree(ctx: &Ctx) -> Result<String, String> {
    let cur = match ctx.worktree.lock() {
        Ok(g) => g.clone(),
        Err(_) => None,
    };
    let Some(cur) = cur else {
        return Err("Not currently inside a worktree — nothing to exit.".into());
    };
    if let Ok(mut g) = ctx.worktree.lock() {
        *g = None;
    }
    let back = effective_cwd(ctx);
    crate::log::info(format!(
        "ExitWorktree：有效工作目录回到 {}（worktree {} 保留在磁盘，未删除）",
        back.display(),
        cur.display()
    ));
    Ok(format!(
        "Left the worktree. Your effective working directory is back to:\n{}\n\
         The worktree at {} and its branch were LEFT ON DISK (nothing deleted). Remove it later \
         with `git worktree remove <path>` when you no longer need it.",
        back.display(),
        cur.display()
    ))
}

/// `SetWorkspace`（2026-12-01）：切换**会话级**工作区。
///
/// 这是模型唯一能改「自己工作区根」的入口，且每次都要用户审批（`needs_approval`）。
/// 切换后 `effective_cwd` / `guard` / shell / Glob / Grep 全部跟着走；预览窗由宿主收到
/// `system/workspace_changed` 后写入 `chat_settings`，下一拍轮询就会显示新项目（只读）。
///
/// 限制：
///   · 必须在 worktree 外（worktree 的优先级更高，切了也看不出效果）；
///   · 目标必须是**已存在的目录**（不替用户创建）；
///   · 不做任何文件移动 / 复制 / 删除。
/// `SetWorkspace` 的落点黑名单（CMD-064）：盘符根、应用数据目录、读禁目录。
///
/// 切换工作区会改变**后续所有写入**的边界：审批卡只让用户看「切到哪个目录」，
/// 切完之后真正的 `Write` / `Edit` 发生在别处。所以模型绝不能把它切到整盘根
///（`C:\` / `D:\`）或放凭据 / 插件的目录 —— 那等于把审批真正保护的对象挪走。
fn workspace_target_blocked(real: &Path, deny_read_dirs: &[PathBuf]) -> Option<String> {
    // 盘符根 / UNC 根：`D:\` 的 parent 是 None；这类落点等于「整盘可写」。
    if real.parent().is_none() {
        return Some(format!(
            "Refusing to switch the workspace to a drive root ({}). \
             Pick a specific project folder instead.",
            real.display()
        ));
    }
    // 应用自己的数据根：`config\`（含 API Key）、`Modules\`（旧插件）、`plugins\`、
    // `plugin-data\`（插件 KV）。任一组件命中即拒（大小写不敏感，与 NTFS 同口径）。
    const RESERVED: [&str; 4] = ["config", "modules", "plugins", "plugin-data"];
    for component in real.components() {
        let std::path::Component::Normal(name) = component else {
            continue;
        };
        let name = name.to_string_lossy();
        if RESERVED.iter().any(|r| name.eq_ignore_ascii_case(r)) {
            return Some(format!(
                "Refusing to switch the workspace into a reserved application directory ({}). \
                 Pick a normal project folder instead.",
                real.display()
            ));
        }
    }
    // 读禁目录（`LUNAC_DENY_READ_DIRS`，如桌宠模型目录）：切进去 = 让后续读绕过同一道闸。
    if let Some(root) = in_deny_read_dirs(deny_read_dirs, real) {
        return Some(format!(
            "Refusing to switch the workspace into a read-blocked directory ({}).",
            root.display()
        ));
    }
    None
}

pub(crate) fn set_workspace(ctx: &Ctx, input: &Value) -> Result<String, String> {
    if let Some(cur) = ctx.worktree.lock().ok().and_then(|g| g.clone()) {
        return Err(format!(
            "You are inside a git worktree at {} — call ExitWorktree before switching the workspace.",
            cur.display()
        ));
    }
    let raw = input
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if raw.is_empty() {
        return Err("SetWorkspace needs a non-empty \"path\".".into());
    }
    let candidate = resolve(ctx, raw);
    let real = candidate.canonicalize().map_err(|e| {
        format!(
            "Workspace path does not exist or cannot be resolved ({}): {e}",
            candidate.display()
        )
    })?;
    let real = strip_verbatim(&real);
    if !real.is_dir() {
        return Err(format!("Not a directory: {}", real.display()));
    }
    let current = effective_cwd(ctx);
    let current_real = strip_verbatim(
        &current.canonicalize().unwrap_or_else(|_| current.clone()),
    );
    if real == current_real {
        return Err(format!("Already working in {}.", real.display()));
    }
    if let Some(reason) = workspace_target_blocked(&real, &ctx.deny_read_dirs) {
        return Err(reason);
    }
    if let Ok(mut g) = ctx.workspace.lock() {
        *g = Some(real.clone());
    }
    crate::log::info(format!(
        "SetWorkspace：工作区从 {} 切到 {}（用户已批准）",
        current.display(),
        real.display()
    ));
    Ok(format!(
        "Workspace switched to:\n{}\n\
         The user approved this change. Relative paths, shell commands and Glob/Grep default \
         roots now resolve inside this folder, and the Lunac preview workspace follows it \
         (editable, with diff and terminal). Nothing was moved, copied or deleted. Call \
         SetWorkspace again to switch elsewhere.",
        real.display()
    ))
}

/// 递归收集文本文件（跳过 `SKIP_DIRS`、跳过 `deny` 命中的子树、深度与数量封顶）。
///
/// CMD-028 P0-7：`deny` 在**下沉之前**判 —— 原先是「扫完再过滤」，于是 deny 目录里的
/// **文件名与目录结构**仍然进了 `dirs` / 中间结果，而且一棵巨大的 deny 子树会先把
/// `MAX_ENTRIES * 5` 的名额吃光，导致合法目录里的文件一个都扫不到（这既是安全问题，
/// 也是「Grep 对某些项目永远没结果」这个老 bug 的根因）。
///
/// `deny` 为空时行为与旧版一致（零成本）。
pub(crate) fn walk(
    dir: &Path,
    depth: usize,
    out: &mut Vec<PathBuf>,
    dirs: &mut Vec<PathBuf>,
    deny: &[PathBuf],
    pruned_deny: &mut usize,
) {
    if depth > MAX_DEPTH || out.len() >= MAX_ENTRIES * 5 {
        return;
    }
    // 本层就在 deny 里 ⇒ **整棵子树不进去**（不是「进去再丢掉」）
    if in_deny_read_dirs(deny, dir).is_some() {
        *pruned_deny += 1;
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else { return };
    dirs.push(dir.to_path_buf());
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            let name = entry.file_name().to_string_lossy().to_string();
            if SKIP_DIRS.iter().any(|d| name.eq_ignore_ascii_case(d)) {
                continue;
            }
            walk(&path, depth + 1, out, dirs, deny, pruned_deny);
        } else if ft.is_file() {
            out.push(path);
        }
    }
}

/// 文件过滤器：含 `/` 的按相对路径匹配，否则只比对文件名。
///
/// `pattern` 由调用方**预先编译**（CMD-028 P1-28）：原来每个文件都 `glob::Pattern::new`
/// 一次 —— 1 万个文件就是 1 万次编译，是 `Grep --glob` 慢的主因。
pub(crate) fn filter_match(
    pattern: &glob::Pattern,
    filter_has_sep: bool,
    path: &Path,
    base: &Path,
) -> bool {
    if filter_has_sep {
        let rel = path
            .strip_prefix(base)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        pattern.matches(&rel)
    } else {
        match path.file_name() {
            Some(n) => pattern.matches(&n.to_string_lossy()),
            None => false,
        }
    }
}

/// 前 8KB 判定「是不是二进制」。
///
/// CMD-028 P1-28：原来只要 8KB 里出现**一个** NUL 就算二进制 —— 于是
///   · 偏移 9000 以后才有 NUL 的文件被判成文本，`Grep` 会把整段乱码行吐给模型；
///   · UTF-16LE 文本（Windows 上 `Set-Content -Encoding Unicode` 的默认产物）里
///     **每个 ASCII 字符后面都跟着一个 NUL** ⇒ 一律被判成二进制，`Grep` / `Read`
///     在这些文件上永远静默无结果。用户看到的是「文件明明有这个词，工具说没有」。
///
/// 现在的判据（三条，按代价从低到高）：
///   ① 样本更宽（32KB）；
///   ② **先识别 UTF-16**（见 [`detect_text_encoding`]）⇒ 那是文本，不是二进制；
///   ③ 其余的按「不可打印字节占比」判：> 30% 才算二进制。单个 NUL 不再一票否决
///      （真实二进制里绝不会只有零星几个）。
pub(crate) fn is_binary(bytes: &[u8]) -> bool {
    const SAMPLE: usize = 32 * 1024;
    let s = &bytes[..bytes.len().min(SAMPLE)];
    if s.is_empty() {
        return false;
    }
    if detect_text_encoding(s) != TextEncoding::Utf8 {
        return false; // ② UTF-16（带 BOM 或结构上像）⇒ 文本
    }
    // ③ 不可打印占比（NUL / 控制字符，排除 \t \n \r 与 ESC）
    let bad = s
        .iter()
        .filter(|&&b| (b < 0x09 || (b > 0x0d && b < 0x20)) || b == 0x7f)
        .count();
    bad * 100 > s.len() * 30
}

/// 文本编码的最小判别（只分「UTF-8 系」与两种 UTF-16）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextEncoding {
    /// UTF-8 / ASCII / GBK 等单字节或变长编码：都按 lossy UTF-8 读（GBK 会变替换符，
    /// 这是既有行为，不改）。
    Utf8,
    Utf16Le,
    Utf16Be,
}

/// 判别 UTF-16：① BOM；② 结构（一半字节是 NUL 且集中在固定的奇/偶位）。
///
/// ② 是必要的：Windows 上大量 UTF-16 文件**没有** BOM（`Out-File` 默认就带，
/// 但 `[IO.File]::WriteAllText` 不带），而它们的形态极其好认 —— 拉丁字符的高字节是 0。
/// 门槛设成「样本里 >= 8 个双字节单元且 NUL 占 90% 以上」，中文 UTF-16 文件不满足
/// （中文字节基本没有 0），但那类文件通常有 BOM；没有 BOM 的中文 UTF-16 会落到
/// `Utf8` 分支并显示为乱码 —— 如实保留这个边界，不当成「已支持」。
pub(crate) fn detect_text_encoding(bytes: &[u8]) -> TextEncoding {
    const SAMPLE: usize = 32 * 1024;
    let s = &bytes[..bytes.len().min(SAMPLE)];
    if s.starts_with(&[0xFF, 0xFE]) {
        return TextEncoding::Utf16Le;
    }
    if s.starts_with(&[0xFE, 0xFF]) {
        return TextEncoding::Utf16Be;
    }
    let total = s.len() / 2;
    if total < 8 {
        return TextEncoding::Utf8;
    }
    let odd_nuls = s.iter().skip(1).step_by(2).filter(|&&b| b == 0).count();
    let even_nuls = s.iter().step_by(2).filter(|&&b| b == 0).count();
    // 「一半位置是 NUL」还不够 —— 全 NUL 的二进制文件也满足它（两边都是 100%）。
    // UTF-16 文本的特征是**一个字节位几乎全是 NUL，另一位几乎都不是**。
    if odd_nuls * 100 >= total * 90 && even_nuls * 100 <= total * 10 {
        TextEncoding::Utf16Le
    } else if even_nuls * 100 >= total * 90 && odd_nuls * 100 <= total * 10 {
        TextEncoding::Utf16Be
    } else {
        TextEncoding::Utf8
    }
}

/// UTF-16 → `String`（坏码点用替换符，绝不 panic）。BOM 一并吃掉。
pub(crate) fn decode_utf16(bytes: &[u8], big_endian: bool) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| {
            if big_endian {
                u16::from_be_bytes([c[0], c[1]])
            } else {
                u16::from_le_bytes([c[0], c[1]])
            }
        })
        .collect();
    let start = usize::from(matches!(units.first(), Some(0xFEFF)));
    String::from_utf16_lossy(&units[start..])
}
