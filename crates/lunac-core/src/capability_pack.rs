//! 统一手（Hand）铸造厂 + 能力市场（CMD-092，Stage 4A）。
//!
//! 一个 **CapabilityPack** 就是「一份清单 + 一组已校验的依赖文件」：
//!
//! * `capability-pack.json`（`abi: 3`）描述包的身份、作用域、适配器、工具、技能与依赖；
//! * 安装走 **5 步原子事务**：暂存 → 校验（abi / 路径穿越）→ SHA-256 → 冒烟 →
//!   原子换入 `extensions/market/<id>/`（或 `extensions/local/<id>/`）并自动挂载
//!   `Capability` / `Procedure` 节点与有界 `mind_edges`；
//! * **任何一步失败**：暂存目录整体删除，`extensions/` 里 0 个残留文件，
//!   `mind_graph` 里 0 个 `pack:<id>:` 节点；
//! * 卸载 = `mind_graph::detach_prefix("pack:<id>:")` + 删除两个可能的安装目录，
//!   先在一个 SQLite 事务里摘节点 / 边，再清目录，保证 0 悬空边。
//!
//! 网络探测使用仓库里已有的 `reqwest::blocking`（零新增 crate；`Cargo.toml`
//! 里本来就有 `reqwest` 的 `blocking` feature），默认沿用进程的
//! `HTTP_PROXY` / `HTTPS_PROXY` / `NO_PROXY` 配置，因此与宿主其它下载路径同口径。
//! 多镜像竞速用 `std::thread` 分小批并行，每个探测 3 秒硬超时。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::mind_graph::{self, EdgeInput, NodeInput};
use crate::paths;

/// 清单只认这个 ABI；不匹配的包一律拒绝（Dart 侧与 Rust 侧不会静默错配）。
pub const PACK_ABI: u32 = 3;
/// 包清单文件名（大小写敏感；Windows 上 NTFS 默认不区分，但扫描仍按这个写）。
pub const MANIFEST_FILE: &str = "capability-pack.json";

/// 单次安装最多挂载多少节点 / 边：包清单是外部输入，必须硬性有界。
const MAX_MOUNT_NODES: usize = 128;
const MAX_MOUNT_EDGES: usize = 64;
/// 单次镜像竞速最多接受多少个地址。
const MAX_MIRROR_URLS: usize = 32;
/// 每批并行探测的线程数（有界并行，避免一次拉起太多连接）。
const MIRROR_BATCH: usize = 8;
/// 每个镜像的硬超时。
const MIRROR_TIMEOUT: Duration = Duration::from_secs(3);
/// `target_rel` 的最大目录深度。
const MAX_REL_DEPTH: usize = 16;
/// 包 id 的最大长度（同时用于目录名）。
const MAX_PACK_ID_LEN: usize = 64;

// ── 清单数据结构 ──────────────────────────────────────────────────────

/// 一份能力包清单（`capability-pack.json`）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CapabilityPack {
    pub id: String,
    pub name: String,
    pub version: String,
    /// 必须等于 [`PACK_ABI`]（3）。
    pub abi: u32,
    /// `market`（市场安装）或 `foundry`（本地铸造 / 手写能力）。
    pub source: String,
    /// `ai` / `pet` / `global`。
    pub scope: String,
    #[serde(default)]
    pub adapter: Option<AppAdapterSpec>,
    #[serde(default)]
    pub tools: Vec<PackToolSpec>,
    #[serde(default)]
    pub skills: Vec<PackSkillSpec>,
    /// 这台能力糅合的记忆命名空间标签（`capability` = 技能 + 工具 + 记忆的组合单元）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub memory_namespaces: Vec<String>,
    #[serde(default)]
    pub dependencies: Vec<PackDepSpec>,
}

/// 应用适配器：告诉手（Hand）优先用哪条通道接管一个外部应用。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AppAdapterSpec {
    #[serde(default)]
    pub process_names: Vec<String>,
    #[serde(default)]
    pub window_title_patterns: Vec<String>,
    #[serde(default = "default_preferred_tier")]
    pub preferred_tier: String,
    #[serde(default)]
    pub safety_redlines: Vec<String>,
}

/// 一个可被 AI 调用的工具声明。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PackToolSpec {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// `read_only` / `reversible_write` / `irreversible_external`。
    pub effect_class: String,
}

/// 一个 Procedure 形式的技能声明。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PackSkillSpec {
    pub key: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub summary: String,
}

/// 一个随包安装的依赖文件（可多镜像、必须 SHA-256）。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PackDepSpec {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub urls: Vec<String>,
    pub sha256: String,
    pub target_rel: String,
    #[serde(default)]
    pub smoke_args: Vec<String>,
}

fn default_preferred_tier() -> String {
    "uia".to_string()
}

// ── 安装 / 卸载回执 ──────────────────────────────────────────────────

/// 一次成功安装的完整回执（FFI 把它转成 JSON 给 Dart）。
#[derive(Clone, Debug, Serialize)]
pub struct InstallReceipt {
    pub id: String,
    pub name: String,
    pub version: String,
    pub source: String,
    pub scope: String,
    pub target_dir: String,
    pub dependencies_verified: usize,
    pub nodes_mounted: usize,
    pub edges_mounted: usize,
}

impl InstallReceipt {
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| json!({}))
    }
}

/// 一次成功卸载的回执。
#[derive(Clone, Debug, Serialize)]
pub struct UninstallReceipt {
    pub id: String,
    pub nodes_removed: usize,
    pub edges_removed: usize,
    pub dirs_removed: Vec<String>,
}

impl UninstallReceipt {
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or_else(|_| json!({}))
    }
}

// ── 镜像竞速 ──────────────────────────────────────────────────────────

/// 单个镜像的探测结果（公开给 FFI / 单测断言）。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MirrorProbeResult {
    pub url: String,
    pub latency_ms: u64,
    pub ok: bool,
}

