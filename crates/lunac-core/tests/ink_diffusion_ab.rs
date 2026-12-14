//! M4 墨水渗透（Typed Spreading Activation）真实大仓 A/B 实机基准。
//!
//! 默认 `#[ignore]`：要索引真实仓库，日常单测不跑。手动执行：
//!
//! ```text
//! cd crates/lunac-core
//! cargo test -j 1 --test ink_diffusion_ab -- --ignored --nocapture
//! ```
//!
//! 可选环境变量：
//!   · `LUNAC_AB_REPO`  —— 被索引的真实仓库（默认 `D:\cc\lunac-master`）；
//!   · `LUNAC_AB_CACHE` —— 临时 cache 根（默认 `<系统临时目录>\opencode`）。
//!
//! 门禁口径（全部为真实实测，不编造）：
//!   1. 20 组跨文件架构 / 排错查询，每组预标 1–3 个真实目标文件 / 符号；
//!   2. `LUNAC_SEMANTIC_DIFFUSION_HOPS=0`（关闭扩散，纯 BM25 + 向量 RRF）
//!      vs `=2`（当前默认）vs `=3`；
//!   3. 统计 Top-10 / Top-5 Recall、MRR、扩散额外拉回命中数、误召噪声、
//!      P50 / P95 查询延迟与单次扩散额外耗时。
//!
//! 说明：基准文件自身（以及落盘报告）会进入索引，且正文里就含查询词与目标路径，
//! 属于「脚手架自我污染」。评测时把这两个文件从排名结果中剔除，但**不改变**
//! 索引内容与底层检索行为；`hybrid_search` 仍取前 30 条，剔除后再取 Top-10 / Top-5。

use std::path::{Path, PathBuf};
use std::time::Instant;

use lunac_core::semantic_index::{
    hybrid_search, index_workspace, last_diffusion_latency_ms, SearchHit,
};

/// 每组查询最多取回多少条：留足余量给「脚手架自我污染」剔除，再取 Top-10。
const RAW_LIMIT: usize = 30;
/// 参与对照的跳数。
const HOP_LEVELS: [usize; 3] = [0, 2, 3];

/// 基准脚手架文件：索引里有它们，但排名时不计入结果。
const SCAFFOLD_PATHS: &[&str] = &[
    "crates/lunac-core/tests/ink_diffusion_ab.rs",
    "docs/reports/ink-diffusion-ab-eval.md",
];

struct Case {
    id: &'static str,
    query: &'static str,
    /// 1–3 个真实目标：匹配 `path + symbol` 的小写子串。
    expected: &'static [&'static str],
}

