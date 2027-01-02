// core-agent/src/tools_r4.rs
// ── R4：AI 对话落盘契约与自动审批零越界护栏（Batch 2 从 `tools.rs` 独立拆出）──
//
// 与 `crates/lunac-core/src/policy.rs` 的 R4 矩阵同源，但 core-agent 是独立二进制，
// 不引入 lunac-core 依赖（R1 的体积/启动纪律），所以这里保留一份**宿主层硬执行**：
//   · 分区判定单一真相源在 `r4-zones`（`r4_zones::Context::classify_path`），本模块只做
//     「Ctx → 绝对路径 → zone 裁决」的桥接，不再自己维护第二张规则表；
//   · 高危命令单一真相源在 `bash_safety::analyze`（硬拒只认它的 `dangerous` 结论）；
//   · 用户任务写           → 仅绑定工作区或 <root>/workspace/default。
// 以及 5 道硬防线：canonicalize + junction 逃逸、不可覆盖敏感路径黑名单、高危命令硬拒、
// Job Object 进程树（Cmd/PowerShell 的 run_shell 已强制 `process_tree`）、100% 追加审计。
// 这些判定**不看 `LUNAC_RUN_MODE`**：auto 只影响审批通道，永远不能绕过这里。

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use serde_json::{json, Value};

use crate::tools::{
    canonical_prefix, effective_cwd, normalize, path_in_session_allowed_roots, resolve,
    sensitive_hard_redline, strip_verbatim, Ctx,
};

/// 是否显式开启了严格内核沙箱（`LUNAC_SANDBOX_STRICT=1` / `LUNAC_SANDBOX_MODE=appcontainer`）。
///
/// Batch 2：`SandboxExec` 的 `network-requires-bypass` / `full-access-requires-approval`
/// 是旧 AppContainer 时代的两条规则。默认 `JobOnly` 档没有内核边界可越，弹审批卡只是噪声，
/// 因此这两条只在严格内核档下生效。
pub(crate) fn r4_strict_kernel_sandbox() -> bool {
    crate::sandbox_win::ShellSandboxPolicy::from_env() == crate::sandbox_win::ShellSandboxPolicy::StrictKernel
}

/// R4 的根上下文：安装根 + 当前绑定工作区 + `--add-dir` 注入的额外根。
///
/// 2026-12-12：具体分区判定搬到 `r4-zones`（与 `lunac-core::policy` 共用一张表），
/// 这里只负责把 `Ctx` 映射成绝对路径。安装根不再写死 `D:\Lunac`。
pub(crate) fn r4_context(ctx: &Ctx) -> r4_zones::Context {
    let root = crate::install_root_dir()
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(Path::to_path_buf))
        })
        .unwrap_or_else(|| effective_cwd(ctx));
    r4_zones::Context::new(root, effective_cwd(ctx), ctx.add_dirs.clone())
}

/// R4 写判定：返回 `(allow, matched_rule, target_canonical)`。
///
/// `Ask` 在执行侧按“已由审批闸放行”处理（真正的强制点在 `lib.rs` 的
/// `r4_preflight`：auto / 无人值守档会把 `Ask` 直接拒掉，绝不让它静默落盘）。
pub(crate) fn r4_write_decision(ctx: &Ctx, path: &Path) -> (bool, &'static str, String) {
    let lexical = normalize(&strip_verbatim(path));
    let canonical = canonical_prefix(&lexical).unwrap_or_else(|| lexical.clone());
    let target = canonical.to_string_lossy().to_string();
    // E8.5：敏感硬红线优先于 zone 表 —— `config\` 的**读**在 zone 里是 Allow，
    // 但它含 API Key，任何档位都不许静默读写。
    if let Some(rule) = sensitive_hard_redline(&canonical) {
        return (false, rule, target);
    }
    let verdict = r4_context(ctx).classify_path(r4_zones::Kind::Write, &canonical);
    let allow = verdict.access != r4_zones::Access::Deny;
    (allow, verdict.rule, target)
}

/// 写类工具的统一 R4 预检。审批闸在弹卡 / 自动放行**之前**调用它：
///   * `Deny`  ⇒ 不弹卡，直接拒绝；
///   * `Ask`   ⇒ 强制人工确认（auto 档与无人值守档都不放行）；
///   * `Allow` ⇒ 交给原有审批逻辑（写类仍会弹普通审批卡）。
///
/// 与执行侧的 [`r4_write_decision`] 使用同一张 zone 表，避免“先批准、后拒绝”。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum R4Preflight {
    Allow,
    Ask(String),
    Deny(String),
}

/// 对外语义别名：安全围栏（SecurityGuard），取代内部晦涩代号 R4。
#[allow(dead_code)]
pub(crate) type SecurityGuardPreflight = R4Preflight;

pub(crate) fn r4_path_verdict_kind(ctx: &Ctx, raw: &str, kind: r4_zones::Kind) -> Option<r4_zones::Verdict> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let path = resolve(ctx, raw);
    let lexical = normalize(&strip_verbatim(&path));
    let canonical = canonical_prefix(&lexical).unwrap_or(lexical);
    Some(r4_context(ctx).classify_path(kind, &canonical))
}

pub(crate) fn r4_path_verdict(ctx: &Ctx, raw: &str) -> Option<r4_zones::Verdict> {
    r4_path_verdict_kind(ctx, raw, r4_zones::Kind::Write)
}

pub(crate) fn r4_worst(current: Option<r4_zones::Verdict>, next: r4_zones::Verdict) -> Option<r4_zones::Verdict> {
    match current {
        Some(current) if current.access >= next.access => Some(current),
        _ => Some(next),
    }
}

