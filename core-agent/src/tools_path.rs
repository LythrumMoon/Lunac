// core-agent/src/tools_path.rs
// Batch 11 (from tools.rs, pure mechanical move, zero behavior change): path resolution /
// out-of-workspace guard + subdir-memory touch predicate + deny-read dirs + lsp root.
//
// Every line below is moved verbatim from tools.rs; logic / error text / embedded tests unchanged.
// tools.rs re-exports so all callers stay untouched.

use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use crate::tools::{write_blocked, Ctx, SKIP_DIRS};

// ── 路径解析与越界拦截 ───────────────────────────────────────────

pub(crate) fn str_arg(input: &Value, key: &str) -> Result<String, String> {
    input
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| format!("missing required parameter \"{key}\""))
}

/// 词法规范化（不要求路径存在，故不能用 canonicalize）：
/// 去掉 `.` 与 `..`，避免 `..\..\` 绕过工作区前缀判断。
pub(crate) fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub(crate) fn resolve(ctx: &Ctx, raw: &str) -> PathBuf {
    let p = Path::new(raw);
    if p.is_absolute() {
        normalize(p)
    } else {
        normalize(&effective_cwd(ctx).join(p))
    }
}

/// 当前**有效工作目录**：进了 worktree 就是它，否则就是进程工作区根 `cwd`（见 `Ctx::worktree`）。
///
/// 只用于「相对路径解析 / shell 工作目录 / 默认遍历根」这三类**寻址**用途；
/// **不用于** [`guard`] —— 边界恒为 `cwd` + `add_dirs`。worktree 落在数据根
/// （`<exe 根>\temp\worktrees`，见 [`worktree_root`]），那**不在 `cwd` 之内**，
/// 由启动时并进的 `add_dirs` 放行（与 `output_dir` / `image_dir` 同法）；
/// 原始工作区里的文件也照旧可达。
/// 有效工作目录（相对路径解析 / shell 落点）：worktree 覆盖 > 会话工作区覆盖 > 进程 cwd。
pub(crate) fn effective_cwd(ctx: &Ctx) -> PathBuf {
    if let Some(dir) = ctx.worktree.lock().ok().and_then(|g| g.clone()) {
        return dir;
    }
    if let Some(dir) = ctx.workspace.lock().ok().and_then(|g| g.clone()) {
        return dir;
    }
    ctx.cwd.clone()
}

// ── 子目录记忆懒加载的「触达判据」（2026-10-12，§待办 3-1a 子目录级）──────
//
// 背景：agent **没有**「此刻在动哪个目录」的状态（工具只收到显式路径），而子目录记忆
// 只能**懒加载**（碰到才注、且只进可变层，绝不动固定前缀 —— 见 main.rs）。所以判据收在
// 「一次工具调用**显式带**的路径 → 它所属的目录」这一处，纯函数、可判定、可单测。

/// 审批回包里指示「本次会话允许该目录」的控制字段。
pub(crate) const SESSION_OUTSIDE_GRANT_FIELD: &str = "sessionAllowOutsideWorkspace";

/// 从审批回传的 `updatedInput` 里消费「本次会话允许该目录」标记。
/// 返回 true 时调用方应把原输入（或剩余输入）继续交给工具执行。
pub(crate) fn consume_session_outside_grant(input: &mut Value) -> bool {
    let Some(obj) = input.as_object_mut() else {
        return false;
    };
    let mut granted = false;
    for key in [
        SESSION_OUTSIDE_GRANT_FIELD,
        "session_allow_outside_workspace",
        "allowOutsideWorkspaceForSession",
    ] {
        if let Some(v) = obj.remove(key) {
            if v.as_bool() == Some(true) || v.as_str().map(|s| !s.trim().is_empty()).unwrap_or(false) {
                granted = true;
            }
        }
    }
    granted
}

fn session_allowed_roots_snapshot(ctx: &Ctx) -> Vec<PathBuf> {
    ctx.session_allowed_roots
        .lock()
        .map(|roots| roots.clone())
        .unwrap_or_default()
}

/// 路径是否落在会话级外部目录白名单内（复用 `path_is_within`）。
pub(crate) fn path_in_session_allowed_roots(ctx: &Ctx, path: &Path) -> bool {
    session_allowed_roots_snapshot(ctx)
        .iter()
        .any(|root| path_is_within(path, root))
}