/// 20 组真实跨文件查询（Rust `lunac-core` / `core-agent` / `lunac-daemon` + TS `app-electron`）。
const CASES: &[Case] = &[
    Case {
        id: "C01",
        query: "混合检索怎么把 BM25 词法排名和向量召回用 RRF 融合",
        expected: &[
            "crates/lunac-core/src/semantic_index.rs",
            "crates/lunac-core/src/embed_backends.rs",
        ],
    },
    Case {
        id: "C02",
        query: "内置哈希嵌入把文本量化成 int8 向量，离线不依赖 ONNX 模型",
        expected: &[
            "crates/lunac-core/src/mind_embed.rs",
            "crates/lunac-core/src/embed_backends.rs",
        ],
    },
    Case {
        id: "C03",
        query: "语义索引如何按文件 mtime 增量跳过并只重建改动文件的块",
        expected: &[
            "crates/lunac-core/src/semantic_index.rs",
            "indexer/src/code_index.rs",
        ],
    },
    Case {
        id: "C04",
        query: "墨水渗透扩散沿类型边衰减传播激活能量并做方向门控",
        expected: &["crates/lunac-core/src/semantic_index.rs"],
    },
    Case {
        id: "C05",
        query: "daemon 的语义检索接口如何调用 core 的 hybrid_search 并返回扩散耗时",
        expected: &[
            "lunac-daemon/src/routes/core.rs",
            "crates/lunac-core/src/semantic_index.rs",
        ],
    },
    Case {
        id: "C06",
        query: "daemon 路由表按 plugin scope 把 /api/core/semantic/search 归到 ai",
        expected: &[
            "lunac-daemon/src/routes/mod.rs",
            "lunac-daemon/src/routes/core.rs",
        ],
    },
    Case {
        id: "C07",
        query: "agent 的 SemanticSearch 工具如何通过本地 daemon HTTP 接口检索代码",
        expected: &[
            "core-agent/src/tools.rs",
            "lunac-daemon/src/routes/core.rs",
        ],
    },
    Case {
        id: "C08",
        query: "CleanCore 工具白名单为什么不包含 SemanticSearch",
        expected: &["core-agent/src/harness.rs", "core-agent/src/tools.rs"],
    },
    Case {
        id: "C09",
        query: "子代理角色如何限制工具白名单并常驻同一角色的历史会话",
        expected: &[
            "core-agent/src/subagent_role.rs",
            "core-agent/src/subagent_session.rs",
        ],
    },
    Case {
        id: "C10",
        query: "上下文压缩如何估算 token 并保留尾部回合不破坏固定前缀",
        expected: &[
            "core-agent/src/compaction.rs",
            "core-agent/src/prompt_layout.rs",
        ],
    },
    Case {
        id: "C11",
        query: "MCP 远端服务器 OAuth 2.1 授权码加 PKCE 换令牌后落盘",
        expected: &["core-agent/src/mcp_oauth.rs", "core-agent/src/mcp.rs"],
    },
    Case {
        id: "C12",
        query: "原生代理 PROCESS-NAME 规则如何按发起连接的本机进程分流",
        expected: &[
            "crates/lunac-core/src/native_proxy/rules.rs",
            "crates/lunac-core/src/native_proxy/process.rs",
        ],
    },
    Case {
        id: "C13",
        query: "REALITY 如何用 X25519 做两次 ECDH 完成认证和 TLS 密钥交换",
        expected: &[
            "crates/lunac-core/src/native_proxy/reality.rs",
            "crates/lunac-core/src/native_proxy/transport.rs",
        ],
    },
    Case {
        id: "C14",
        query: "TUN 模式如何创建虚拟网卡并接管路由",
        expected: &[
            "crates/lunac-core/src/native_proxy/tun_win.rs",
            "crates/lunac-core/src/native_proxy/wintun.rs",
        ],
    },
    Case {
        id: "C15",
        query: "本地音乐播放的调音 DSP 链挂在解码之后出声之前",
        expected: &[
            "crates/lunac-core/src/player.rs",
            "crates/lunac-core/src/tuning.rs",
            "tuning-engine/src/chain.rs",
        ],
    },
    Case {
        id: "C16",
        query: "Windows Job Object 沙箱如何限制内存进程数并清理孤儿进程",
        expected: &[
            "crates/lunac-core/src/sandbox_win.rs",
            "core-agent/src/process_tree.rs",
        ],
    },
    Case {
        id: "C17",
        query: "剪贴板截图暂存到内容哈希目录后被 agent 读取守卫放行",
        expected: &[
            "app-electron/src/main/clipboardStaging.ts",
            "core-agent/src/tools.rs",
        ],
    },
    Case {
        id: "C18",
        query: "Electron 主进程如何 spawn lunac-daemon 并解析握手端口和 token",
        expected: &[
            "app-electron/src/main/daemon.ts",
            "app-electron/src/preload/index.ts",
        ],
    },
    Case {
        id: "C19",
        query: "渲染进程 WebSocket 客户端断线重连并按 slot 多路复用事件",
        expected: &[
            "app-electron/src/renderer/api/wsClient.ts",
            "app-electron/src/renderer/api/daemonClient.ts",
        ],
    },
    Case {
        id: "C20",
        query: "窗口池如何复用 BrowserWindow 并按窗口类型路由 React 界面",
        expected: &[
            "app-electron/src/main/windowPool.ts",
            "app-electron/src/renderer/windows/windowRoutes.ts",
        ],
    },
];