// ── M5 `permissions.json`（执行侧最小面）─────────────────────────────
//
// 与 `crates/lunac-core/src/policy.rs` 同一份文件格式（camelCase）：
// `<root>/config/permissions.json` + `<workspace>/.lunac/permissions.json`。
// core-agent 不依赖 lunac-core（R1 体积纪律），所以这里只实现**执行必需**的
// 维度：outside_read / outside_write / network_* / command_* / protected_paths。
// 合并规则与宿主一致：项目级默认只能收紧；只有全局 `allowRelax: true` 才允许放宽。

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
pub(crate) enum R4NetworkMode {
    #[default]
    AllowAll,
    Allowlist,
    DenyAll,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct R4Permissions {
    pub(crate) outside_read: Option<r4_zones::Access>,
    pub(crate) outside_write: Option<r4_zones::Access>,
    pub(crate) network_mode: Option<R4NetworkMode>,
    pub(crate) network_allow_domains: Vec<String>,
    pub(crate) command_whitelist: Vec<String>,
    pub(crate) command_blacklist: Vec<String>,
    pub(crate) protected_paths: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct R4PolicyFile {
    allow_relax: bool,
    values: R4Permissions,
}

pub(crate) const R4_BUILTIN_NETWORK_DOMAINS: &[&str] = &[
    "api.anthropic.com",
    "api.deepseek.com",
    "api.openai.com",
    "crates.io",
    "fonts.googleapis.com",
    "github.com",
    "localhost",
    "pypi.org",
    "raw.githubusercontent.com",
    "registry.npmjs.org",
    "static.crates.io",
    "127.0.0.1",
    "::1",
];

pub(crate) fn r4_json_field<'a>(value: &'a Value, camel: &str, snake: &str) -> Option<&'a Value> {
    value.get(camel).or_else(|| value.get(snake))
}

pub(crate) fn r4_parse_access(value: &Value) -> Option<r4_zones::Access> {
    match value.as_str()?.trim().to_ascii_lowercase().as_str() {
        "allow" => Some(r4_zones::Access::Allow),
        "ask" => Some(r4_zones::Access::Ask),
        "deny" => Some(r4_zones::Access::Deny),
        _ => None,
    }
}

pub(crate) fn r4_parse_network_mode(value: &Value) -> Option<R4NetworkMode> {
    match value.as_str()?.trim().to_ascii_lowercase().as_str() {
        "allow_all" | "allowall" => Some(R4NetworkMode::AllowAll),
        "allowlist" | "allow_list" => Some(R4NetworkMode::Allowlist),
        "deny_all" | "denyall" => Some(R4NetworkMode::DenyAll),
        _ => None,
    }
}

pub(crate) fn r4_string_list(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn r4_read_policy_file(path: &Path) -> Option<R4PolicyFile> {
    let text = fs::read_to_string(path).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    let mut out = R4PolicyFile {
        allow_relax: r4_json_field(&value, "allowRelax", "allow_relax")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        ..R4PolicyFile::default()
    };
    out.values.outside_read = r4_json_field(&value, "outsideRead", "outside_read")
        .and_then(r4_parse_access);
    out.values.outside_write = r4_json_field(&value, "outsideWrite", "outside_write")
        .and_then(r4_parse_access);
    out.values.network_mode = r4_json_field(&value, "networkMode", "network_mode")
        .and_then(r4_parse_network_mode);
    out.values.network_allow_domains =
        r4_json_field(&value, "networkAllowDomains", "network_allow_domains")
            .map(r4_string_list)
            .unwrap_or_default();
    out.values.command_whitelist =
        r4_json_field(&value, "commandWhitelist", "command_whitelist")
            .map(r4_string_list)
            .unwrap_or_default();
    out.values.command_blacklist =
        r4_json_field(&value, "commandBlacklist", "command_blacklist")
            .map(r4_string_list)
            .unwrap_or_default();
    out.values.protected_paths = r4_json_field(&value, "protectedPaths", "protected_paths")
        .map(r4_string_list)
        .unwrap_or_default();
    Some(out)
}

pub(crate) fn r4_merge_access(
    global: Option<r4_zones::Access>,
    project: Option<r4_zones::Access>,
    relax: bool,
) -> r4_zones::Access {
    let mut current = global.unwrap_or(r4_zones::Access::Ask);
    if let Some(candidate) = project {
        if relax || candidate >= current {
            current = candidate;
        }
    }
    current
}

/// Load and merge the two `permissions.json` layers. `None` = no file at all,
/// so callers keep the pre-M5 behaviour (zero new false blocks on fresh installs).
pub(crate) fn r4_merge_permissions(
    global: Option<R4PolicyFile>,
    project: Option<R4PolicyFile>,
) -> Option<R4Permissions> {
    if global.is_none() && project.is_none() {
        return None;
    }
    let relax = global.as_ref().map(|file| file.allow_relax).unwrap_or(false);
    let global_values = global.map(|file| file.values).unwrap_or_default();
    let project_values = project.map(|file| file.values).unwrap_or_default();

    let mut out = R4Permissions {
        outside_read: Some(r4_merge_access(
            global_values.outside_read,
            project_values.outside_read,
            relax,
        )),
        outside_write: Some(r4_merge_access(
            global_values.outside_write,
            project_values.outside_write,
            relax,
        )),
        ..R4Permissions::default()
    };

    let mut network_mode = global_values.network_mode.unwrap_or(R4NetworkMode::AllowAll);
    if let Some(candidate) = project_values.network_mode {
        if relax || candidate >= network_mode {
            network_mode = candidate;
        }
    }
    out.network_mode = Some(network_mode);
    out.network_allow_domains = R4_BUILTIN_NETWORK_DOMAINS
        .iter()
        .map(|domain| domain.to_string())
        .collect();
    out.network_allow_domains.extend(global_values.network_allow_domains);
    if relax {
        out.network_allow_domains.extend(project_values.network_allow_domains);
    }
    out.command_whitelist = global_values.command_whitelist;
    if relax {
        out.command_whitelist.extend(project_values.command_whitelist);
    }
    out.command_blacklist = global_values.command_blacklist;
    out.command_blacklist.extend(project_values.command_blacklist);
    out.protected_paths = global_values.protected_paths;
    out.protected_paths.extend(project_values.protected_paths);
    Some(out)
}

#[derive(Clone)]
struct CachedPermissionsEntry {
    global_mtime: Option<SystemTime>,
    project_mtime: Option<SystemTime>,
    merged: Option<R4Permissions>,
}

fn permissions_mtime(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).ok().and_then(|m| m.modified().ok())
}