/// 把一个外部目录根加入本会话白名单（去重；调用方负责不把敏感硬红线传进来）。
pub(crate) fn grant_session_allowed_root(ctx: &Ctx, root: &Path) {
    let lexical = normalize(&strip_verbatim(root));
    let canonical = canonical_prefix(&lexical).unwrap_or(lexical);
    if let Ok(mut roots) = ctx.session_allowed_roots.lock() {
        if !roots.iter().any(|existing| path_is_within(&canonical, existing)) {
            roots.push(canonical);
        }
    }
}

fn grant_root_for_path(path: &Path, kind: Option<PathKind>) -> PathBuf {
    match kind {
        Some(PathKind::Dir) => path.to_path_buf(),
        Some(PathKind::File) => path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| path.to_path_buf()),
        None => {
            if path.is_dir() {
                path.to_path_buf()
            } else {
                path.parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| path.to_path_buf())
            }
        }
    }
}

fn session_grant_targets_for_call(ctx: &Ctx, name: &str, input: &Value) -> Vec<PathBuf> {
    let mut targets: Vec<PathBuf> = Vec::new();
    match name {
        "Cmd" | "PowerShell" | "SandboxExec" => {
            if let Some(command) = input.get("command").and_then(Value::as_str) {
                for path in r4_context(ctx).command_paths(command) {
                    targets.push(grant_root_for_path(&path, None));
                }
            }
            if let Some(raw) = input.get("cwd").and_then(Value::as_str) {
                let raw = raw.trim();
                if !raw.is_empty() {
                    let path = resolve(ctx, raw);
                    targets.push(grant_root_for_path(&path, Some(PathKind::Dir)));
                }
            }
        }
        _ => {
            let key = match name {
                "Read" | "Write" | "Edit" | "SendUserFile" | "LSP" => Some("file_path"),
                "NotebookEdit" => Some("notebook_path"),
                "CodeOutline" | "ReadSymbol" | "Glob" | "Grep" | "ListDir" | "RepoMap" => {
                    Some("path")
                }
                "FindSymbol" => Some("scope"),
                _ => path_arg_key(name),
            };
            if let Some(key) = key {
                if let Some(raw) = input.get(key).and_then(Value::as_str) {
                    let raw = raw.trim();
                    if !raw.is_empty() {
                        let path = resolve(ctx, raw);
                        let kind = match name {
                            "Read" | "Write" | "Edit" | "SendUserFile" | "LSP"
                            | "NotebookEdit" | "CodeOutline" | "ReadSymbol" => Some(PathKind::File),
                            "Glob" | "Grep" | "FindSymbol" | "ListDir" | "RepoMap" => {
                                Some(PathKind::Dir)
                            }
                            _ => path_arg_kind(name),
                        };
                        targets.push(grant_root_for_path(&path, kind));
                    }
                }
            }
        }
    }
    targets
}

/// 根据被批准的工具调用，推导并记录「本次会话允许该目录」的目标根目录。
pub(crate) fn grant_session_outside_for_call(ctx: &Ctx, name: &str, input: &Value) {
    for target in session_grant_targets_for_call(ctx, name, input) {
        if sensitive_hard_redline(&target).is_none() {
            grant_session_allowed_root(ctx, &target);
        }
    }
}

/// 该调用是否已被会话级外部目录白名单完全覆盖（用于跳过重复审批卡）。
pub(crate) fn session_grant_covers_call(ctx: &Ctx, name: &str, input: &Value) -> bool {
    let roots = session_allowed_roots_snapshot(ctx);
    if roots.is_empty() {
        return false;
    }
    let targets = session_grant_targets_for_call(ctx, name, input);
    !targets.is_empty()
        && targets.iter().all(|target| {
            sensitive_hard_redline(target).is_none()
                && roots.iter().any(|grant| path_is_within(target, grant))
        })
}

/// 一次「文件类」工具调用的路径参数语义：`File` = 值指向文件（取父目录）；`Dir` = 值本身是目录。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathKind {
    File,
    Dir,
}

/// 子目录记忆的**深度上限**（触碰目录相对 cwd 的层数）。防御异常深的路径；正常项目远到不了。
pub const MAX_SUBDIR_MEMORY_DEPTH: usize = 8;