/// 纯函数排序：健康镜像按延迟升序在前，失败 / 超时镜像全部推到最后。
///
/// 同延迟用 URL 字典序兜底，保证结果与输入顺序无关、完全确定。
pub fn rank_mirror_probes(mut probes: Vec<MirrorProbeResult>) -> Vec<MirrorProbeResult> {
    probes.sort_by(|a, b| {
        b.ok.cmp(&a.ok)
            .then_with(|| {
                if a.ok && b.ok {
                    a.latency_ms.cmp(&b.latency_ms)
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .then_with(|| a.url.cmp(&b.url))
    });
    probes
}

/// 解析 FFI 传入的镜像地址：接受 JSON 数组，或 `{"urls": [...]}` 对象。
///
/// 也接受一个裸 `http(s)://` 地址（方便设置页只填一条自定义镜像）。返回去重后的
/// 列表，每个地址都必须是 http / https。
pub fn parse_mirror_urls(raw: &str) -> Result<Vec<String>, String> {
    let trimmed = raw.trim().trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return Err("镜像地址列表为空".to_string());
    }
    let mut urls: Vec<String> = Vec::new();
    match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Array(items)) => {
            for item in items {
                if let Some(url) = item.as_str() {
                    urls.push(url.to_string());
                } else {
                    return Err("镜像地址数组里只能放字符串".to_string());
                }
            }
        }
        Ok(Value::Object(object)) => {
            let items = object
                .get("urls")
                .and_then(Value::as_array)
                .ok_or_else(|| "镜像请求对象缺少 urls 数组".to_string())?;
            for item in items {
                if let Some(url) = item.as_str() {
                    urls.push(url.to_string());
                } else {
                    return Err("urls 数组里只能放字符串".to_string());
                }
            }
        }
        Ok(_) => return Err("镜像地址必须是 JSON 数组或包含 urls 数组的对象".to_string()),
        Err(_) if trimmed.starts_with("http://") || trimmed.starts_with("https://") => {
            urls.push(trimmed.to_string());
        }
        Err(error) => return Err(format!("镜像请求不是合法 JSON：{error}")),
    }

    let mut seen = HashSet::new();
    let mut unique = Vec::new();
    for url in urls {
        let url = url.trim().to_string();
        if url.is_empty() {
            continue;
        }
        if unique.len() >= MAX_MIRROR_URLS {
            return Err(format!("镜像地址最多 {MAX_MIRROR_URLS} 个"));
        }
        let parsed =
            reqwest::Url::parse(&url).map_err(|_| format!("镜像地址格式不正确：{url}"))?;
        if parsed.scheme() != "http" && parsed.scheme() != "https" {
            return Err(format!("镜像地址只允许 http / https：{url}"));
        }
        if seen.insert(url.clone()) {
            unique.push(url);
        }
    }
    if unique.is_empty() {
        return Err("镜像地址列表为空".to_string());
    }
    Ok(unique)
}

/// 有界并行竞速：每批最多 [`MIRROR_BATCH`] 个线程，每个 3 秒硬超时。
///
/// 返回结果已按 [`rank_mirror_probes`] 排序（最快健康镜像在第一个）。
pub fn race_mirrors(urls: &[String]) -> Vec<MirrorProbeResult> {
    let mut seen = HashSet::new();
    let unique: Vec<String> = urls
        .iter()
        .map(|url| url.trim().to_string())
        .filter(|url| !url.is_empty())
        .filter(|url| seen.insert(url.clone()))
        .take(MAX_MIRROR_URLS)
        .collect();

    let mut results: Vec<MirrorProbeResult> = Vec::with_capacity(unique.len());
    for batch in unique.chunks(MIRROR_BATCH) {
        let handles: Vec<_> = batch
            .iter()
            .cloned()
            .map(|url| std::thread::spawn(move || probe_mirror(&url, MIRROR_TIMEOUT)))
            .collect();
        for (index, handle) in handles.into_iter().enumerate() {
            match handle.join() {
                Ok(result) => results.push(result),
                Err(_) => results.push(MirrorProbeResult {
                    url: batch[index].clone(),
                    latency_ms: MIRROR_TIMEOUT.as_millis() as u64,
                    ok: false,
                }),
            }
        }
    }
    rank_mirror_probes(results)
}

/// FFI 入口：`raw` 是地址 JSON，返回 `{ok,results,error}`。
pub fn race_mirrors_json(raw: &str) -> String {
    match parse_mirror_urls(raw) {
        Ok(urls) => {
            let results = race_mirrors(&urls);
            json!({ "ok": true, "results": results, "error": "" }).to_string()
        }
        Err(reason) => json!({ "ok": false, "results": [], "error": reason }).to_string(),
    }
}

fn probe_mirror(url: &str, timeout: Duration) -> MirrorProbeResult {
    let started = Instant::now();
    let client = reqwest::blocking::Client::builder()
        .timeout(timeout)
        .connect_timeout(timeout)
        .redirect(reqwest::redirect::Policy::limited(5))
        .build();
    let ok = match client {
        Ok(client) => match client.head(url).send() {
            Ok(response) => response.status().is_success() || response.status().is_redirection(),
            Err(_) => false,
        },
        Err(_) => false,
    };
    MirrorProbeResult {
        url: url.to_string(),
        latency_ms: started.elapsed().as_millis() as u64,
        ok,
    }
}

// ── 校验 ──────────────────────────────────────────────────────────────

/// 包 id 同时是安装目录名，必须是单段安全名字（不含分隔符 / 盘符 / `..`）。
pub fn validate_pack_id(id: &str) -> Result<(), String> {
    let id = id.trim();
    if id.is_empty() {
        return Err("包 id 不能为空".to_string());
    }
    if id.len() > MAX_PACK_ID_LEN {
        return Err(format!("包 id 过长（最多 {MAX_PACK_ID_LEN} 字符）"));
    }
    if id == "." || id == ".." || id.starts_with('.') {
        return Err(format!("非法包 id: {id}"));
    }
    if !id
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.')
    {
        return Err(format!("包 id 只允许字母 / 数字 / `-` / `_` / `.`：{id}"));
    }
    Ok(())
}