pub(crate) fn r4_permissions(ctx: &Ctx) -> Option<R4Permissions> {
    static CACHE: OnceLock<Mutex<HashMap<(Option<PathBuf>, PathBuf), CachedPermissionsEntry>>> =
        OnceLock::new();
    let workspace = effective_cwd(ctx);
    let global_path =
        crate::install_root_dir().map(|root| root.join("config").join("permissions.json"));
    let project_path = workspace.join(".lunac").join("permissions.json");
    let global_mtime = global_path.as_deref().and_then(permissions_mtime);
    let project_mtime = permissions_mtime(&project_path);
    let cache_key = (global_path.clone(), project_path.clone());
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some(hit) = guard.get(&cache_key) {
            if hit.global_mtime == global_mtime && hit.project_mtime == project_mtime {
                return hit.merged.clone();
            }
        }
    }
    let global = global_path.as_deref().and_then(r4_read_policy_file);
    let project = r4_read_policy_file(&project_path);
    let merged = r4_merge_permissions(global, project);
    if let Ok(mut guard) = cache.lock() {
        if guard.len() > 64 {
            guard.clear();
        }
        guard.insert(
            cache_key,
            CachedPermissionsEntry {
                global_mtime,
                project_mtime,
                merged: merged.clone(),
            },
        );
    }
    merged
}

pub(crate) fn r4_protected_hit(
    ctx: &Ctx,
    permissions: &R4Permissions,
    path: &Path,
) -> Option<r4_zones::Verdict> {
    let zones = r4_context(ctx);
    let target_key = r4_zones::key(path);
    for raw in &permissions.protected_paths {
        let rule_path = zones.expand_token(raw);
        if r4_zones::under_key(&target_key, &r4_zones::key(&rule_path)) {
            return Some(r4_zones::Verdict {
                access: r4_zones::Access::Deny,
                rule: "r4:permissions:protected-path",
                target: path.to_path_buf(),
            });
        }
    }
    None
}

pub(crate) fn r4_apply_path_permissions(
    ctx: &Ctx,
    permissions: Option<&R4Permissions>,
    kind: r4_zones::Kind,
    verdict: r4_zones::Verdict,
) -> r4_zones::Verdict {
    // E8.5：敏感硬红线在**任何档位**（含 bypassPermissions）都是 Deny，
    // 且不弹卡 —— 用户也没有「批准」这条路径。
    if let Some(rule) = sensitive_hard_redline(&verdict.target) {
        return r4_zones::Verdict {
            access: r4_zones::Access::Deny,
            rule,
            target: verdict.target,
        };
    }
    // 会话级外部目录白名单：用户已在本会话点过「本次会话允许该目录」⇒ 直接放行，
    // 不再重复弹 R4 确认卡（敏感硬红线在上方已优先 Deny）。
    if path_in_session_allowed_roots(ctx, &verdict.target) {
        return r4_zones::Verdict {
            access: r4_zones::Access::Allow,
            rule: "r4:session:outside-grant",
            target: verdict.target,
        };
    }
    let Some(permissions) = permissions else {
        return verdict;
    };
    if let Some(hit) = r4_protected_hit(ctx, permissions, &verdict.target) {
        return hit;
    }
    if verdict.access != r4_zones::Access::Ask {
        return verdict;
    }
    let configured = if kind == r4_zones::Kind::Write {
        permissions.outside_write
    } else {
        permissions.outside_read
    };
    match configured {
        Some(r4_zones::Access::Allow) => r4_zones::Verdict {
            access: r4_zones::Access::Allow,
            rule: "r4:permissions:outside-allow",
            target: verdict.target,
        },
        Some(r4_zones::Access::Deny) => r4_zones::Verdict {
            access: r4_zones::Access::Deny,
            rule: "r4:permissions:outside-deny",
            target: verdict.target,
        },
        _ => verdict,
    }
}

pub(crate) fn r4_collapse_ws(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").to_ascii_lowercase()
}

pub(crate) fn r4_command_blacklisted(permissions: &R4Permissions, command: &str) -> bool {
    let haystack = r4_collapse_ws(command);
    permissions
        .command_blacklist
        .iter()
        .map(|entry| r4_collapse_ws(entry))
        .filter(|entry| !entry.is_empty())
        .any(|entry| haystack.contains(&entry))
}

pub(crate) fn r4_network_host(target: &str) -> String {
    let lower = target.trim().to_ascii_lowercase();
    let rest = lower.split_once("://").map(|(_, tail)| tail).unwrap_or(&lower);
    rest.split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .rsplit('@')
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .trim()
        .to_string()
}

pub(crate) fn r4_domain_allowed(host: &str, domains: &[String]) -> bool {
    domains.iter().any(|domain| {
        let domain = domain.trim().to_ascii_lowercase();
        if let Some(suffix) = domain.strip_prefix("*.") {
            host == suffix || host.ends_with(&format!(".{suffix}"))
        } else {
            host == domain || host.ends_with(&format!(".{domain}"))
        }
    })
}