/// 工具名 → 其路径参数的语义（`None` = 这次调用**不指向任何目录**，即不算「触碰」）。
///
/// **触发判据（可判定、可解释，写进文档）**：只认**显式路径参数**的这几件 ——
///   · `Read` / `Write` / `Edit` / `SendUserFile`：`file_path`（文件 ⇒ 取父目录）；
///   · `NotebookEdit`：`notebook_path`（文件 ⇒ 取父目录）；
///   · `Glob` / `Grep`：`path`（根目录，缺省 = 工作目录 ⇒ 等于 cwd、自然不合格）。
/// **刻意不解析 `Cmd` / `PowerShell` 的命令行**（`cd` 藏在字符串里、无法可靠判定），
/// 故 shell 一律不改「当前触达目录」——它是可判定性与安全性的取舍，写进 docs/todo.md §3-1a。
pub fn path_arg_kind(name: &str) -> Option<PathKind> {
    match name {
        "Read" | "Write" | "Edit" | "NotebookEdit" | "SendUserFile" => Some(PathKind::File),
        // M2 代码符号工具：Outline / ReadSymbol 指向一个文件；FindSymbol 的 scope 是目录。
        "CodeOutline" | "ReadSymbol" => Some(PathKind::File),
        "Glob" | "Grep" | "FindSymbol" => Some(PathKind::Dir),
        _ => None,
    }
}

/// 该工具调用里路径参数的键名（与 `path_arg_kind` 同源，一一对应）。
pub fn path_arg_key(name: &str) -> Option<&'static str> {
    match name {
        "Read" | "Write" | "Edit" | "SendUserFile" => Some("file_path"),
        "NotebookEdit" => Some("notebook_path"),
        "CodeOutline" | "ReadSymbol" => Some("path"),
        "Glob" | "Grep" => Some("path"),
        "FindSymbol" => Some("scope"),
        _ => None,
    }
}

/// 一次工具调用「被触碰的目录」的**绝对路径**（`None` = 不指向目录 / 无路径参数 / 空路径）。
/// 文件类取父目录、目录类取自身；相对路径按 `cwd` 解析（与工作区根同源，不含 worktree 覆盖 ——
/// 见 `eligible_subdir` 里「边界恒为 cwd」的说明）。
pub fn touched_dir(cwd: &Path, name: &str, input: &Value) -> Option<PathBuf> {
    let key = path_arg_key(name)?;
    let raw = input.get(key)?.as_str()?.trim();
    if raw.is_empty() {
        return None;
    }
    let p = Path::new(raw);
    let p = if p.is_absolute() {
        normalize(p)
    } else {
        normalize(&cwd.join(p))
    };
    match path_arg_kind(name)? {
        PathKind::File => p.parent().map(Path::to_path_buf),
        PathKind::Dir => Some(p),
    }
}

/// 触碰到的目录是不是一个**够格的「子目录」**（可注入真值的纯判据，便于单测）。
///
/// 三条同时成立才算：
///   ① 在 `cwd` **之内**且**不等于** `cwd`（严格更深）—— 向上那一层（cwd 及父级）由固定前缀负责；
///   ② 相对 `cwd` 的**任一层目录名**都不在忽略名单 `SKIP_DIRS` 里（`.git` / `node_modules` /
///      `target` … ⇒ 连它们的子目录也一并跳过，不只看最后一段）；
///   ③ 层数 ≤ `MAX_SUBDIR_MEMORY_DEPTH`。
pub fn eligible_subdir(cwd: &Path, dir: &Path) -> bool {
    let Ok(rel) = dir.strip_prefix(cwd) else {
        return false;
    };
    if rel.as_os_str().is_empty() {
        return false; // 就是 cwd 本身
    }
    let comps: Vec<Component> = rel.components().collect();
    if comps.len() > MAX_SUBDIR_MEMORY_DEPTH {
        return false;
    }
    !comps.iter().any(|c| match c {
        Component::Normal(n) => n
            .to_str()
            .map(|s| SKIP_DIRS.iter().any(|d| s.eq_ignore_ascii_case(d)))
            .unwrap_or(false),
        _ => false,
    })
}