#[derive(Clone, Default)]
struct Observed {
    /// 首个目标命中在「剔除脚手架后的返回列表」里的 1-based 排名。
    hit_rank: Option<usize>,
    /// 每个 expected 是否在 Top-10 内命中。
    matched_in_top10: Vec<bool>,
    /// Top-10 里的去重路径（保序），用于统计噪声。
    top10_paths: Vec<String>,
    /// Top-10 的 `path:symbol` 身份（保序），用于打印 / 核对。
    top10_ids: Vec<String>,
    wall_ms: f64,
    diffusion_ms: f64,
}

impl Observed {
    fn hit_at(&self, cutoff: usize) -> bool {
        self.hit_rank.map(|rank| rank <= cutoff).unwrap_or(false)
    }

    fn matched_expected_count(&self) -> usize {
        self.matched_in_top10.iter().filter(|hit| **hit).count()
    }
}

fn main_repo() -> PathBuf {
    std::env::var_os("LUNAC_AB_REPO")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"D:\cc\lunac-master"))
}

fn temp_root() -> PathBuf {
    let base = std::env::var_os("LUNAC_AB_CACHE")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("opencode"));
    let _ = std::fs::create_dir_all(&base);
    base.join(format!("lunac-ink-diffusion-ab-{}", std::process::id()))
}

fn set_hops(hops: usize) {
    std::env::set_var("LUNAC_SEMANTIC_DIFFUSION_HOPS", hops.to_string());
}

fn clear_hops() {
    std::env::remove_var("LUNAC_SEMANTIC_DIFFUSION_HOPS");
}

fn is_scaffold(path: &str) -> bool {
    SCAFFOLD_PATHS.iter().any(|scaffold| path.ends_with(scaffold))
}

fn hit_matches(hit: &SearchHit, expected: &str) -> bool {
    let haystack = format!("{} {}", hit.path, hit.symbol).to_lowercase();
    haystack.contains(&expected.to_lowercase())
}

fn first_match_rank(ranked: &[&SearchHit], expected: &[&str]) -> Option<usize> {
    ranked
        .iter()
        .position(|hit| expected.iter().any(|token| hit_matches(hit, token)))
        .map(|index| index + 1)
}

fn matched_expected(ranked_top10: &[&SearchHit], expected: &[&str]) -> Vec<bool> {
    expected
        .iter()
        .map(|token| ranked_top10.iter().any(|hit| hit_matches(hit, token)))
        .collect()
}

fn unique_paths(hits: &[&SearchHit]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for hit in hits {
        if !out.iter().any(|path| path == &hit.path) {
            out.push(hit.path.clone());
        }
    }
    out
}

fn percentile(mut values: Vec<f64>, p: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
    let index = (((values.len() - 1) as f64) * p).round() as usize;
    values[index.min(values.len() - 1)]
}

fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.iter().sum::<f64>() / values.len() as f64
}

fn run_hop(root: &Path, hops: usize) -> Vec<Observed> {
    set_hops(hops);
    let mut out = Vec::with_capacity(CASES.len());
    for case in CASES {
        let started = Instant::now();
        let hits = hybrid_search(root, case.query, RAW_LIMIT, Some("code"))
            .unwrap_or_else(|error| panic!("查询 {} 失败: {error}", case.id));
        let wall_ms = started.elapsed().as_secs_f64() * 1000.0;
        let diffusion_ms = last_diffusion_latency_ms();
        let ranked: Vec<&SearchHit> = hits
            .iter()
            .filter(|hit| !is_scaffold(&hit.path))
            .collect();
        let top10: Vec<&SearchHit> = ranked.iter().take(10).copied().collect();
        let hit_rank = first_match_rank(&ranked, case.expected);
        let matched_in_top10 = matched_expected(&top10, case.expected);
        let top10_paths = unique_paths(&top10);
        let top10_ids: Vec<String> = top10
            .iter()
            .map(|hit| format!("{}:{}", hit.path, hit.symbol))
            .collect();
        if std::env::var_os("LUNAC_AB_VERBOSE").is_some() {
            println!(
                "  [{}] hops={hops} rank={:?} wall={wall_ms:.2}ms diffusion={diffusion_ms:.3}ms top1={}",
                case.id,
                hit_rank,
                top10_ids.first().cloned().unwrap_or_else(|| "-".to_string())
            );
        }
        out.push(Observed {
            hit_rank,
            matched_in_top10,
            top10_paths,
            top10_ids,
            wall_ms,
            diffusion_ms,
        });
    }
    out
}