pub(crate) fn r4_network_verdict(
    permissions: &R4Permissions,
    target: &str,
) -> Option<r4_zones::Verdict> {
    let mode = permissions.network_mode.unwrap_or_default();
    let deny = |rule: &'static str| {
        Some(r4_zones::Verdict {
            access: r4_zones::Access::Deny,
            rule,
            target: PathBuf::from(target),
        })
    };
    match mode {
        R4NetworkMode::AllowAll => None,
        R4NetworkMode::DenyAll => deny("r4:permissions:network-deny-all"),
        R4NetworkMode::Allowlist => {
            let host = r4_network_host(target);
            if host.is_empty() || r4_domain_allowed(&host, &permissions.network_allow_domains) {
                None
            } else {
                deny("r4:permissions:network-not-in-allowlist")
            }
        }
    }
}

/// Collect `http(s)://…` strings from arbitrary tool input (MCP tools can carry
/// a URL in a nested argument, not only in a top-level `url` field).
pub(crate) fn r4_collect_urls(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(text) => {
            let lower = text.to_ascii_lowercase();
            if lower.starts_with("http://") || lower.starts_with("https://") {
                out.push(text.clone());
            }
        }
        Value::Array(items) => items.iter().for_each(|item| r4_collect_urls(item, out)),
        Value::Object(map) => map.values().for_each(|item| r4_collect_urls(item, out)),
        _ => {}
    }
}

pub(crate) fn r4_remote_tool_verdict(
    permissions: Option<&R4Permissions>,
    name: &str,
    input: &Value,
) -> Option<r4_zones::Verdict> {
    let permissions = permissions?;
    let haystack = format!("{name} {input}");
    if r4_command_blacklisted(permissions, &haystack) {
        return Some(r4_zones::Verdict {
            access: r4_zones::Access::Deny,
            rule: "r4:permissions:command-blacklist",
            target: PathBuf::from(name),
        });
    }
    let mut urls = Vec::new();
    r4_collect_urls(input, &mut urls);
    for url in &urls {
        if let Some(verdict) = r4_network_verdict(permissions, url) {
            return Some(verdict);
        }
    }
    if urls.is_empty()
        && permissions.network_mode == Some(R4NetworkMode::DenyAll)
        && (name.starts_with("mcp__") || name == "ComputerUse")
    {
        return Some(r4_zones::Verdict {
            access: r4_zones::Access::Deny,
            rule: "r4:permissions:network-deny-all",
            target: PathBuf::from(name),
        });
    }
    None
}

/// 把一次工具调用映射到 zone 判定。无法解析路径的调用返回 `Allow`，让原工具
/// 自己报“路径缺失 / JSON 语法错误”，R4 不抢这个错误。
///
/// 覆盖所有能碰本机 / 网络的工具（A-R4-1）：`Read` / `Glob` / `Grep` /
/// `ListDir` / `WebFetch` / `WebSearch` / `mcp__*` / `ComputerUse` /
/// `Cmd` / `PowerShell` / `SandboxExec`。`Write` 系沿用原有硬闸。
pub(crate) fn r4_preflight(ctx: &Ctx, name: &str, input: &Value) -> R4Preflight {
    r4_preflight_with_tier(
        ctx,
        name,
        input,
        crate::sandbox_win::bypass_permissions_active(),
    )
}