/// 工作区锁生效时，路径必须落在 cwd 或 `--add-dir` 之内。
///
/// CMD-028 P0-6：判据改用 [`path_is_within`]（Windows 大小写不敏感 + 剥 `\\?\` +
/// canonicalize 已存在祖先）。原来两侧都走 `Path::starts_with`：
///   · 用户配的 `--add-dir D:\Work` 与磁盘上真实的 `d:\work` 拼法不同时，**该放行的被拒**；
///   · 反过来，`\\?\D:\Work\x` 这类 canonicalize 产物与 `D:\Work` 组件对不上时，
///     前缀判断失效 —— 这条方向是**越界放行**，比前者严重得多。
pub(crate) fn guard(ctx: &Ctx, path: &Path) -> Result<(), String> {
    if let Some(rule) = sensitive_hard_redline(path) {
        return Err(redline_error(path, rule));
    }
    let switched = ctx
        .workspace
        .lock()
        .ok()
        .map(|g| g.is_some())
        .unwrap_or(false);
    // 起手没配工作区 = 全系统可访问；但模型通过 SetWorkspace 明确切到某个项目后，
    // 即使原进程是「未锁」档，也把边界收到新工作区（否则预览是只读、agent 却能写满盘）。
    if !ctx.locked && !switched {
        return Ok(());
    }
    let root = effective_cwd(ctx);
    let inside = std::iter::once(&root)
        .chain(ctx.add_dirs.iter())
        .any(|root| path_is_within(path, root));
    // 技能目录是**用户明确要 AI 能写**的那一个例外（见 `inside_skills_dir`）。
    // 会话级外部目录白名单由用户审批卡授权，同样直接放行（敏感红线已在函数开头拦掉）。
    let session_allowed = path_in_session_allowed_roots(ctx, path);
    if inside || session_allowed || inside_skills_dir(path) {
        Ok(())
    } else {
        Err(format!(
            "Access denied: {} is outside the workspace ({})",
            path.display(),
            root.display()
        ))
    }
}

/// 不可逾越的敏感硬红线（`docs/forbidden.md` §禁用 1 / §禁用 7）。
///
/// **任何档位、任何审批结果都拒绝** —— `bypassPermissions` 也不例外：
///   · Lunac 安装根下的 `config\`（含 `ai.json` 里的 API Key）与 `Modules\`；
///   · 用户 `.ssh\` / `.aws\` / `.gnupg\`。
///
/// 返回命中的规则名（审计与拒绝文案共用）；未命中返回 `None`。
/// 判据与 [`path_is_within`] 同源（大小写不敏感 + 剥 `\\?\` + canonicalize 已存在祖先），
/// **不新造第二套路径归一**（`forbidden.md` §禁用 62）。
pub(crate) fn sensitive_hard_redline(path: &Path) -> Option<&'static str> {
    let target = normalize(&strip_verbatim(path));
    if let Some(root) = crate::install_root_dir() {
        let root = normalize(&strip_verbatim(&root));
        // 只认绝对根：相对路径（测试里常见的 marker）没有「安装根」语义，不能误伤。
        if root.is_absolute() {
            for (name, rule) in [
                ("config", "r4:hard-redline:lunac-config"),
                ("Modules", "r4:hard-redline:lunac-modules"),
            ] {
                let dir = normalize(&strip_verbatim(&root.join(name)));
                if path_is_within(&target, &dir) {
                    return Some(rule);
                }
            }
        }
    }
    // `LUNAC_AI_CONFIG` 可以指到安装根之外：那份文件同样含 API Key，一起拦。
    // 同样只认绝对路径（相对值没有确定的落点）。
    if let Some(config) = crate::ai_config_file() {
        if config.is_absolute() {
            let config = normalize(&strip_verbatim(&config));
            if path_is_within(&target, &config) {
                return Some("r4:hard-redline:lunac-config");
            }
        }
    }
    if let Some(profile) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        let profile = PathBuf::from(profile);
        for (name, rule) in [
            (".ssh", "r4:hard-redline:ssh-keys"),
            (".aws", "r4:hard-redline:aws-credentials"),
            (".gnupg", "r4:hard-redline:gnupg-home"),
        ] {
            let dir = normalize(&strip_verbatim(&profile.join(name)));
            if path_is_within(&target, &dir) {
                return Some(rule);
            }
        }
    }
    None
}

/// 敏感硬红线的统一拒绝文案（模型要能分清「界外可审批」与「红线永不可碰」）。
fn redline_error(path: &Path, rule: &str) -> String {
    format!(
        "Access denied: {} is a protected directory ({rule}). Lunac config/ (API keys), Modules/, \
         and the user's .ssh/.aws/.gnupg are never readable or writable by the agent, in every \
         approval mode (including bypassPermissions).",
        path.display()
    )
}