/// 校验整份清单：ABI、来源、作用域、适配器、工具、技能、依赖路径与哈希。
pub fn validate_pack(pack: &CapabilityPack) -> Result<(), String> {
    validate_pack_id(&pack.id)?;
    if pack.abi != PACK_ABI {
        return Err(format!(
            "能力包 ABI 不兼容：清单是 {}，本宿主只接受 {PACK_ABI}",
            pack.abi
        ));
    }
    if pack.name.trim().is_empty() {
        return Err("包 name 不能为空".to_string());
    }
    if pack.version.trim().is_empty() {
        return Err("包 version 不能为空".to_string());
    }
    if !matches!(pack.source.trim(), "market" | "foundry") {
        return Err(format!(
            "未知来源: {}（只允许 market / foundry）",
            pack.source
        ));
    }
    if !matches!(pack.scope.trim(), "ai" | "pet" | "global") {
        return Err(format!(
            "未知作用域: {}（只允许 ai / pet / global）",
            pack.scope
        ));
    }
    if let Some(adapter) = &pack.adapter {
        let tier = adapter.preferred_tier.trim();
        if !matches!(tier, "protocol" | "uia" | "cdp" | "vision") {
            return Err(format!(
                "未知 preferred_tier: {tier}（只允许 protocol / uia / cdp / vision）"
            ));
        }
    }
    for tool in &pack.tools {
        if tool.name.trim().is_empty() {
            return Err("工具 name 不能为空".to_string());
        }
        if !mind_graph::EFFECT_CLASSES.contains(&tool.effect_class.as_str()) {
            return Err(format!("未知工具副作用等级: {}", tool.effect_class));
        }
    }
    for skill in &pack.skills {
        if skill.key.trim().is_empty() {
            return Err("技能 key 不能为空".to_string());
        }
    }
    for dep in &pack.dependencies {
        if safe_relative(&dep.target_rel).is_none() {
            return Err(format!(
                "依赖 {} 的 target_rel 非法（禁止 `..` / 绝对路径 / 盘符）：{}",
                dep.name, dep.target_rel
            ));
        }
        if !is_sha256_hex(&dep.sha256) {
            return Err(format!(
                "依赖 {} 的 sha256 非法（必须是 64 位十六进制）",
                dep.name
            ));
        }
    }
    Ok(())
}

/// 把清单里的相对路径规范成安全路径；任何越界（`..` / 绝对路径 / 盘符 /
/// 以空格或点结尾的 Windows 怪异段）都返回 `None`。
fn safe_relative(raw: &str) -> Option<PathBuf> {
    let unified = raw.trim().replace('\\', "/");
    if unified.is_empty()
        || unified.starts_with('/')
        || unified.contains(':')
        || unified.contains('\0')
    {
        return None;
    }
    let mut out = PathBuf::new();
    let mut depth = 0usize;
    for segment in unified.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return None;
        }
        if segment.ends_with(' ') || segment.ends_with('.') {
            return None;
        }
        out.push(segment);
        depth += 1;
        if depth > MAX_REL_DEPTH {
            return None;
        }
    }
    Some(out)
}

fn is_sha256_hex(raw: &str) -> bool {
    let raw = raw.trim();
    raw.len() == 64 && raw.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

// ── 安装（5 步原子事务） ──────────────────────────────────────────────

/// 从本地目录安装一个能力包。
///
/// 5 步：暂存到 `paths::staging_cache_dir(root)` → 校验清单与路径 → 逐文件
/// SHA-256 → 冒烟（存在且非空）→ 原子换入 `extensions/{market,local}/<id>/`
/// 并挂载认知图。任何 `Err` 都意味着暂存已清空、`extensions/` 无残留、
/// `pack:<id>:` 前缀下无节点。
pub fn install_pack_from_dir(root: &Path, source_dir: &Path) -> Result<InstallReceipt, String> {
    if !source_dir.is_dir() {
        return Err(format!("能力包源目录不存在: {}", source_dir.display()));
    }
    let source_manifest = source_dir.join(MANIFEST_FILE);
    let raw_header = fs::read_to_string(&source_manifest)
        .map_err(|error| format!("读取能力包清单失败（{}）: {error}", source_manifest.display()))?;
    let header: CapabilityPack = serde_json::from_str(raw_header.trim_start_matches('\u{feff}'))
        .map_err(|error| format!("能力包清单不是合法 JSON：{error}"))?;
    validate_pack_id(&header.id)?;

    let tx = next_tx();
    let staging = paths::staging_cache_dir(root).join(format!("{}-{tx}", header.id));
    let backup = paths::staging_cache_dir(root).join(format!(".previous-{}-{tx}", header.id));
    let mut installed_dir: Option<PathBuf> = None;

    let outcome = (|| -> Result<InstallReceipt, String> {
        // Step 1: 暂存（复制到 cache/staging，绝不在 extensions/ 里半成品）。
        fs::create_dir_all(&staging)
            .map_err(|error| format!("创建暂存目录失败（{}）: {error}", staging.display()))?;
        copy_dir_all(source_dir, &staging)?;

        // Step 2: 以暂存副本为准重新解析并完整校验（防 TOCTOU）。
        let staged_text = fs::read_to_string(staging.join(MANIFEST_FILE))
            .map_err(|error| format!("暂存清单读取失败: {error}"))?;
        let pack: CapabilityPack = serde_json::from_str(staged_text.trim_start_matches('\u{feff}'))
            .map_err(|error| format!("暂存清单不是合法 JSON：{error}"))?;
        validate_pack(&pack)?;
        if pack.id != header.id {
            return Err("清单在复制过程中被改动（id 不一致）".to_string());
        }

        // Step 3: 强制 SHA-256 校验所有声明的依赖文件。
        let dependencies_verified = verify_dependencies(&staging, &pack)?;

        // Step 4: 冒烟检查（清单 + 依赖文件存在且非空）。
        smoke_check(&staging, &pack)?;

        // Step 5a: 原子换入。已有同 id 安装先挪到同一个 staging 卷里的备份，
        // rename 在同一卷内是原子的；换入失败则把备份挪回去。
        let destination = pack_install_dir(root, &pack);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("创建扩展目录失败（{}）: {error}", parent.display()))?;
        }
        let had_previous = destination.exists();
        if had_previous {
            remove_path(&backup);
            fs::rename(&destination, &backup).map_err(|error| {
                format!(
                    "备份旧版本失败（{} -> {}）: {error}",
                    destination.display(),
                    backup.display()
                )
            })?;
        }
        if let Err(error) = fs::rename(&staging, &destination) {
            if had_previous {
                restore_backup(&backup, &destination);
            }
            return Err(format!(
                "原子换入失败（{} -> {}）: {error}",
                staging.display(),
                destination.display()
            ));
        }
        installed_dir = Some(destination.clone());

        // Step 5b: 自动挂载 Capability / Procedure 节点 + 有界 mind_edges。
        let (nodes_mounted, edges_mounted) = match mount_pack(root, &pack) {
            Ok(counts) => counts,
            Err(reason) => {
                // 图挂载失败也属于事务失败：目录回滚 + 图前缀清空。
                remove_path(&destination);
                installed_dir = None;
                if had_previous {
                    restore_backup(&backup, &destination);
                }
                return Err(reason);
            }
        };

        // 成功：旧版本备份可以丢了。
        remove_path(&backup);

        Ok(InstallReceipt {
            id: pack.id.clone(),
            name: pack.name.clone(),
            version: pack.version.clone(),
            source: pack.source.clone(),
            scope: pack.scope.clone(),
            target_dir: destination.to_string_lossy().to_string(),
            dependencies_verified,
            nodes_mounted,
            edges_mounted,
        })
    })();

    if outcome.is_err() {
        // 回滚不变量：暂存、备份、半成品目录、`pack:<id>:` 图节点全部清掉。
        remove_path(&staging);
        remove_path(&backup);
        if let Some(path) = installed_dir {
            remove_path(&path);
        }
        let _ = mind_graph::detach_prefix(root, &format!("pack:{}:", header.id));
    }
    outcome
}