/// [`r4_preflight`] 的纯参数版本（`bypass_tier` 由调用方给，便于单测）。
///
/// `bypass_tier = true` 表示用户显式选定了「完全放行」档：**常规工作区外路径**
/// 直接放行；敏感硬红线、危险命令、`CMD_BLACKLIST` 仍是 `Deny`（`forbidden.md` §禁用 1）。
pub(crate) fn r4_preflight_with_tier(
    ctx: &Ctx,
    name: &str,
    input: &Value,
    bypass_tier: bool,
) -> R4Preflight {
    let permissions = r4_permissions(ctx);
    let permissions_ref = permissions.as_ref();
    let mut worst: Option<r4_zones::Verdict> = None;
    let apply = |kind: r4_zones::Kind, verdict: r4_zones::Verdict| {
        r4_apply_path_permissions(ctx, permissions_ref, kind, verdict)
    };

    if name.starts_with("mcp__") {
        if let Some(verdict) = r4_remote_tool_verdict(permissions_ref, name, input) {
            worst = Some(verdict);
        }
        return r4_finish_preflight(name, input, worst, bypass_tier);
    }

    match name {
        "Write" | "Edit" => {
            if let Some(raw) = input.get("file_path").and_then(Value::as_str) {
                worst = r4_path_verdict(ctx, raw).map(|v| apply(r4_zones::Kind::Write, v));
            }
        }
        "Read" | "ListDir" => {
            let key = if name == "Read" { "file_path" } else { "path" };
            if let Some(raw) = input.get(key).and_then(Value::as_str) {
                worst = r4_path_verdict_kind(ctx, raw, r4_zones::Kind::Read)
                    .map(|v| apply(r4_zones::Kind::Read, v));
            }
        }
        "Glob" | "Grep" => {
            // No path ⇒ defaults to the workspace cwd (always inside).
            if let Some(raw) = input.get("path").and_then(Value::as_str) {
                worst = r4_path_verdict_kind(ctx, raw, r4_zones::Kind::Read)
                    .map(|v| apply(r4_zones::Kind::Read, v));
            }
        }
        "CodeOutline" | "ReadSymbol" | "RepoMap" => {
            if let Some(raw) = input.get("path").and_then(Value::as_str) {
                worst = r4_path_verdict_kind(ctx, raw, r4_zones::Kind::Read)
                    .map(|v| apply(r4_zones::Kind::Read, v));
            }
        }
        "FindSymbol" => {
            if let Some(raw) = input.get("scope").and_then(Value::as_str) {
                worst = r4_path_verdict_kind(ctx, raw, r4_zones::Kind::Read)
                    .map(|v| apply(r4_zones::Kind::Read, v));
            }
        }
        "LSP" => {
            if let Some(raw) = input.get("file_path").and_then(Value::as_str) {
                worst = r4_path_verdict_kind(ctx, raw, r4_zones::Kind::Read)
                    .map(|v| apply(r4_zones::Kind::Read, v));
            }
        }
        "NotebookEdit" => {
            if let Some(raw) = input.get("notebook_path").and_then(Value::as_str) {
                worst = r4_path_verdict(ctx, raw).map(|v| apply(r4_zones::Kind::Write, v));
            }
        }
        "ImageAnnotate" => {
            if let Some(raw) = input.get("output_path").and_then(Value::as_str) {
                worst = r4_path_verdict(ctx, raw).map(|v| apply(r4_zones::Kind::Write, v));
            } else if let Some(raw) = input.get("file_path").and_then(Value::as_str) {
                let source = resolve(ctx, raw);
                let stem = source
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("image");
                let derived = source.with_file_name(format!("{stem}.annotated.png"));
                let lexical = normalize(&strip_verbatim(&derived));
                let canonical = canonical_prefix(&lexical).unwrap_or(lexical);
                let verdict = r4_context(ctx).classify_path(r4_zones::Kind::Write, &canonical);
                worst = Some(apply(r4_zones::Kind::Write, verdict));
            }
        }
        "ApplyPatch" => {
            if let Some(text) = input.get("patch").and_then(Value::as_str) {
                if let Ok(patch) = crate::apply_patch::parse(text) {
                    for raw in patch.paths() {
                        let path = resolve(ctx, &raw);
                        let lexical = normalize(&strip_verbatim(&path));
                        let canonical = canonical_prefix(&lexical).unwrap_or(lexical);
                        let verdict =
                            r4_context(ctx).classify_path(r4_zones::Kind::Write, &canonical);
                        worst = r4_worst(worst, apply(r4_zones::Kind::Write, verdict));
                    }
                }
            }
        }
        "WebFetch" => {
            if let Some(url) = input.get("url").and_then(Value::as_str) {
                if let Some(verdict) = permissions_ref.and_then(|p| r4_network_verdict(p, url)) {
                    worst = Some(verdict);
                }
            }
        }
        "WebSearch" => {
            // The provider host is not part of the tool input; only a hard
            // deny-all policy can be enforced without guessing the domain.
            if permissions_ref.and_then(|p| p.network_mode) == Some(R4NetworkMode::DenyAll) {
                worst = Some(r4_zones::Verdict {
                    access: r4_zones::Access::Deny,
                    rule: "r4:permissions:network-deny-all",
                    target: PathBuf::from("WebSearch"),
                });
            }
        }
        "ComputerUse" => {
            if let Some(verdict) = r4_remote_tool_verdict(permissions_ref, name, input) {
                worst = Some(verdict);
            }
        }
        "Cmd" | "PowerShell" | "SandboxExec" | "TerminalWrite" => {
            let cmd_payload = if name == "TerminalWrite" {
                input
                    .get("data")
                    .or_else(|| input.get("input"))
                    .or_else(|| input.get("command"))
                    .and_then(Value::as_str)
            } else {
                input.get("command").and_then(Value::as_str)
            };
            if let Some(command) = cmd_payload {
                // 高危命令与 path token 都在这里先判一次；执行侧还会复核。
                let report = crate::bash_safety::analyze(command);
                if let Some(label) = report.dangerous.first() {
                    r4_audit(name, command, "r4:builtin:dangerous-command", "deny", None);
                    return R4Preflight::Deny(format!(
                        "SecurityGuard denied {name}: r4:builtin:dangerous-command ({label}). \
                         kind=write；请改成纯只读的查询命令重试。"
                    ));
                }
                if let Some(rule) = r4_dangerous_command(command) {
                    r4_audit(name, command, rule, "deny", None);
                    return R4Preflight::Deny(format!(
                        "SecurityGuard denied {name}: {rule}. kind=write；请改成纯只读的查询命令重试。"
                    ));
                }
                // E8.5：命令里出现敏感硬红线（config\ / Modules\ / .ssh …）⇒ 任何档位硬拒，
                // 连卡都不弹。`bypassPermissions` 也不例外。
                if let Some((path, rule)) = r4_context(ctx)
                    .command_paths(command)
                    .into_iter()
                    .find_map(|path| sensitive_hard_redline(&path).map(|rule| (path, rule)))
                {
                    r4_audit(name, &path.to_string_lossy(), rule, "deny", None);
                    return R4Preflight::Deny(format!(
                        "SecurityGuard denied {name} on {} ({rule}). Protected directories are never \
                         readable or writable, in any approval mode.",
                        path.display()
                    ));
                }
                let bypass = input
                    .get("bypass_sandbox")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if bypass {
                    worst = Some(r4_zones::Verdict {
                        access: r4_zones::Access::Ask,
                        rule: "r4:sandbox:bypass-sandbox",
                        target: PathBuf::from(name),
                    });
                }
                if name == "SandboxExec" {
                    let mode = input
                        .get("mode")
                        .and_then(Value::as_str)
                        .unwrap_or("workspace-write");
                    let full = mode.trim().eq_ignore_ascii_case("full-access")
                        || mode.trim().eq_ignore_ascii_case("full_access");
                    let strict_kernel = r4_strict_kernel_sandbox();
                    if strict_kernel && full && worst.is_none() {
                        worst = Some(r4_zones::Verdict {
                            access: r4_zones::Access::Ask,
                            rule: "r4:sandbox:full-access-requires-approval",
                            target: PathBuf::from(name),
                        });
                    }
                    let network = input
                        .get("network")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if strict_kernel && network && !bypass {
                        worst = r4_worst(
                            worst,
                            r4_zones::Verdict {
                                access: r4_zones::Access::Ask,
                                rule: "r4:sandbox:network-requires-bypass",
                                target: PathBuf::from(name),
                            },
                        );
                    }
                }
                if let Some(permissions) = permissions_ref {
                    if name != "SandboxExec" && r4_command_blacklisted(permissions, command) {
                        return R4Preflight::Deny(format!(
                            "SecurityGuard denied {name}: r4:permissions:command-blacklist. \
                             kind=write；该命令在 permissions.json 黑名单里，请改用纯只读命令。"
                        ));
                    }
                    if let Some(deny) = r4_context(ctx)
                        .command_paths(command)
                        .iter()
                        .find_map(|path| r4_protected_hit(ctx, permissions, path))
                    {
                        return R4Preflight::Deny(format!(
                            "SecurityGuard denied {name} on {} ({}).",
                            deny.target.display(),
                            deny.rule
                        ));
                    }
                }
                let kind = if r4_zones::is_write_like_command(command) {
                    r4_zones::Kind::Write
                } else {
                    r4_zones::Kind::Read
                };
                let verdict = r4_context(ctx).classify_command(command);
                let mut verdict = apply(kind, verdict);
                // 2026-12-24：工作区外命令不再直接 Deny —— 一律交给审批卡（Ask）。
                // 敏感红线 / 危险命令 / 黑名单已在上面硬拒；只读命令与写入类命令都走
                // 同一条人工确认，避免 `cargo check --manifest-path ...` / `git -C ...` 被误杀。
                if verdict.access == r4_zones::Access::Ask
                    && path_in_session_allowed_roots(ctx, &verdict.target)
                {
                    verdict.access = r4_zones::Access::Allow;
                    verdict.rule = "r4:session:outside-grant";
                }
                if verdict.access != r4_zones::Access::Allow {
                    worst = r4_worst(worst, verdict);
                }
                // Batch A：`auto` 不再因为沙箱降级（`JobOnly` / `RestrictedToken`）就把解释器
                // 或未知命令降成 `Ask`。硬拒（`Deny`）与不可逆破坏命令已在本 match 臂上方
                // 定下；能走到这里的普通工作命令在 `auto` 模式下直接放行。
                if name == "SandboxExec" && !bypass {
                    if let Some(raw) = input.get("cwd").and_then(Value::as_str) {
                        if !raw.trim().is_empty() {
                            if let Some(cwd_verdict) =
                                r4_path_verdict_kind(ctx, raw, r4_zones::Kind::Read)
                            {
                                // cwd 在工作区外：落入 worst，由 r4_finish_preflight 返回 Ask
                                //（带 outside_workspace 标注），不再无条件硬拒。
                                if cwd_verdict.access != r4_zones::Access::Allow {
                                    worst = r4_worst(worst, cwd_verdict);
                                }
                            }
                        }
                    }
                }
            }
        }
        _ => return R4Preflight::Allow,
    }

    r4_finish_preflight(name, input, worst, bypass_tier)
}