/// 路径是否落在**技能目录**之内（CMD-047A：`LUNAC_AI_EXTENSIONS_DIR`，回退
/// `LUNAC_SKILLS_DIR` = `<exe 根>\skills` / `<exe 根>\plugin-data\ai\extensions`）。
///
/// **为什么单独开这道口子**（2026-10-06，q3 第 5 步）：用户 2026-10-05 明确要
/// 「让 AI 在运行时自行查找或生成 skill，**动手前提醒用户**」。未锁工作区时这本来就成立
/// （工作区之外的 `Write` 照旧弹审批卡）；但**设了工作区**之后 `guard` 会**硬拒**
/// （不是弹卡）⇒ AI 连问都问不到，只剩一句干巴巴的 `Access denied`，与用户的诉求正好相反。
///
/// ⚠️ 这里**只放行、不代替审批**：`Write` / `Edit` 在 [`needs_approval`] 里**恒真**
/// （与路径无关），所以写技能文件照常走审批卡 —— 用户点头才落盘。这正是「动手前提醒」
/// 的落点；**不许**把它改成静默写入。
///
/// 判据与 `guard` 主路径同一条口径：**词法规范化后按组件比**。`resolve` 已经去过 `.` / `..`，
/// 所以 `<exe 根>\skills\..\config\ai.json` 会先被化成 `<exe 根>\config\ai.json`，落不进这里。
fn inside_skills_dir(path: &Path) -> bool {
    let Some(dir) = crate::extensions_dir() else {
        return false;
    };
    path_is_within(path, &dir)
}

/// 「`path` 是否在 `root` 之内」的**纯判据**（抽出来是为了能单测，且不碰进程级环境变量）。
///
/// CMD-028 P0-6：原来的实现是 `path.starts_with(normalize(root))` —— 在 Windows 上这是
/// **三条真实的绕过**：
///   ① **大小写**：`Path::starts_with` 逐组件做**字节**比较，而 NTFS 大小写不敏感。
///      `--add-dir D:\Work` 配上真实存在的 `d:\work\secret.txt` ⇒ 判成「不在工作区」，
///      于是 `guard` 该放行的拒绝了；反过来配 `d:\work`、给 `D:\WORK\x` 时，某些调用点
///      把「不在」当「不受管」，就是**越界**。两种错方向都出现，所以不能靠字节比；
///   ② **`\\?\` 前缀**：canonicalize 在 Windows 上返回 `\\?\D:\a\b`。
///      一侧带前缀、另一侧不带（`D:\a\b`）时组件对不上 ⇒ 前缀判断直接失效；
///   ③ **8.3 短名 / 符号链接**：`PROGRA~1` 与 `Program Files` 是同一目录，词法比不出来。
///
/// 处理口径（不引新依赖，全部在现有能力内）：
///   · `\\?\UNC\srv\share` → `\\srv\share`、`\\?\D:\x` → `D:\x`（剥掉扩展前缀）；
///   · 两边各取**已存在的最深祖先**做 `canonicalize`（这一步解决短名 / 符号链接 /
///     大小写），再拼回不存在的尾巴（词法规范化）。路径多半还不存在（`Write` 的目标），
///     所以不能直接 canonicalize 整条；
///   · 最后逐组件 **ASCII 不区分大小写**比较（Windows 的卷语义；不做 Unicode 折叠 ——
///     文件名比较上那会引入比它解决的问题更多的不确定性）。
pub(crate) fn path_is_within(path: &Path, root: &Path) -> bool {
    within_components(path, root)
}

/// `path_is_within` 的实现主体（纯函数）。
fn within_components(path: &Path, root: &Path) -> bool {
    let root = normalize(&strip_verbatim(root));
    if root.as_os_str().is_empty() {
        return false;
    }
    let path = normalize(&strip_verbatim(path));
    // 先试词法（快路径，绝大多数调用点两边都存在且大小写一致）
    if components_prefix_eq(&path, &root) {
        return true;
    }
    // 再试「真实路径」：把两边各自**已存在的最深祖先** canonicalize 后重比一次。
    let (rp, rr) = (canonical_prefix(&path), canonical_prefix(&root));
    rp.as_deref()
        .zip(rr.as_deref())
        .map(|(p, r)| components_prefix_eq(p, r))
        .unwrap_or(false)
}