/// 市场包进 `extensions/market/<id>`，铸造包进 `extensions/local/<id>`。
fn pack_install_dir(root: &Path, pack: &CapabilityPack) -> PathBuf {
    if pack.source.trim() == "foundry" {
        paths::ai_extensions_dir(root).join(pack.id.trim())
    } else {
        paths::plugin_dir(root, pack.id.trim())
    }
}

/// 逐依赖读文件、算 SHA-256、比对清单（大小写不敏感）。
fn verify_dependencies(staging: &Path, pack: &CapabilityPack) -> Result<usize, String> {
    for dependency in &pack.dependencies {
        let relative = safe_relative(&dependency.target_rel)
            .ok_or_else(|| format!("依赖路径非法: {}", dependency.target_rel))?;
        let file = staging.join(&relative);
        if !file.is_file() {
            return Err(format!(
                "依赖 {} 缺失（{}）",
                dependency.name,
                file.display()
            ));
        }
        let bytes = fs::read(&file)
            .map_err(|error| format!("读取依赖失败（{}）: {error}", file.display()))?;
        let actual = sha256_hex(&bytes);
        let expected = dependency.sha256.trim();
        if !actual.eq_ignore_ascii_case(expected) {
            return Err(format!(
                "依赖 {} SHA-256 不匹配（期望 {expected}，实际 {actual}）",
                dependency.name
            ));
        }
    }
    Ok(pack.dependencies.len())
}

/// 冒烟：清单本身与每个依赖文件都必须存在且非空。
fn smoke_check(staging: &Path, pack: &CapabilityPack) -> Result<(), String> {
    let manifest = staging.join(MANIFEST_FILE);
    let manifest_len = fs::metadata(&manifest)
        .map_err(|error| format!("冒烟检查：清单不可读（{}）: {error}", manifest.display()))?
        .len();
    if manifest_len == 0 {
        return Err("冒烟检查：清单为空文件".to_string());
    }
    for dependency in &pack.dependencies {
        let relative = safe_relative(&dependency.target_rel)
            .ok_or_else(|| format!("依赖路径非法: {}", dependency.target_rel))?;
        let file = staging.join(&relative);
        let len = fs::metadata(&file)
            .map_err(|error| format!("冒烟检查：依赖不可读（{}）: {error}", file.display()))?
            .len();
        if len == 0 {
            return Err(format!("冒烟检查：依赖 {} 是空文件", dependency.name));
        }
    }
    Ok(())
}

fn restore_backup(backup: &Path, destination: &Path) {
    if backup.exists() {
        remove_path(destination);
        let _ = fs::rename(backup, destination);
    }
}

fn copy_dir_all(source: &Path, destination: &Path) -> Result<(), String> {
    fs::create_dir_all(destination)
        .map_err(|error| format!("创建目录失败（{}）: {error}", destination.display()))?;
    let entries = fs::read_dir(source)
        .map_err(|error| format!("读取目录失败（{}）: {error}", source.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("读取目录项失败: {error}"))?;
        let file_type = entry
            .file_type()
            .map_err(|error| format!("读取文件类型失败: {error}"))?;
        let from = entry.path();
        let to = destination.join(entry.file_name());
        if file_type.is_symlink() {
            return Err(format!("能力包内不允许符号链接: {}", from.display()));
        }
        if file_type.is_dir() {
            copy_dir_all(&from, &to)?;
        } else if file_type.is_file() {
            fs::copy(&from, &to).map_err(|error| {
                format!("复制文件失败（{} -> {}）: {error}", from.display(), to.display())
            })?;
        }
    }
    Ok(())
}

fn remove_path(path: &Path) {
    if path.is_dir() {
        let _ = fs::remove_dir_all(path);
    } else if path.exists() {
        let _ = fs::remove_file(path);
    }
}

fn next_tx() -> String {
    static TX_SEQ: AtomicU64 = AtomicU64::new(0);
    format!(
        "{}-{}",
        crate::cron::now_ms(),
        TX_SEQ.fetch_add(1, Ordering::Relaxed)
    )
}

// ── 安装后的认知图挂载 ────────────────────────────────────────────────