struct HopSummary {
    hops: usize,
    recall10: usize,
    recall5: usize,
    mrr: f64,
    latencies: Vec<f64>,
    diffusions: Vec<f64>,
    extra_pulled: usize,
    flip_cases: usize,
    noise_paths: usize,
    matched_total: usize,
}

fn summarize(
    hops: usize,
    observed: &[Observed],
    baseline: &[Observed],
) -> HopSummary {
    let recall10 = observed.iter().filter(|item| item.hit_at(10)).count();
    let recall5 = observed.iter().filter(|item| item.hit_at(5)).count();
    let mrr = observed
        .iter()
        .map(|item| item.hit_rank.map(|rank| 1.0 / rank as f64).unwrap_or(0.0))
        .sum::<f64>()
        / observed.len() as f64;
    let latencies: Vec<f64> = observed.iter().map(|item| item.wall_ms).collect();
    let diffusions: Vec<f64> = observed.iter().map(|item| item.diffusion_ms).collect();

    let mut extra_pulled = 0usize;
    let mut flip_cases = 0usize;
    let mut noise_paths = 0usize;
    let mut matched_total = 0usize;
    for (index, case) in CASES.iter().enumerate() {
        let now = &observed[index];
        let before = &baseline[index];
        matched_total += now.matched_expected_count();
        for (token_index, matched) in now.matched_in_top10.iter().enumerate() {
            if *matched && !before.matched_in_top10.get(token_index).copied().unwrap_or(false) {
                extra_pulled += 1;
            }
        }
        if !before.hit_at(10) && now.hit_at(10) {
            flip_cases += 1;
        }
        // 误召噪声：本跳 Top-10 新出现、且不命中该用例任何目标 token 的路径。
        for path in &now.top10_paths {
            if before.top10_paths.iter().any(|old| old == path) {
                continue;
            }
            let relevant = case
                .expected
                .iter()
                .any(|token| path.to_lowercase().contains(&token.to_lowercase()));
            if !relevant {
                noise_paths += 1;
            }
        }
    }

    HopSummary {
        hops,
        recall10,
        recall5,
        mrr,
        latencies,
        diffusions,
        extra_pulled,
        flip_cases,
        noise_paths,
        matched_total,
    }
}

fn fmt_rank(rank: Option<usize>) -> String {
    rank.map(|value| value.to_string())
        .unwrap_or_else(|| "-".to_string())
}