/// 这条 `Ask` 是否只是「路径在工作区之外」（供审批卡标注 `outside_workspace: true`）。
///
/// 敏感硬红线 / 危险命令走的是 `Deny`，永远不会到这里 —— 标注只描述「可审批的界外路径」。
pub(crate) fn r4_ask_is_outside_workspace(reason: &str) -> bool {
    reason.contains("r4:file:outside-bound-workspace")
}

/// Batch 2：Deny 文案里的动作类型标注（`kind=write` / `kind=read`）。
///
/// 让模型 1 步就能把请求改成纯只读动作（或换路径）重试，不再反复盲试同一类越权调用。
pub(crate) fn r4_action_kind(name: &str, input: &Value) -> &'static str {
    match name {
        "Cmd" | "PowerShell" | "SandboxExec" => match input.get("command").and_then(Value::as_str) {
            Some(command) if r4_zones::is_write_like_command(command) => "write",
            Some(_) => "read",
            None => "write",
        },
        "Read" | "ListDir" | "Glob" | "Grep" | "CodeOutline" | "FindSymbol" | "ReadSymbol"
        | "LSP" | "RepoMap" => "read",
        _ => "write",
    }
}

/// 文案尾注：告诉模型下一次该怎么改，不再盲试。
pub(crate) fn r4_kind_hint(kind: &str) -> &'static str {
    if kind == "write" {
        "该目录仅允许只读，检测到写入特征；请改成纯只读动作或换到可写工作区后重试。"
    } else {
        "该目录禁止读取（凭据 / 宿主独占 / 硬红线）；请换路径，不要重试同一目录。"
    }
}