fn mount_pack(root: &Path, pack: &CapabilityPack) -> Result<(usize, usize), String> {
    let prefix = format!("pack:{}:", pack.id);
    let scope = pack.scope.trim().to_string();
    let mut node_ids: Vec<String> = Vec::new();
    let mut tool_nodes: Vec<String> = Vec::new();
    let mut skill_nodes: Vec<String> = Vec::new();

    let pack_node_id = format!("{prefix}pack");
    let mut pack_node = NodeInput::new(
        pack_node_id.clone(),
        "capability",
        scope.clone(),
        pack.name.clone(),
        json!({
            "pack": pack.id,
            "version": pack.version,
            "source": pack.source,
            "tools": pack.tools.iter().map(|tool| tool.name.clone()).collect::<Vec<_>>(),
            "skills": pack.skills.iter().map(|skill| skill.key.clone()).collect::<Vec<_>>(),
        })
        .to_string(),
    );
    pack_node.effect_class = strongest_effect(pack);
    mind_graph::upsert_node(root, &pack_node)
        .map_err(|reason| format!("挂载能力包节点失败: {reason}"))?;
    node_ids.push(pack_node_id.clone());

    for tool in pack.tools.iter().take(MAX_MOUNT_NODES) {
        let node_id = format!("{prefix}cap:{}", sanitize_segment(&tool.name));
        if node_ids.contains(&node_id) {
            continue;
        }
        if node_ids.len() >= MAX_MOUNT_NODES {
            break;
        }
        let mut node = NodeInput::new(
            node_id.clone(),
            "capability",
            scope.clone(),
            if tool.description.trim().is_empty() {
                tool.name.clone()
            } else {
                tool.description.clone()
            },
            json!({
                "pack": pack.id,
                "tool": tool.name,
                "description": tool.description,
                "effect_class": tool.effect_class,
            })
            .to_string(),
        );
        node.effect_class = tool.effect_class.clone();
        mind_graph::upsert_node(root, &node)
            .map_err(|reason| format!("挂载能力节点 {} 失败: {reason}", tool.name))?;
        node_ids.push(node_id.clone());
        tool_nodes.push(node_id);
    }

    for skill in pack.skills.iter().take(MAX_MOUNT_NODES) {
        let node_id = format!("{prefix}proc:{}", sanitize_segment(&skill.key));
        if node_ids.contains(&node_id) {
            continue;
        }
        if node_ids.len() >= MAX_MOUNT_NODES {
            break;
        }
        let title = if skill.title.trim().is_empty() {
            skill.key.clone()
        } else {
            skill.title.clone()
        };
        let node = NodeInput::new(
            node_id.clone(),
            "procedure",
            scope.clone(),
            title,
            json!({
                "pack": pack.id,
                "skill": skill.key,
                "summary": skill.summary,
            })
            .to_string(),
        );
        mind_graph::upsert_node(root, &node)
            .map_err(|reason| format!("挂载过程节点 {} 失败: {reason}", skill.key))?;
        node_ids.push(node_id.clone());
        skill_nodes.push(node_id);
    }

    // 有界边：工具 / 技能都 `derived_from` 包节点；技能再最多连到工具，
    // 总数硬性不超过 MAX_MOUNT_EDGES。所有 id 都带 `pack:<id>:` 前缀，
    // 卸载时一个 detach_prefix 全清。
    let mut edges = 0usize;
    for node_id in &tool_nodes {
        push_pack_edge(root, &prefix, &mut edges, node_id, &pack_node_id, "derived_from")?;
    }
    for node_id in &skill_nodes {
        push_pack_edge(root, &prefix, &mut edges, node_id, &pack_node_id, "derived_from")?;
    }
    for skill_id in &skill_nodes {
        for tool_id in &tool_nodes {
            if edges >= MAX_MOUNT_EDGES {
                break;
            }
            push_pack_edge(root, &prefix, &mut edges, skill_id, tool_id, "used_tool")?;
        }
    }

    Ok((node_ids.len(), edges))
}

fn push_pack_edge(
    root: &Path,
    prefix: &str,
    edges: &mut usize,
    from: &str,
    to: &str,
    kind: &str,
) -> Result<(), String> {
    if *edges >= MAX_MOUNT_EDGES {
        return Ok(());
    }
    let edge_id = format!("{prefix}edge:{}", *edges);
    let edge = EdgeInput::new(edge_id, from, to, kind);
    mind_graph::upsert_edge(root, &edge)
        .map_err(|reason| format!("挂载包认知边失败: {reason}"))?;
    *edges += 1;
    Ok(())
}

fn strongest_effect(pack: &CapabilityPack) -> String {
    let mut strongest = "read_only";
    for tool in &pack.tools {
        let rank = effect_rank(&tool.effect_class);
        if rank > effect_rank(strongest) {
            strongest = match rank {
                2 => "irreversible_external",
                1 => "reversible_write",
                _ => "read_only",
            };
        }
    }
    strongest.to_string()
}

fn effect_rank(effect_class: &str) -> u8 {
    match effect_class {
        "irreversible_external" => 2,
        "reversible_write" => 1,
        _ => 0,
    }
}

fn sanitize_segment(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.trim().chars().take(48) {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        out.push_str("item");
    }
    out
}

// ── 卸载 / 列表 ───────────────────────────────────────────────────────

/// 原子卸载：先在一个 SQLite 事务里摘掉 `pack:<id>:` 前缀下的节点与边，
/// 再删除 `extensions/market/<id>` 与 `extensions/local/<id>`（存在哪个删哪个）。
pub fn uninstall_pack(root: &Path, id: &str) -> Result<UninstallReceipt, String> {
    validate_pack_id(id)?;
    let prefix = format!("pack:{}:", id.trim());
    let report = mind_graph::detach_prefix(root, &prefix)?;

    let mut dirs_removed = Vec::new();
    for directory in [
        paths::plugin_dir(root, id.trim()),
        paths::ai_extensions_dir(root).join(id.trim()),
    ] {
        if directory.is_dir() {
            fs::remove_dir_all(&directory).map_err(|error| {
                format!("删除能力包目录失败（{}）: {error}", directory.display())
            })?;
            dirs_removed.push(directory.to_string_lossy().to_string());
        }
    }
    Ok(UninstallReceipt {
        id: id.trim().to_string(),
        nodes_removed: report.nodes_removed,
        edges_removed: report.edges_removed,
        dirs_removed,
    })
}