/// 剥掉 Windows 的扩展长度前缀：`\\?\D:\a` → `D:\a`，`\\?\UNC\srv\s` → `\\srv\s`。
pub(crate) fn strip_verbatim(p: &Path) -> PathBuf {
    let s = p.as_os_str().to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    if let Some(rest) = s.strip_prefix(r"\??\") {
        return PathBuf::from(rest);
    }
    p.to_path_buf()
}

/// 逐组件的**大小写不敏感**前缀比较。
///
/// 不用 `Path::starts_with`：它对 `OsStr` 做字节比较。这里按组件比、两边转成小写
/// （Windows 文件名比较的既成口径）。
fn components_prefix_eq(path: &Path, root: &Path) -> bool {
    let p: Vec<String> = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
        .collect();
    let r: Vec<String> = root
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
        .collect();
    !r.is_empty() && p.len() >= r.len() && p[..r.len()] == r[..]
}

/// 把**已存在的最深祖先** canonicalize，再拼回不存在的尾巴。
///
/// 返回 `None` = 连根都不存在（那就没法谈「真实路径」，交给词法结果）。
/// 为什么要它：`D:\PROGRA~1\x` 与 `D:\Program Files\x` 是同一个位置，
/// 只有 `canonicalize` 能把它折成同一个字符串 —— 否则 8.3 短名就是一条绕过。
pub(crate) fn canonical_prefix(p: &Path) -> Option<PathBuf> {
    let mut cur = p.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(real) = std::fs::canonicalize(&cur) {
            let mut out = strip_verbatim(&real);
            for t in tail.iter().rev() {
                out.push(t);
            }
            return Some(normalize(&out));
        }
        let parent = cur.parent()?.to_path_buf();
        {
            let name = cur.file_name()?;
            tail.push(name.to_os_string())
        }
        cur = parent;
    }
}

// ── 读禁目录（2026-10-13，桌宠模型目录保护）─────────────────────────

/// 路径是否落在任一**读禁目录**之内（命中返回该目录的归一化路径，供错误信息用）。
///
/// 与 [`path_is_within`] **同源**（大小写不敏感 + 剥 `\\?\` + canonicalize 已存在祖先）——
/// **不新造第二套路径归一**（见 `forbidden.md` §禁用 62）。空目录项一律跳过。
///
/// CMD-028 P0-6 之前的实现是 `path.starts_with(normalize(root))`：`LUNAC_DENY_READ_DIRS`
/// 里写的 `D:\ws\PetModels`、工具的 `Read` 传 `d:\ws\petmodels\a.txt`，字节不等 ⇒
/// **禁读目录被整个绕过**。这条闸保护的是桌宠模型目录，绕过就真的读到用户私有文件了。
pub(crate) fn in_deny_read_dirs(dirs: &[PathBuf], path: &Path) -> Option<PathBuf> {
    dirs.iter().find_map(|root| {
        let normalized = normalize(&strip_verbatim(root));
        (path_is_within(path, &normalized)).then_some(normalized)
    })
}

pub(crate) use crate::tools_r4::*;

/// `LUNAC_DENY_READ_DIRS` 的解析口径：`;` 分隔、忽略空白项、**只收绝对路径**
/// （相对路径的含义取决于 agent 的 cwd，宿主已约定传绝对路径 ⇒ 相对项静默丢弃）。
/// 空串 / 全空白 ⇒ 空列表（= 不设闸）。
pub fn parse_deny_read_dirs(raw: &str) -> Vec<PathBuf> {
    raw.split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .collect()
}

/// **读类**工具的路径闸：先判读禁目录（**deny 优先，且独立于工作区锁** —— 未配工作区也拦），
/// 再走 [`guard`] 的工作区锁。**写类沿用 [`guard`]**，不受读禁目录影响。
///
/// ⚠️ **策略级路径闸，不是沙箱**：只拦 `Read` / `Glob` / `Grep`；`Cmd` / `PowerShell` 仍能读到
/// （刻意不解析 shell 命令行，见 [`path_arg_kind`] 的注释）、符号链接 / junction 也能绕过
/// （词法比较不解析链接）。见 `forbidden.md` §禁用 1.1。
pub(crate) fn guard_read(ctx: &Ctx, path: &Path) -> Result<(), String> {
    if let Some(root) = in_deny_read_dirs(&ctx.deny_read_dirs, path) {
        return Err(format!(
            "Access denied: {} is inside a read-blocked directory ({})",
            path.display(),
            root.display()
        ));
    }
    // 剪贴板附件缓存是**读类**的一个定向例外（CMD-119B）：用户粘进来的截图落在
    // `<根>\cache\media\clipboard\`（便携版 `temp\clipboard\`），它天生在工作区之外 ——
    // 不放行的话，`OcrImage` / `ImageMeasure` 连读都读不到，模型只能看到「越界」。
    // 只开给**这一个缓存目录里的文件**，且只在此处（写类走 `guard`，口子不跟着过去）。
    if is_clipboard_attachment_path(path) {
        return Ok(());
    }
    if let Some(rule) = sensitive_hard_redline(path) {
        return Err(redline_error(path, rule));
    }
    // 2026-12-24：常规工作区外只读路径不再因 `ctx.locked` 二次硬拒 —— 审批闸是唯一决策点
    //（`r4_preflight` 对只读类直接放行；敏感红线与 deny_read_dirs 仍在本函数硬拒）。
    Ok(())
}