pub(crate) fn r4_finish_preflight(
    name: &str,
    input: &Value,
    worst: Option<r4_zones::Verdict>,
    bypass_tier: bool,
) -> R4Preflight {
    // Batch 2-3：只读类工具（`Read` / `Glob` / `Grep`）的**常规**界外路径直接放行。
    // 为什么：每个跨目录只读都弹一张卡，长期任务会被几十张无意义的审批打断
    // （用户报障）。硬红线不放宽：敏感目录 / `state\` / 系统 hosts 走的是 `Deny`（上面的
    // match 臂）—— 预检直接硬拒，走不到这里；`permissions.json` 的 `outsideRead: deny`
    // 与 `protectedPaths` 也已在进本文时就已把 `Ask` 收紧成 `Deny`。
    let read_like = matches!(
        name,
        "Read"
            | "Glob"
            | "Grep"
            | "ListDir"
            | "CodeOutline"
            | "FindSymbol"
            | "ReadSymbol"
            | "LSP"
            | "RepoMap"
    );
    let kind = r4_action_kind(name, input);
    match worst {
        Some(verdict) if verdict.access == r4_zones::Access::Deny => {
            R4Preflight::Deny(format!(
                "SecurityGuard denied {name} on {} ({}). kind={kind}。{}",
                verdict.target.display(),
                verdict.rule,
                r4_kind_hint(kind)
            ))
        }
        Some(verdict) if verdict.access == r4_zones::Access::Ask => {
            // 完全放行档：常规界外路径直接放行（敏感红线 / 危险命令是 Deny，走不到这里）。
            if bypass_tier && verdict.rule == "r4:file:outside-bound-workspace" {
                return R4Preflight::Allow;
            }
            // Batch 2-3：**非敏感**的工作区外只读直接放行（不弹无意义的跨目录只读卡）。
            if read_like && verdict.rule == "r4:file:outside-bound-workspace" {
                return R4Preflight::Allow;
            }
            R4Preflight::Ask(format!(
                "SecurityGuard requires user confirmation for {name} on {} ({}).",
                verdict.target.display(),
                verdict.rule
            ))
        }
        _ => R4Preflight::Allow,
    }
}

/// 100% 追加式安全审计：只写 `logs/plugins/ai/security-audit.jsonl`（R2 单一真相源）。
///
/// `cache/logs/security-audit.jsonl` 旧镜像已在第六阶段 Wave 0（A-R2-1）废弃。
pub(crate) fn r4_audit(tool: &str, target: &str, rule: &str, decision: &str, exit_code: Option<i32>) {
    let Some(root) = crate::install_root_dir() else {
        return;
    };
    let record = json!({
        "ts": crate::now_ms(),
        "session_id": crate::session_id(),
        "tool": tool,
        "target_canonical": target,
        "matched_rule": rule,
        "decision": decision,
        "sandbox_job_id": "",
        "exit_code": exit_code,
    });
    let Ok(line) = serde_json::to_string(&record) else {
        return;
    };
    let dir = root.join("logs").join("plugins").join("ai");
    let _ = fs::create_dir_all(&dir);
    if let Ok(mut file) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("security-audit.jsonl"))
    {
        let _ = writeln!(file, "{line}");
    }
}

/// 写类工具（Write / Edit / ApplyPatch / NotebookEdit）的统一 R4 硬闸。
pub(crate) fn r4_guard_write(ctx: &Ctx, tool: &str, path: &Path) -> Result<(), String> {
    let (allow, rule, target) = r4_write_decision(ctx, path);
    r4_audit(tool, &target, rule, if allow { "allow" } else { "deny" }, None);
    if allow {
        Ok(())
    } else {
        Err(format!(
            "SecurityGuard denied {tool} on {target} ({rule}). This hard guardrail applies even in \
             fully automatic approval mode: config/ai is read-only, state is host-only, managed \
             market/downloads are immutable, and credential / system paths are never writable."
        ))
    }
}

pub(crate) fn r4_collapse(command: &str) -> String {
    command.split_whitespace().collect::<Vec<_>>().join(" ").to_ascii_lowercase()
}

/// R4 高危命令硬拒（与 `bash_safety` 叠加，不替代它）。
///
/// Batch 2 收口：`bash_safety` 已经覆盖的规则（`format` / `format-volume` / `diskpart` /
/// `cipher /w` / 递归删除 / `net user` 建号 / `schtasks /create` 等）**不再在这里抄第二份**，
/// 这里只保留 `bash_safety` 没有的「提权」「凭据窃取」以及 `clear-disk` / `initialize-disk`。
pub(crate) fn r4_dangerous_command(command: &str) -> Option<&'static str> {
    let lower = r4_collapse(command);
    let normalized = lower.replace('/', "\\");

    // 提权：`bash_safety` 只看到 runas/sudo 这类词，不含「组合式」提权判据。
    if lower.contains("runas ") || lower.contains("runas.exe") {
        return Some("r4:builtin:privilege-escalation-runas");
    }
    if lower.contains("start-process") && lower.contains("-verb runas") {
        return Some("r4:builtin:privilege-escalation-runas");
    }
    if lower.contains("sudo ") {
        return Some("r4:builtin:privilege-escalation-sudo");
    }
    // 凭据窃取：命令行里出现凭据库/私钥指纹（`sensitive_hard_redline` 只管路径，管不到命令行）。
    if normalized.contains("\\.ssh")
        || normalized.contains("\\.aws")
        || normalized.contains("\\.gnupg")
        || normalized.contains("windows\\system32\\config\\sam")
        || normalized.contains("windows\\system32\\config\\security")
        || lower.contains("mimikatz")
        || lower.contains("vaultcmd")
        || lower.contains("cmdkey /list")
        || lower.contains("id_rsa")
        || lower.contains("id_ed25519")
        || lower.contains("id_ecdsa")
        || lower.contains("login data")
        || lower.contains("local state")
    {
        return Some("r4:builtin:credential-access");
    }
    // `bash_safety` 未收录的两个磁盘级 PowerShell cmdlet。
    if lower.contains("clear-disk") || lower.contains("initialize-disk") {
        return Some("r4:builtin:disk-format");
    }
    None
}