/// 扫描两个安装桶，返回所有通过校验的包清单。
///
/// 返回 `{ok,packs,error}`；`packs[]` 是完整清单字段 + `bucket` / `target_dir`。
pub fn list_packs_json(root: &Path) -> String {
    let buckets = [
        ("market", paths::plugins_dir(root)),
        ("local", paths::ai_extensions_dir(root)),
    ];
    let mut packs: Vec<Value> = Vec::new();
    for (bucket, directory) in buckets {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        let mut candidates: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
            .map(|entry| entry.path())
            .collect();
        candidates.sort();
        for candidate in candidates {
            let manifest_path = candidate.join(MANIFEST_FILE);
            let Ok(text) = fs::read_to_string(&manifest_path) else {
                continue;
            };
            let Ok(pack) = serde_json::from_str::<CapabilityPack>(text.trim_start_matches('\u{feff}'))
            else {
                continue;
            };
            if validate_pack(&pack).is_err() {
                continue;
            }
            let mut value = serde_json::to_value(&pack).unwrap_or(Value::Null);
            if let Value::Object(object) = &mut value {
                object.insert("bucket".to_string(), json!(bucket));
                object.insert(
                    "target_dir".to_string(),
                    json!(candidate.to_string_lossy().to_string()),
                );
            }
            packs.push(value);
        }
    }
    packs.sort_by(|left, right| {
        let left_id = left.get("id").and_then(Value::as_str).unwrap_or("");
        let right_id = right.get("id").and_then(Value::as_str).unwrap_or("");
        left_id
            .cmp(right_id)
            .then_with(|| {
                left.get("bucket")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .cmp(right.get("bucket").and_then(Value::as_str).unwrap_or(""))
            })
    });
    json!({ "ok": true, "packs": packs, "error": "" }).to_string()
}

// ── 「编排 / 新建能力」：用户自组的能力组合（`config/ai/abilities.json`）──
//
// 一条能力 = 技能 + 工具 + 记忆命名空间的组合单元。能力包是「装进来的」，
// 这里是「自己拼的」：勾选已有技能 / 工具 / 记忆命名空间标签，落盘成一条组合。
// 它不改动任何技能 / 工具文件，只登记这层组合关系（与外部技能登记表同一条纪律：
// 用户资产原样保留，不复制、不改写）。

/// 自组能力组合的落盘文件名（与 `routing.json` / `mcp.json` 同目录）。
pub const ABILITIES_FILE: &str = "abilities.json";

/// 单条组合最多勾多少项（界面是标签勾选，不该无限长）。
const MAX_ABILITY_ITEMS: usize = 64;
/// 单条组合名字最长多少字符。
const MAX_ABILITY_NAME_CHARS: usize = 64;

pub fn abilities_path(root: &Path) -> PathBuf {
    paths::config_write_path(root, "ai", ABILITIES_FILE)
}

fn ability_entries(root: &Path) -> Vec<Value> {
    let text = fs::read_to_string(abilities_path(root)).unwrap_or_default();
    let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let Some(items) = parsed.get("abilities").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let id = item.get("id").and_then(Value::as_str)?.trim().to_string();
            if id.is_empty() {
                return None;
            }
            let list = |key: &str| -> Vec<String> {
                item.get(key)
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|entry| entry.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default()
            };
            Some(json!({
                "id": id,
                "name": item.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                "description": item
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                "skills": list("skills"),
                "tools": list("tools"),
                "memoryNamespaces": list("memoryNamespaces"),
            }))
        })
        .collect()
}

fn write_abilities(root: &Path, entries: &[Value]) -> Result<(), String> {
    let text = serde_json::to_string_pretty(&json!({ "abilities": entries }))
        .map_err(|error| format!("序列化能力组合失败：{error}"))?;
    let path = abilities_path(root);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("创建配置目录失败（{}）：{error}", parent.display()))?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text).map_err(|error| format!("写不进 {}：{error}", tmp.display()))?;
    fs::rename(&tmp, &path).map_err(|error| format!("替换 {} 失败：{error}", path.display()))?;
    Ok(())
}

/// 能力组合快照：`{ok, abilities[], error}`。
pub fn abilities_json(root: &Path) -> String {
    json!({ "ok": true, "abilities": ability_entries(root), "error": "" }).to_string()
}

/// 写请求：`action` = `save`（新建 / 覆盖一条组合）/ `delete`。
pub fn abilities_save(root: &Path, request: &Value) -> Result<(), String> {
    let action = request
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("save");
    let mut entries = ability_entries(root);
    match action {
        "save" => {
            let name = request
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if name.is_empty() {
                return Err("能力名称不能为空".to_string());
            }
            if name.chars().count() > MAX_ABILITY_NAME_CHARS {
                return Err(format!("能力名称过长（上限 {MAX_ABILITY_NAME_CHARS} 字符）"));
            }
            let collect = |key: &str| -> Vec<String> {
                request
                    .get(key)
                    .and_then(Value::as_array)
                    .map(|items| {
                        let mut out: Vec<String> = Vec::new();
                        for item in items {
                            let Some(text) = item.as_str().map(str::trim) else {
                                continue;
                            };
                            if !text.is_empty() && !out.iter().any(|entry| entry == text) {
                                out.push(text.to_string());
                            }
                            if out.len() >= MAX_ABILITY_ITEMS {
                                break;
                            }
                        }
                        out
                    })
                    .unwrap_or_default()
            };
            let skills = collect("skills");
            let tools = collect("tools");
            let memory_namespaces = collect("memoryNamespaces");
            if skills.is_empty() && tools.is_empty() && memory_namespaces.is_empty() {
                return Err("至少要勾选一个技能、工具或记忆命名空间".to_string());
            }
            let id = request
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("ability-{}", next_tx()));
            let fresh = json!({
                "id": id,
                "name": name,
                "description": request
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                "skills": skills,
                "tools": tools,
                "memoryNamespaces": memory_namespaces,
            });
            match entries
                .iter_mut()
                .find(|entry| entry.get("id").and_then(Value::as_str) == Some(id.as_str()))
            {
                Some(existing) => *existing = fresh,
                None => entries.push(fresh),
            }
        }
        "delete" => {
            let id = request
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .ok_or_else(|| "缺少要删除的能力 id".to_string())?;
            entries.retain(|entry| entry.get("id").and_then(Value::as_str) != Some(id));
        }
        other => return Err(format!("未知操作 {other}（只支持 save / delete）")),
    }
    write_abilities(root, &entries)
}