/// **审批感知**的读类闸：与 `guard_read` 同源；保留独立函数名供既有调用点使用。
pub(crate) fn guard_read_for_tool(ctx: &Ctx, path: &Path) -> Result<(), String> {
    guard_read(ctx, path)
}

/// Lunac **剪贴板附件缓存**的路径后缀（多段拼接，逐段比较）：宿主是
/// `<根>\cache\media\clipboard`，便携 / 旧布局是 `<根>\temp\clipboard`。
const CLIPBOARD_DIR_SUFFIXES: [&str; 2] = ["cache/media/clipboard", "temp/clipboard"];

/// `path` 是否是**剪贴板缓存里的一个附件文件**（纯判据，便于单测）。
///
/// 判据 = 统一成 `/` 分隔 + 小写后，**父目录**的尾部等于 [`CLIPBOARD_DIR_SUFFIXES`] 之一。
/// 刻意要求「父目录」而不是「前缀包含」：
///   · 比较统一在 `/` 与 ASCII 小写上做 ⇒ `D:\LUNAC\Cache\Media\Clipboard\a.bmp` 同一条口径；
///   · 必须是**文件**（比缓存目录再深一层），否则整个 `cache` 树都被当成一个读根；
///   · 用「父目录尾部相等」而不是 `contains` ⇒ `D:\x\cache\media\clipboard-evil\a.bmp`
///     （`forbidden` 里那种同前缀兄弟目录）**不会**被误放行，这与 `path_is_within` 的纪律一致。
pub(crate) fn is_clipboard_attachment_path(path: &Path) -> bool {
    let normalized = normalize(&strip_verbatim(path))
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    let Some((dir, _file)) = normalized.trim_end_matches('/').rsplit_once('/') else {
        return false;
    };
    CLIPBOARD_DIR_SUFFIXES
        .iter()
        .any(|suffix| dir == *suffix || dir.ends_with(&format!("/{suffix}")))
}

/// LSP 工具用：**解析路径 + 读类闸**（与 `Read` 完全同源 —— 不新造第二套归一 / 越界判断，
/// 否则「读禁目录」这类闸会在新工具上漏掉）。
pub(crate) fn resolve_read_path(ctx: &Ctx, raw: &str) -> Result<PathBuf, String> {
    let path = resolve(ctx, raw);
    guard_read(ctx, &path)?;
    Ok(path)
}

/// 写类工具用：**解析路径 + 写档位闸 + 越界闸**（与 `Write` 同源，见 [`write_blocked`] / [`guard`]）。
///
/// `what` 只进拒绝文案（模型要知道是哪一件被禁了）。新增「写一个用户指定路径」的工具
/// 一律走这里，别各自抄一份 `write_blocked` + `guard` —— 抄漏一处就是一条绕过只读档的旁路。
pub(crate) fn resolve_write_path(ctx: &Ctx, what: &str, raw: &str) -> Result<PathBuf, String> {
    if let Some(why) = write_blocked(ctx, what) {
        return Err(why);
    }
    let path = resolve(ctx, raw);
    r4_guard_write(ctx, what, &path)?;
    Ok(path)
}

/// LSP 工具用：语言服务器的**根目录**（进了 worktree 就是它，否则是工作区根 —— 与相对路径
/// 解析、Glob / Grep 默认根同一条口径，见 [`effective_cwd`]）。
pub(crate) fn lsp_root(ctx: &Ctx) -> PathBuf {
    effective_cwd(ctx)
}