/// 命令类工具（Cmd / PowerShell / SandboxExec）的统一 R4 硬闸。
///
/// 路径 token 走与文件类相同的 zone 表；`Ask` 在这里按“已由审批闸放行”处理
/// （未授权的 `Ask` 在 `lib.rs` 的预检阶段就已经被拒）。
pub(crate) fn r4_guard_command(ctx: &Ctx, tool: &str, command: &str) -> Result<(), String> {
    let mut denied: Option<(&'static str, String)> = None;
    let report = crate::bash_safety::analyze(command);
    if let Some(label) = report.dangerous.first() {
        denied = Some(("r4:builtin:dangerous-command", label.clone()));
    } else if let Some(rule) = r4_dangerous_command(command) {
        denied = Some((rule, command.to_string()));
    } else if let Some((path, rule)) = r4_context(ctx)
        .command_paths(command)
        .into_iter()
        .find_map(|path| sensitive_hard_redline(&path).map(|rule| (path, rule)))
    {
        // E8.5：命令里出现 config\ / Modules\ / .ssh 等敏感硬红线 ⇒ 任何档位硬拒。
        denied = Some((rule, path.display().to_string()));
    } else {
        let verdict = r4_context(ctx).classify_command(command);
        if verdict.access == r4_zones::Access::Deny {
            denied = Some((verdict.rule, verdict.target.to_string_lossy().to_string()));
        }
    }

    match denied {
        Some((rule, target)) => {
            r4_audit(tool, &target, rule, "deny", None);
            let kind = if r4_zones::is_write_like_command(command) {
                "write"
            } else {
                "read"
            };
            Err(format!(
                "SecurityGuard denied {tool}: {rule}. kind={kind}。Dangerous commands, credential \
                 access and writes to AI-managed config/state are hard-rejected even in fully \
                 automatic approval mode；{}",
                r4_kind_hint(kind)
            ))
        }
        None => {
            r4_audit(tool, command, "r4:command:checked", "allow", None);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r4_test_ctx(tag: &str) -> Ctx {
        let root = std::env::temp_dir().join(format!("lunac-r4mod-{tag}-{}", std::process::id()));
        let workspace = root.join("workspace");
        let _ = fs::create_dir_all(&workspace);
        Ctx {
            cwd: workspace,
            add_dirs: Vec::new(),
            read_only: false,
            locked: false,
            deny_read_dirs: Vec::new(),
            worktree: std::sync::Arc::new(std::sync::Mutex::new(None)),
            workspace: std::sync::Arc::new(std::sync::Mutex::new(None)),
            plan_phase: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            tool_output: None,
            shell_control: None,
            memory_scope: crate::tools::MemoryScope::Global,
            skill_scope: None,
            read_cache: Default::default(),
            read_seq: Default::default(),
            read_ledger: Default::default(),
            session_allowed_roots: Default::default(),
        }
    }

    /// Batch 2：`2>nul` / `2>$null` / `=>` 这类无害记号不再被当成「写入 D:\Lunac」。
    #[test]
    fn harmless_redirection_commands_pass_preflight() {
        let ctx = r4_test_ctx("redir");
        for command in [
            r"dir /b /s /o-d D:\Lunac\*.log 2>nul",
            r"Get-ChildItem D:\Lunac 2>$null",
            r#"Get-PSDrive | ForEach-Object { "$t => $p" }"#,
        ] {
            let verdict = r4_preflight(&ctx, "PowerShell", &json!({ "command": command }));
            assert!(
                !matches!(verdict, R4Preflight::Deny(_)),
                "{command} 不该被 R4 拒：{verdict:?}"
            );
            let write_like = r4_zones::is_write_like_command(command);
            assert!(
                !write_like,
                "{command} 该被判成只读，实际 is_write_like_command={write_like}"
            );
            assert!(
                r4_action_kind("PowerShell", &json!({ "command": command })) == "read",
                "{command} 该被判成只读，实际 kind={}",
                r4_action_kind("PowerShell", &json!({ "command": command }))
            );
        }
    }

    /// Deny 文案必须带 `kind=write` / `kind=read`，让模型一步改成纯只读动作。
    #[test]
    fn deny_message_carries_action_kind() {
        let ctx = r4_test_ctx("kind");
        // 用硬红线路径（系统凭据 hive），不依赖安装根，跨环境稳定 Deny。
        let secret = r"C:\Windows\System32\config\SAM";
        let write = r4_preflight(&ctx, "Write", &json!({ "file_path": secret }));
        let text = match write {
            R4Preflight::Deny(text) => text,
            other => panic!("敏感硬红线写入必须 Deny：{other:?}"),
        };
        assert!(text.contains("kind=write"), "{text}");
        assert!(text.contains("该目录仅允许只读"), "{text}");

        let read = r4_preflight(&ctx, "Read", &json!({ "file_path": secret }));
        let text = match read {
            R4Preflight::Deny(text) => text,
            other => panic!("敏感硬红线读取必须 Deny：{other:?}"),
        };
        assert!(text.contains("kind=read"), "{text}");
    }

    /// 默认 `JobOnly` 档下，旧 AppContainer 的两条 SandboxExec 审批规则不再弹卡。
    #[test]
    fn default_job_only_skips_legacy_appcontainer_rules() {
        if r4_strict_kernel_sandbox() {
            return; // 显式开了 StrictKernel 的环境不适用本断言
        }
        let ctx = r4_test_ctx("sandbox");
        let verdict = r4_preflight(
            &ctx,
            "SandboxExec",
            &json!({ "command": "echo hi", "mode": "full-access", "network": true }),
        );
        let text = format!("{verdict:?}");
        assert!(!text.contains("full-access-requires-approval"), "{text}");
        assert!(!text.contains("network-requires-bypass"), "{text}");
    }
}