/// 诊断 / 单测用：返回 `pack:<id>:` 前缀下的节点数与边数（表不存在时为 0）。
pub fn graph_counts(root: &Path, id: &str) -> (usize, usize) {
    let path = crate::library::db_path(root);
    let Ok(connection) = rusqlite::Connection::open(path) else {
        return (0, 0);
    };
    let prefix = format!("pack:{}:", id.trim());
    let len = prefix.chars().count() as i64;
    let nodes = connection
        .query_row(
            "SELECT COUNT(*) FROM mind_nodes WHERE substr(id, 1, ?2) = ?1",
            rusqlite::params![prefix, len],
            |row| row.get::<_, i64>(0),
        )
        .unwrap_or(0);
    let edges = connection
        .query_row(
            "SELECT COUNT(*) FROM mind_edges WHERE substr(id, 1, ?2) = ?1",
            rusqlite::params![prefix, len],
            |row| row.get::<_, i64>(0),
        )
        .unwrap_or(0);
    (nodes.max(0) as usize, edges.max(0) as usize)
}

// ── 单测 ──────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::sync::atomic::{AtomicU32, Ordering};

    static TEST_SEQ: AtomicU32 = AtomicU32::new(0);

    fn temp_root(tag: &str) -> PathBuf {
        let seq = TEST_SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "lunac-capability-pack-{}-{seq}-{tag}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        root
    }

    fn manifest_value(id: &str, source: &str, sha256: &str) -> Value {
        json!({
            "id": id,
            "name": "Demo Hand",
            "version": "1.0.0",
            "abi": PACK_ABI,
            "source": source,
            "scope": "ai",
            "adapter": {
                "process_names": ["demo.exe"],
                "window_title_patterns": ["Demo*"],
                "preferred_tier": "uia",
                "safety_redlines": ["never delete user files"]
            },
            "tools": [
                { "name": "demo.read", "description": "read demo state", "effect_class": "read_only" },
                { "name": "demo.write", "description": "write demo state", "effect_class": "reversible_write" }
            ],
            "skills": [
                { "key": "demo-skill", "title": "Demo Skill", "summary": "does the demo" }
            ],
            "dependencies": [
                {
                    "name": "engine",
                    "urls": ["https://example.com/engine.bin"],
                    "sha256": sha256,
                    "target_rel": "runtime/engine.bin",
                    "smoke_args": []
                }
            ]
        })
    }

    fn write_pack_source(
        root: &Path,
        id: &str,
        source: &str,
        asset: &[u8],
        sha_override: Option<&str>,
    ) -> PathBuf {
        let source_dir = root.join(format!("src-{id}"));
        fs::create_dir_all(source_dir.join("runtime")).unwrap();
        fs::write(source_dir.join("runtime").join("engine.bin"), asset).unwrap();
        let sha = sha_override
            .map(str::to_string)
            .unwrap_or_else(|| sha256_hex(asset));
        let manifest = manifest_value(id, source, &sha);
        fs::write(
            source_dir.join(MANIFEST_FILE),
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();
        source_dir
    }

    fn staging_entries(root: &Path) -> usize {
        fs::read_dir(paths::staging_cache_dir(root))
            .map(|entries| entries.count())
            .unwrap_or(0)
    }

    fn dangling_edges(root: &Path) -> i64 {
        let Ok(connection) = rusqlite::Connection::open(crate::library::db_path(root)) else {
            return 0;
        };
        connection
            .query_row(
                "SELECT COUNT(*) FROM mind_edges
                  WHERE src_id NOT IN (SELECT id FROM mind_nodes)
                     OR dst_id NOT IN (SELECT id FROM mind_nodes)",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0)
    }

    fn cleanup(root: &Path) {
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn manifest_abi_3_parses_and_validates() {
        let value = manifest_value("demo-pack", "market", &sha256_hex(b"engine"));
        let pack: CapabilityPack = serde_json::from_value(value).unwrap();
        assert_eq!(pack.abi, PACK_ABI);
        assert_eq!(pack.source, "market");
        assert_eq!(pack.tools.len(), 2);
        validate_pack(&pack).expect("合法清单必须通过");
    }

    #[test]
    fn manifest_with_wrong_abi_is_rejected() {
        let mut value = manifest_value("demo-pack", "market", &sha256_hex(b"engine"));
        value["abi"] = json!(2);
        let pack: CapabilityPack = serde_json::from_value(value).unwrap();
        let error = validate_pack(&pack).unwrap_err();
        assert!(error.contains("ABI"), "{error}");
    }

    #[test]
    fn dependency_path_traversal_and_absolute_paths_are_rejected() {
        for bad in ["../escape.bin", "runtime/../../escape.bin", "C:/evil.bin", "/etc/passwd"] {
            let mut value = manifest_value("demo-pack", "market", &sha256_hex(b"engine"));
            value["dependencies"][0]["target_rel"] = json!(bad);
            let pack: CapabilityPack = serde_json::from_value(value).unwrap();
            assert!(validate_pack(&pack).is_err(), "必须拒绝越界路径: {bad}");
        }
        assert!(safe_relative("runtime/engine.bin").is_some());
    }

    #[test]
    fn unsafe_pack_ids_are_rejected() {
        for bad in ["../evil", "a/b", "C:evil", "", ".hidden"] {
            assert!(validate_pack_id(bad).is_err(), "必须拒绝非法 id: {bad}");
        }
        assert!(validate_pack_id("foundry-hand_1.2").is_ok());
    }

    #[test]
    fn mirror_ranking_puts_fastest_healthy_first_and_failures_last() {
        let ranked = rank_mirror_probes(vec![
            MirrorProbeResult { url: "https://slow.example".into(), latency_ms: 900, ok: true },
            MirrorProbeResult { url: "https://dead.example".into(), latency_ms: 0, ok: false },
            MirrorProbeResult { url: "https://fast.example".into(), latency_ms: 120, ok: true },
            MirrorProbeResult { url: "https://mid.example".into(), latency_ms: 400, ok: true },
        ]);
        let urls: Vec<&str> = ranked.iter().map(|probe| probe.url.as_str()).collect();
        assert_eq!(
            urls,
            vec![
                "https://fast.example",
                "https://mid.example",
                "https://slow.example",
                "https://dead.example"
            ]
        );
        assert!(!ranked.last().unwrap().ok);
    }

    #[test]
    fn mirror_request_parsing_accepts_array_object_and_single_url() {
        let from_array = parse_mirror_urls(r#"["https://a.example/x","https://b.example/x"]"#).unwrap();
        assert_eq!(from_array.len(), 2);
        let from_object =
            parse_mirror_urls(r#"{"urls":["https://c.example/x","https://c.example/x"]}"#).unwrap();
        assert_eq!(from_object, vec!["https://c.example/x".to_string()]);
        let from_single = parse_mirror_urls("https://d.example/x").unwrap();
        assert_eq!(from_single.len(), 1);
        assert!(parse_mirror_urls("[\"ftp://bad\"]").is_err());
        assert!(parse_mirror_urls("").is_err());
    }

    #[test]
    fn market_install_happy_path_mounts_capability_and_procedure_nodes() {
        let root = temp_root("happy");
        let source = write_pack_source(&root, "hand-happy", "market", b"engine-bytes", None);

        let receipt = install_pack_from_dir(&root, &source).expect("安装应成功");
        let destination = paths::plugin_dir(&root, "hand-happy");
        assert!(destination.join(MANIFEST_FILE).is_file());
        assert!(destination.join("runtime").join("engine.bin").is_file());
        assert_eq!(receipt.dependencies_verified, 1);
        assert!(receipt.nodes_mounted >= 3, "包 + 2 工具 + 1 技能至少 4 个节点");
        assert!(receipt.edges_mounted > 0, "必须挂载有界认知边");

        let (nodes, edges) = graph_counts(&root, "hand-happy");
        assert_eq!(nodes, receipt.nodes_mounted);
        assert_eq!(edges, receipt.edges_mounted);
        let connection = rusqlite::Connection::open(crate::library::db_path(&root)).unwrap();
        let capabilities: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM mind_nodes
                  WHERE substr(id, 1, ?2) = ?1 AND kind = 'capability'",
                rusqlite::params!["pack:hand-happy:", "pack:hand-happy:".len() as i64],
                |row| row.get(0),
            )
            .unwrap();
        let procedures: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM mind_nodes
                  WHERE substr(id, 1, ?2) = ?1 AND kind = 'procedure'",
                rusqlite::params!["pack:hand-happy:", "pack:hand-happy:".len() as i64],
                |row| row.get(0),
            )
            .unwrap();
        assert!(capabilities >= 1);
        assert!(procedures >= 1);
        drop(connection);

        cleanup(&root);
    }

    #[test]
    fn sha256_mismatch_rolls_back_staging_extensions_and_graph() {
        let root = temp_root("sha");
        let source = write_pack_source(
            &root,
            "hand-bad-sha",
            "market",
            b"engine-bytes",
            Some(&"0".repeat(64)),
        );

        let error = install_pack_from_dir(&root, &source).unwrap_err();
        assert!(error.contains("SHA-256"), "{error}");
        assert!(!paths::plugin_dir(&root, "hand-bad-sha").exists());
        assert_eq!(staging_entries(&root), 0, "暂存目录必须完全清空");
        assert_eq!(graph_counts(&root, "hand-bad-sha"), (0, 0));
        assert_eq!(dangling_edges(&root), 0);
        cleanup(&root);
    }

    #[test]
    fn abi_mismatch_install_rolls_back_without_partial_files() {
        let root = temp_root("abi");
        let source = write_pack_source(&root, "hand-bad-abi", "market", b"engine-bytes", None);
        let manifest_path = source.join(MANIFEST_FILE);
        let mut value: Value =
            serde_json::from_str(&fs::read_to_string(&manifest_path).unwrap()).unwrap();
        value["abi"] = json!(99);
        fs::write(&manifest_path, serde_json::to_string(&value).unwrap()).unwrap();

        let error = install_pack_from_dir(&root, &source).unwrap_err();
        assert!(error.contains("ABI"), "{error}");
        assert!(!paths::plugin_dir(&root, "hand-bad-abi").exists());
        assert_eq!(staging_entries(&root), 0);
        assert_eq!(graph_counts(&root, "hand-bad-abi"), (0, 0));
        cleanup(&root);
    }

    #[test]
    fn foundry_install_lands_in_extensions_local() {
        let root = temp_root("foundry");
        let source = write_pack_source(&root, "hand-foundry", "foundry", b"engine-bytes", None);

        let receipt = install_pack_from_dir(&root, &source).expect("铸造包安装应成功");
        let local = paths::ai_extensions_dir(&root).join("hand-foundry");
        assert!(local.join(MANIFEST_FILE).is_file());
        assert!(local.join("runtime").join("engine.bin").is_file());
        assert!(!paths::plugin_dir(&root, "hand-foundry").exists());
        assert_eq!(receipt.source, "foundry");
        assert!(receipt.nodes_mounted >= 1);
        cleanup(&root);
    }

    #[test]
    fn uninstall_removes_directory_and_all_pack_nodes_and_edges() {
        let root = temp_root("uninstall");
        let source = write_pack_source(&root, "hand-remove", "market", b"engine-bytes", None);
        let receipt = install_pack_from_dir(&root, &source).expect("安装应成功");
        let destination = paths::plugin_dir(&root, "hand-remove");
        assert!(destination.is_dir());

        let removal = uninstall_pack(&root, "hand-remove").expect("卸载应成功");
        assert!(!destination.exists());
        assert_eq!(removal.nodes_removed, receipt.nodes_mounted);
        assert_eq!(removal.edges_removed, receipt.edges_mounted);
        assert_eq!(graph_counts(&root, "hand-remove"), (0, 0));
        assert_eq!(dangling_edges(&root), 0, "卸载后不得有悬空边");
        cleanup(&root);
    }

    #[test]
    fn list_packs_scans_market_and_local_buckets() {
        let root = temp_root("list");
        let market = write_pack_source(&root, "hand-market", "market", b"m", None);
        install_pack_from_dir(&root, &market).unwrap();
        let foundry = write_pack_source(&root, "hand-local", "foundry", b"f", None);
        install_pack_from_dir(&root, &foundry).unwrap();

        let value: Value = serde_json::from_str(&list_packs_json(&root)).unwrap();
        assert_eq!(value["ok"], json!(true));
        let packs = value["packs"].as_array().unwrap();
        assert_eq!(packs.len(), 2);
        let ids: BTreeSet<&str> = packs
            .iter()
            .filter_map(|pack| pack.get("id").and_then(Value::as_str))
            .collect();
        assert!(ids.contains("hand-market"));
        assert!(ids.contains("hand-local"));
        cleanup(&root);
    }
}