fn run() {
    let repo = main_repo();
    assert!(
        repo.is_dir(),
        "真实仓库不存在: {}. 可通过 LUNAC_AB_REPO 指定。",
        repo.display()
    );
    let root = temp_root();
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("创建临时 cache 根失败");

    println!("=== M4 墨水渗透真实大仓 A/B 实机基准 ===");
    println!("仓库: {}", repo.display());
    println!("临时 cache 根: {}", root.display());
    println!("用例数: {}，对照跳数: {:?}", CASES.len(), HOP_LEVELS);

    let index_started = Instant::now();
    let report = index_workspace(&root, &repo).expect("索引真实仓库失败");
    let index_elapsed = index_started.elapsed().as_secs_f64() * 1000.0;
    println!(
        "索引完成: files={} chunks={} skipped={} index={:.1}ms (report {:.1}ms, {:.1} chunks/s)",
        report.files_indexed,
        report.chunks_indexed,
        report.files_skipped,
        index_elapsed,
        report.elapsed_ms,
        report.chunks_per_sec
    );

    // 预热：首次查询负责把向量缓存装进进程内，避免把冷加载算进 P50/P95。
    set_hops(2);
    for case in CASES {
        let _ = hybrid_search(&root, case.query, 10, Some("code"));
    }

    // 先跑 hops=0 作为基线，再跑 2 / 3；每次切换 env 后立即跑。
    let baseline = run_hop(&root, 0);
    let hop2 = run_hop(&root, 2);
    let hop3 = run_hop(&root, 3);
    clear_hops();

    let observations: [(&[Observed], usize); 3] = [
        (baseline.as_slice(), 0),
        (hop2.as_slice(), 2),
        (hop3.as_slice(), 3),
    ];
    let summaries: Vec<HopSummary> = observations
        .iter()
        .map(|(observed, hops)| summarize(*hops, observed, &baseline))
        .collect();

    println!("\n--- 20 组查询明细（rank = 首个目标命中的 1-based 排名，剔除脚手架后）---");
    println!(
        "{:<4} {:<38} {:<8} {:<8} {:<8} {}",
        "ID", "查询", "h=0", "h=2", "h=3", "命中目标 (h=2 Top-10)"
    );
    for (index, case) in CASES.iter().enumerate() {
        let now_matched = &hop2[index].matched_in_top10;
        let hit_tokens: Vec<&str> = case
            .expected
            .iter()
            .zip(now_matched.iter())
            .filter(|(_, matched)| **matched)
            .map(|(token, _)| *token)
            .collect();
        let hit_text = if hit_tokens.is_empty() {
            "-".to_string()
        } else {
            hit_tokens.join(" , ")
        };
        println!(
            "{:<4} {:<38} {:<8} {:<8} {:<8} {}",
            case.id,
            truncate(case.query, 36),
            fmt_rank(baseline[index].hit_rank),
            fmt_rank(hop2[index].hit_rank),
            fmt_rank(hop3[index].hit_rank),
            hit_text
        );
    }

    println!("\n--- 汇总指标（分母 = {} 组）---", CASES.len());
    println!(
        "{:<6} {:>10} {:>10} {:>10} {:>12} {:>12} {:>12} {:>12}",
        "hops", "Recall@10", "Recall@5", "MRR", "目标命中数", "额外拉回", "翻盘用例", "误召噪声"
    );
    for summary in &summaries {
        println!(
            "{:<6} {:>10} {:>10} {:>10} {:>12} {:>12} {:>12} {:>12}",
            summary.hops,
            format!("{}/{}", summary.recall10, CASES.len()),
            format!("{}/{}", summary.recall5, CASES.len()),
            format!("{:.4}", summary.mrr),
            format!(
                "{}/{}",
                summary.matched_total,
                CASES.iter().map(|case| case.expected.len()).sum::<usize>()
            ),
            summary.extra_pulled,
            summary.flip_cases,
            summary.noise_paths
        );
    }
    println!("注: 额外拉回 = hops 相对 h=0 新命中的目标文件/符号数；翻盘用例 = h=0 未进 Top-10、本跳进入 Top-10 的用例数；误召噪声 = 本跳 Top-10 新出现且不命中目标的去重路径数。");

    println!("\n--- 延迟（单查询 wall-clock，ms）---");
    println!(
        "{:<6} {:>10} {:>10} {:>10} {:>14} {:>14} {:>14}",
        "hops", "P50", "P95", "平均", "扩散P50", "扩散P95", "扩散平均"
    );
    for summary in &summaries {
        println!(
            "{:<6} {:>10.3} {:>10.3} {:>10.3} {:>14.4} {:>14.4} {:>14.4}",
            summary.hops,
            percentile(summary.latencies.clone(), 0.50),
            percentile(summary.latencies.clone(), 0.95),
            mean(&summary.latencies),
            percentile(summary.diffusions.clone(), 0.50),
            percentile(summary.diffusions.clone(), 0.95),
            mean(&summary.diffusions)
        );
    }

    println!("\n--- 数据核对块（键=值）---");
    for summary in &summaries {
        println!(
            "hops={} recall@10={} recall@5={} mrr={:.4} matched={} extra_pulled={} flip_cases={} noise_paths={} latency_p50_ms={:.3} latency_p95_ms={:.3} latency_mean_ms={:.3} diffusion_p50_ms={:.4} diffusion_p95_ms={:.4} diffusion_mean_ms={:.4}",
            summary.hops,
            summary.recall10,
            summary.recall5,
            summary.mrr,
            summary.matched_total,
            summary.extra_pulled,
            summary.flip_cases,
            summary.noise_paths,
            percentile(summary.latencies.clone(), 0.50),
            percentile(summary.latencies.clone(), 0.95),
            mean(&summary.latencies),
            percentile(summary.diffusions.clone(), 0.50),
            percentile(summary.diffusions.clone(), 0.95),
            mean(&summary.diffusions)
        );
    }

    // 附 h=2 的 Top-10 身份，便于人工复核「噪声」判定是否合理。
    println!("\n--- h=2 Top-10 首条（人工复核用）---");
    for (index, case) in CASES.iter().enumerate() {
        println!(
            "{} top1={}",
            case.id,
            hop2[index]
                .top10_ids
                .first()
                .cloned()
                .unwrap_or_else(|| "-".to_string())
        );
    }

    // 扩散增量明细：每个用例相对 hops=0 新命中 / 丢失 / 新噪声路径。
    println!("\n--- 扩散增量明细（相对 h=0 的 Top-10）---");
    for (label, observed) in [("h=2", hop2.as_slice()), ("h=3", hop3.as_slice())] {
        println!("[{label}]");
        for (index, case) in CASES.iter().enumerate() {
            let before = &baseline[index];
            let now = &observed[index];
            let extra: Vec<&str> = case
                .expected
                .iter()
                .enumerate()
                .filter(|(token_index, _)| {
                    now.matched_in_top10.get(*token_index).copied().unwrap_or(false)
                        && !before
                            .matched_in_top10
                            .get(*token_index)
                            .copied()
                            .unwrap_or(false)
                })
                .map(|(_, token)| *token)
                .collect();
            let lost: Vec<&str> = case
                .expected
                .iter()
                .enumerate()
                .filter(|(token_index, _)| {
                    before
                        .matched_in_top10
                        .get(*token_index)
                        .copied()
                        .unwrap_or(false)
                        && !now
                            .matched_in_top10
                            .get(*token_index)
                            .copied()
                            .unwrap_or(false)
                })
                .map(|(_, token)| *token)
                .collect();
            let noise: Vec<&str> = now
                .top10_paths
                .iter()
                .filter(|path| !before.top10_paths.iter().any(|old| old == *path))
                .filter(|path| {
                    !case
                        .expected
                        .iter()
                        .any(|token| path.to_lowercase().contains(&token.to_lowercase()))
                })
                .map(String::as_str)
                .collect();
            if !extra.is_empty() || !lost.is_empty() || !noise.is_empty() {
                println!(
                    "  {} extra=[{}] lost=[{}] noise={} {}",
                    case.id,
                    extra.join(" , "),
                    lost.join(" , "),
                    noise.len(),
                    noise.join(" | ")
                );
            }
        }
    }

    let _ = std::fs::remove_dir_all(&root);
    println!("\n临时 cache 根已清理: {}", root.display());
}

fn truncate(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (index, ch) in text.chars().enumerate() {
        if index >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

#[test]
#[ignore = "真实大仓索引 + 60 次查询，手动运行: cargo test -j 1 --test ink_diffusion_ab -- --ignored --nocapture"]
fn ink_diffusion_ab_on_real_repo() {
    run();
}
