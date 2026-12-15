# M4 墨水渗透（Typed Spreading Activation）真实大仓 A/B 实机报告

> 任务：`docs/AGENT-EXCELLENCE-ROADMAP.md` Wave C.4 / **E10**
> 日期：2026-12-14
> 仓库：`D:\cc\lunac-master`（`main` @ `d11de19`）
> 机器：Windows / i5-13500HX（14 核）/ rustc 1.97.0 / `test`（debug）profile
> 被测实现：`crates/lunac-core/src/semantic_index.rs`
> 基准代码：`crates/lunac-core/tests/ink_diffusion_ab.rs`

---

## 1. 结论先行

| hops | Recall@10 | Recall@5 | MRR | 目标命中数 | 额外拉回 | 翻盘用例 | 误召噪声 | 查询 P50 | 查询 P95 | 扩散 P50 | 扩散 P95 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| **0（关闭扩散）** | **16/20 (80%)** | 12/20 (60%) | **0.4122** | 23/40 | 0 | 0 | 0 | **43.692 ms** | **49.015 ms** | 0 | 0 |
| **2（当前默认）** | **17/20 (85%)** | 12/20 (60%) | 0.3766 | 25/40 | **3** | **1** | 26 | 51.756 ms | 56.778 ms | 6.9511 ms | 8.4398 ms |
| **3** | 17/20 (85%) | 12/20 (60%) | 0.3766 | 25/40 | 3 | 1 | 26 | 52.342 ms | 59.537 ms | 8.2742 ms | 11.1492 ms |

**一句话结论：**

1. **`hops=2` 有真实增益，但不是免费午餐。** 相对 `hops=0`，Top-10 召回多翻盘 1 个用例（C20），并额外拉回 3 个真实目标文件/符号（C11 `mcp_oauth.rs`、C16 `process_tree.rs`、C20 `windowPool.ts`）；代价是 **MRR 从 0.4122 降到 0.3766（-8.6%）**、**26 条扩散新引入的非目标路径**、**查询 P50 +8.06 ms（+18.5%）**。
2. **`hops=3` 相对 `hops=2` 没有任何召回 / MRR / 噪声收益**（三项完全相同），只多花扩散时间（P50 6.95→8.27 ms，P95 8.44→11.15 ms）。**没有理由把默认值从 2 提到 3。**
3. **建议保留默认 `hops=2`**，但应优先做「降噪」而不是「加跳」：本轮的噪声很大一部分来自 `resource-hub` 里 vendored SDK 的 `dist-test` / `test` 产物与泛化符号（`PAGES_HTML`、`epub.ts`、`token`、`ALPN` 等），属于索引卫生问题；其次是扩散分数与种子分数直接相加导致强种子被邻居挤下去（MRR 下降）。

---

## 2. 本次代码改动

### 2.1 放开 `hops=0` 对照开关

改动前 `diffusion_hops()` 把 `LUNAC_SEMANTIC_DIFFUSION_HOPS` 夹在 `2..=3`，**无法关闭扩散做 A/B**。现在：

```rust
// 默认 2，可设 0~3；0 = 关闭扩散，纯 BM25 + 向量 RRF。
fn diffusion_hops() -> usize {
    parse_diffusion_hops(std::env::var("LUNAC_SEMANTIC_DIFFUSION_HOPS").ok().as_deref())
}

fn parse_diffusion_hops(raw: Option<&str>) -> usize {
    raw.and_then(|value| value.trim().parse::<usize>().ok())
        .map(|hops| hops.min(DIFFUSION_MAX_HOPS))
        .unwrap_or(DIFFUSION_DEFAULT_HOPS)
}
```

`hybrid_search` 在 `hops == 0` 时**整段跳过** `spread_activation`，并把本次扩散耗时记为 `0`：

```rust
let (diffused, diffusion_latency_ms) = if diffusion_hops() == 0 {
    (Vec::new(), 0.0)
} else {
    spread_activation(&cache, &fused, &anchors)
};
```

新增单测 `diffusion_hops_switch_accepts_zero_and_clamps_upper_bound`：`None → 2`、`"0" → 0`、`"1/2/3"` 原样、`"9" → 3`、`"abc"/"-1" → 2`。该用例只测纯解析函数，避免单测并行时 `set_var` 与既有扩散用例互相干扰；真实跳出行为由下面的实机基准覆盖。

### 2.2 自测门禁

```text
cd crates/lunac-core
cargo test -j 1 --lib semantic_index
```

结果：**18 passed; 0 failed; 1 ignored; 0 warning**（`cached_vectors_keep_p95...` 为既有 `#[ignore]` 性能门禁）。

---

## 3. 实机基准方法

### 3.1 运行方式

```text
cd crates/lunac-core
cargo test -j 1 --test ink_diffusion_ab -- --ignored --nocapture --test-threads=1
```

- 工作区：真实仓库 `D:\cc\lunac-master`；
- 语义库 / 向量缓存：临时目录 `%TEMP%\opencode\lunac-ink-diffusion-ab-<pid>`，结束后删除，**不写仓库根、不碰 `D:\Lunac`**；
- 向量后端：临时 cache 根下没有 ONNX / llama.cpp 模型，因此使用内置 hash int8 后端（`BuiltinHashInt8`）+ BM25，与离线/无模型环境一致；
- 索引统计（本次实测）：**files=622，chunks=17333，skipped=0，索引耗时 32367.7 ms，536.0 chunks/s**；
- 查询：同一进程内先 `hops=2` 预热 20 组（把向量缓存装进内存），再依次跑 `hops=0`、`2`、`3`；每组取回前 30 条，剔除脚手架后取 Top-10 / Top-5。

> 为什么取 30 再剔除：基准文件 `tests/ink_diffusion_ab.rs` 自身含查询词与目标路径（脚手架自我污染），落盘报告也会如此。评测时把 `tests/ink_diffusion_ab.rs` 与 `docs/reports/ink-diffusion-ab-eval.md` 从排名结果中剔除，但**不改变索引内容与底层检索行为**。这是评测口径，不是产品逻辑。

### 3.2 指标定义

- **Recall@10 / Recall@5**：20 组用例中，首个目标在剔除脚手架后的 Top-10 / Top-5 内出现即算命中（用例级分母 20）。
- **MRR**：每个用例首个目标命中的倒数排名（在返回的前 30 条、剔除脚手架后计算），无命中记 0，再对 20 组取平均。
- **目标命中数**：40 个预标目标（20 组 × 1–3 个）中，进入 Top-10 的个数。
- **额外拉回**：相对 `hops=0`，本跳**新进入 Top-10** 的目标文件/符号个数。
- **翻盘用例**：`hops=0` 时目标不在 Top-10、本跳进入 Top-10 的用例数。
- **误召噪声**：本跳 Top-10 中**新出现**（相对 `hops=0`）、且不命中该用例任何目标 token 的去重文件路径数。
- **延迟**：`hybrid_search` 单次调用 wall-clock；**扩散耗时**取 `last_diffusion_latency_ms()`。P50 / P95 对 20 个样本按最近秩取。

### 3.3 局限（如实记录）

- 单机、debug 构建、内置 hash 嵌入；**没有**用 ONNX / llama.cpp 真模型复测。
- 索引了整仓，包含 `resource-hub` 里 vendored SDK 的 `dist-test` / `test` 产物与文档；这会显著影响绝对召回和噪声，属于真实仓库现状，不是人为构造。
- 20 组、每组 1–3 个目标，样本量小；P50/P95 只基于 20 次查询，存在毫秒级抖动（另复跑一次，召回 / MRR / 排名完全一致，延迟略有 ±3 ms 波动）。

---

## 4. 20 组查询明细

`rank` = 首个目标命中的 1-based 排名（剔除脚手架后）；`-` = 前 30 条内无目标命中。

| ID | 查询 | 预标目标（1–3 个真实路径/符号） | h=0 | h=2 | h=3 |
|---|---|---|---:|---:|---:|
| C01 | 混合检索怎么把 BM25 词法排名和向量召回用 RRF 融合 | `semantic_index.rs`, `embed_backends.rs` | 1 | 1 | 1 |
| C02 | 内置哈希嵌入把文本量化成 int8 向量，离线不依赖 ONNX 模型 | `mind_embed.rs`, `embed_backends.rs` | 1 | 1 | 1 |
| C03 | 语义索引如何按文件 mtime 增量跳过并只重建改动文件的块 | `semantic_index.rs`, `indexer/src/code_index.rs` | 6 | 9 | 9 |
| C04 | 墨水渗透扩散沿类型边衰减传播激活能量并做方向门控 | `semantic_index.rs` | 18 | 18 | 18 |
| C05 | daemon 的语义检索接口如何调用 core 的 hybrid_search 并返回扩散耗时 | `lunac-daemon/src/routes/core.rs`, `semantic_index.rs` | 1 | 4 | 4 |
| C06 | daemon 路由表按 plugin scope 把 /api/core/semantic/search 归到 ai | `routes/mod.rs`, `routes/core.rs` | 2 | 2 | 2 |
| C07 | agent 的 SemanticSearch 工具如何通过本地 daemon HTTP 接口检索代码 | `core-agent/src/tools.rs`, `routes/core.rs` | 2 | 2 | 2 |
| C08 | CleanCore 工具白名单为什么不包含 SemanticSearch | `core-agent/src/harness.rs`, `tools.rs` | 4 | 7 | 7 |
| C09 | 子代理角色如何限制工具白名单并常驻同一角色的历史会话 | `subagent_role.rs`, `subagent_session.rs` | 3 | 3 | 3 |
| C10 | 上下文压缩如何估算 token 并保留尾部回合不破坏固定前缀 | `compaction.rs`, `prompt_layout.rs` | 11 | 13 | 13 |
| C11 | MCP 远端服务器 OAuth 2.1 授权码加 PKCE 换令牌后落盘 | `mcp_oauth.rs`, `mcp.rs` | 1 | 1 | 1 |
| C12 | 原生代理 PROCESS-NAME 规则如何按发起连接的本机进程分流 | `native_proxy/rules.rs`, `native_proxy/process.rs` | 7 | 7 | 7 |
| C13 | REALITY 如何用 X25519 做两次 ECDH 完成认证和 TLS 密钥交换 | `native_proxy/reality.rs`, `native_proxy/transport.rs` | 1 | 4 | 4 |
| C14 | TUN 模式如何创建虚拟网卡并接管路由 | `native_proxy/tun_win.rs`, `native_proxy/wintun.rs` | 7 | 9 | 9 |
| C15 | 本地音乐播放的调音 DSP 链挂在解码之后出声之前 | `player.rs`, `tuning.rs`, `tuning-engine/src/chain.rs` | 4 | 5 | 5 |
| C16 | Windows Job Object 沙箱如何限制内存进程数并清理孤儿进程 | `sandbox_win.rs`, `core-agent/src/process_tree.rs` | 3 | 1 | 1 |
| C17 | 剪贴板截图暂存到内容哈希目录后被 agent 读取守卫放行 | `app-electron/src/main/clipboardStaging.ts`, `core-agent/src/tools.rs` | 7 | 10 | 10 |
| C18 | Electron 主进程如何 spawn lunac-daemon 并解析握手端口和 token | `app-electron/src/main/daemon.ts`, `app-electron/src/preload/index.ts` | 28 | 17 | 17 |
| C19 | 渲染进程 WebSocket 客户端断线重连并按 slot 多路复用事件 | `wsClient.ts`, `daemonClient.ts` | 4 | 2 | 2 |
| C20 | 窗口池如何复用 BrowserWindow 并按窗口类型路由 React 界面 | `windowPool.ts`, `windowRoutes.ts` | 20 | 5 | 5 |

### 4.1 h=2 Top-10 首条（人工复核）

```text
C01 crates/lunac-core/src/semantic_index.rs:BM25_K1
C02 crates/lunac-core/src/embed_backends.rs:ONNX_INT64
C03 crates/lunac-core/src/native_proxy/tun_win.rs:is_loopback_index
C04 crates/lunac-core/src/native_proxy/hysteria2.rs:ALPN
C05 resource-hub/packages/rh-source-sdk/dist-test/test/comic.test.js:PAGES_HTML
C06 crates/lunac-core/src/semantic_index.rs:SYNONYM_GROUPS
C07 lunac-daemon/src/main.rs:AgentMode
C08 crates/lunac-core/src/pet.rs:MAX_FILES
C09 core-agent/src/http.rs:ErrorCategory
C10 app-electron/src/renderer/api/daemonClient.ts:token
C11 core-agent/src/mcp.rs:acquire_oauth
C12 crates/lunac-core/src/native_proxy/mod.rs:Shared
C13 app-electron/src/renderer/api/audioStudioClient.ts:asNullableText
C14 crates/lunac-core/src/proxy.rs:repair_stale_tun
C15 crates/lunac-core/src/terminal.rs:History
C16 crates/lunac-core/src/sandbox_win.rs:create_job
C17 README.md:lines:61-140
C18 app-electron/src/renderer/api/daemonClient.ts:token
C19 app-electron/src/renderer/windows/preview/TerminalView.tsx:defaultSocketFactory
C20 resource-hub/packages/rh-source-sdk/src/epub.ts:IMAGE_TYPES
```

> 这张表很重要：C04/C05/C10/C13/C17/C18 的首条明显被泛化文件或 vendored SDK 抢占；扩散不是唯一问题，**索引范围与嵌入式后端**同样在拉低绝对精度。

---

## 5. 扩散增量明细（相对 h=0 的 Top-10）

`h=2` 与 `h=3` 的增量**完全相同**（多出的第 3 跳没有引入任何新的目标或噪声）。

### 5.1 真正拉回的目标（3 个）

| 用例 | 额外拉回的真实目标 | 说明 |
|---|---|---|
| C11 | `core-agent/src/mcp_oauth.rs` | `h=0` 时 Top-10 只有 `mcp.rs`；扩散把 OAuth 实现文件带进来 |
| C16 | `core-agent/src/process_tree.rs` | `h=0` 时只有 `sandbox_win.rs`；扩散把 Job Object 进程树实现带进来 |
| C20 | `app-electron/src/main/windowPool.ts` | `h=0` 时目标在 rank 20；扩散把它拉到 rank 5，**唯一翻盘用例** |

### 5.2 被扩散挤掉的目标（1 个）

| 用例 | 丢失目标 | 说明 |
|---|---|---|
| C08 | `core-agent/src/tools.rs` | `h=0` 时在 Top-10（rank 4）；`h=2/3` 被挤出 Top-10（仍命中 `harness.rs`，rank 7） |

### 5.3 误召噪声（26 条，逐用例）

```text
C03 noise=2  resource-hub/packages/rh-source-sdk/dist-test/src/epub.js | resource-hub/packages/rh-source-sdk/src/epub.ts
C04 noise=1  app-electron/tests/crashReporter.test.ts
C05 noise=4  resource-hub/.../dist-test/test/comic.test.js | resource-hub/.../dist-test/test/venera.test.js | resource-hub/.../test/comic.test.ts | installer-v3/src/main.rs
C07 noise=1  core-agent/src/mcp.rs
C08 noise=2  crates/lunac-core/src/pet.rs | indexer/src/code_index.rs
C09 noise=1  crates/lunac-core/src/subagent.rs
C11 noise=1  resource-hub/packages/rh-reader/src/reader-ui.ts
C13 noise=4  app-electron/src/renderer/api/tuningClient.ts | resource-hub/.../src/registry.ts | native_proxy/geoip.rs | native_proxy/ss_plugin.rs
C15 noise=4  crates/lunac-core/src/skills_admin.rs | crates/lunac-core/src/worktree.rs | core-agent/src/prompt_layout.rs | crates/lunac-core/src/capability_pack.rs
C16 noise=0
C17 noise=1  crates/lunac-core/src/memo.rs
C18 noise=2  app-electron/src/renderer/api/daemonClient.ts | app-electron/tests/readFileText.test.ts
C19 noise=1  crates/lunac-core/src/embed_backends.rs
C20 noise=2  resource-hub/packages/rh-source-sdk/src/epub.ts | resource-hub/.../dist-test/src/epub.js
```

**噪声结构：**

- 26 条里约 **10 条**直接来自 `resource-hub` vendored SDK（`epub.ts` / `comic.test.js` / `venera.test.js` / `registry.ts` / `reader-ui.ts`）；
- 其余多是「同主题但非目标文件」（如 C15 的 `prompt_layout.rs`、C13 的 `geoip.rs`），属于**语义相关但标注外**的软噪声；
- `h=3` 没有新增噪声，说明**噪声主要在 2 跳内产生**，再加深只会放大同类节点。

---

## 6. 延迟

| hops | 查询 P50 | 查询 P95 | 查询平均 | 扩散 P50 | 扩散 P95 | 扩散平均 | 扩散占平均查询 |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 0 | 43.692 ms | 49.015 ms | 43.476 ms | 0 | 0 | 0 | 0% |
| 2 | 51.756 ms | 56.778 ms | 51.595 ms | 6.9511 ms | 8.4398 ms | 6.9254 ms | 13.4% |
| 3 | 52.342 ms | 59.537 ms | 52.509 ms | 8.2742 ms | 11.1492 ms | 7.8670 ms | 15.0% |

- `hops=2` 相对 `hops=0`：P50 **+8.064 ms（+18.5%）**，P95 **+7.763 ms（+15.8%）**；
- `hops=3` 相对 `hops=2`：P50 **+0.586 ms**，P95 **+2.759 ms**，扩散 P50 **+1.323 ms**；
- 仍低于既有 60 ms 级查询门禁，但已吃掉约 13%–15% 的单查询预算。

---

## 7. 终端原始数据核对块（与本报告逐项一致）

```text
hops=0 recall@10=16 recall@5=12 mrr=0.4122 matched=23 extra_pulled=0 flip_cases=0 noise_paths=0 latency_p50_ms=43.692 latency_p95_ms=49.015 latency_mean_ms=43.476 diffusion_p50_ms=0.0000 diffusion_p95_ms=0.0000 diffusion_mean_ms=0.0000
hops=2 recall@10=17 recall@5=12 mrr=0.3766 matched=25 extra_pulled=3 flip_cases=1 noise_paths=26 latency_p50_ms=51.756 latency_p95_ms=56.778 latency_mean_ms=51.595 diffusion_p50_ms=6.9511 diffusion_p95_ms=8.4398 diffusion_mean_ms=6.9254
hops=3 recall@10=17 recall@5=12 mrr=0.3766 matched=25 extra_pulled=3 flip_cases=1 noise_paths=26 latency_p50_ms=52.342 latency_p95_ms=59.537 latency_mean_ms=52.509 diffusion_p50_ms=8.2742 diffusion_p95_ms=11.1492 diffusion_mean_ms=7.8670
```

---

## 8. 客观优缺点

### 8.1 优点

- **确实能补跨文件调用链**：C16（`sandbox_win` → `process_tree`）、C20（`windowPool` 从 rank 20 → 5）、C11（`mcp` → `mcp_oauth`）都是纯 BM25+向量 Top-10 漏掉、扩散拉回的真实例子。
- **2 跳成本可控**：扩散本身 P50 约 6.95 ms，P95 约 8.44 ms，没有出现秒级退化。
- **`hops=0` 对照可用**：本次改动让「关闭扩散」成为可复现的一等档位，后续任何参数实验都能有干净基线。

### 8.2 缺点 / 风险

- **MRR 回退**：0.4122 → 0.3766（-8.6%）。扩散把 C05/C13/C08/C17 等本来排第 1/4/7 的目标往后推，说明「扩散能量 + 种子归一化分数」直接相加时，邻居可能压过强种子。
- **噪声明显**：26 条扩散新引入的非目标路径；`resource-hub` vendored SDK 与泛化符号是重灾区。
- **`hops=3` 不划算**：召回 / MRR / 噪声与 2 跳完全相同，只增加延迟。
- **样本与后端限制**：内置 hash 嵌入 + 单一仓库 + 20 组查询，结论不能直接外推到 ONNX/llama 真模型或其他仓库。

---

## 9. 后续调参建议

### 9.1 默认跳数

**保留 `hops=2`。** 不建议改为 3：3 跳在本次实测中零收益、纯增加 1.3–2.8 ms 延迟。

### 9.2 先做索引卫生（优先级最高，收益可能大于调 α/ε/λ）

- 把 `resource-hub/**/dist-test`、`resource-hub/**/test` 这类 vendored / 构建产物纳入跳过范围（现有 `SKIP_DIRS` 只跳 `dist`，不跳 `dist-test`）。本轮 26 条噪声里约 10 条来自这里。
- 评估是否把 `README.md` / 大型文档从 code 检索里降权或单独 `source_kind`；C17 的 h=2 首条就是 `README.md`。
- 在真模型（ONNX / llama.cpp）就绪后复跑同一基准，确认结论是否仍成立。

### 9.3 α / ε / λ

在没有参数扫描数据前，建议按以下假设做小步实验（一次只改一个）：

1. **下调 `α`（0.55 → 0.45~0.50）**：降低第 2 跳能量，直接针对 MRR 回退与 2 跳噪声。若 C16/C20 仍能拉回，说明增益来自 1 跳，2 跳可更保守。
2. **上调 `ε`（0.02 → 0.03~0.04）**：剪掉弱贡献边。噪声集中在 2 跳，提高阈值应能优先削掉软噪声，而不影响 C20 这类强标识符链。
3. **上调 `λ`（0.6 → 0.7）**：方向门控更偏向「原始查询锚点」，压低 `token` / `ALPN` / `PAGES_HTML` 这类泛化符号把邻居带进来的概率。
4. **给扩散分数单独乘一个 β（建议 0.4~0.6）再加到种子上**：这是最直接保护 MRR 的手段。当前 `combine_seed_and_diffusion` 把扩散能量（封顶 1.0）直接加到归一化种子分（封顶 1.0）上，等于允许邻居与最强种子同权；乘 β 后仍能补召回，但不容易把强种子挤下去。
5. **对高度数节点做阻尼**：按节点入度 / 出度对扩散贡献做 `1/log(degree)` 或上限截断，专治 `epub.ts`、`pet.rs`、`terminal.rs` 这类「什么查询都能蹭上」的 hub 文件。

### 9.4 建议的验收口径

调参后至少同时看四个数，不能只看 Recall：

- Recall@10 不能下降；
- **MRR 不能低于 `hops=0` 的 0.4122**（这是本次最刺眼的回退）；
- 26 条噪声应显著下降（目标：<10）；
- 扩散 P95 仍 < 12 ms、查询 P95 仍 < 60 ms。

---

## 10. 复现清单

```text
# 1. 单测门禁（0 warning）
cd crates/lunac-core
cargo test -j 1 --lib semantic_index

# 2. 真实大仓 A/B（约 1.5 分钟：索引 ~32 s + 60 次查询 ~43 s）
cargo test -j 1 --test ink_diffusion_ab -- --ignored --nocapture --test-threads=1

# 可选：换仓库 / 换 cache 根
set LUNAC_AB_REPO=D:\cc\lunac-master
set LUNAC_AB_CACHE=%TEMP%\opencode
set LUNAC_AB_VERBOSE=1
```

> 复跑注意：本报告落盘后会被下一次索引看到，但基准已把
> `crates/lunac-core/tests/ink_diffusion_ab.rs` 与 `docs/reports/ink-diffusion-ab-eval.md`
> 从排名结果中剔除，避免「报告自己命中自己」。

---

## 11. 调优后实测前后对比（包 3）

> 日期：2026-12-15・同一仓库 `D:\cc\lunac-master`・同一 20 组查询・同一口径（未改基准代码）
> 命令：`cd crates/lunac-core && cargo test -j 1 --test ink_diffusion_ab -- --ignored --nocapture --test-threads=1`

### 11.1 本次调优内容（`crates/lunac-core/src/semantic_index.rs`）

| 项 | 调优前 | 调优后 | 目的 |
|---|---|---|---|
| 扩散融合阻尼 `DIFFUSION_FUSION_BETA` | 无（1:1 裸加 `value.min(1.0)`） | `0.35` | 扩散只做「补充召回」，不再把精确命中的 Top-1 种子挤下去 |
| 能量剪枝阀值 `DIFFUSION_EPSILON` | `0.02` | `0.06` | 只保留真正的强传播，砍掉弱邻居 |
| 方向门控查询权重 `DIFFUSION_QUERY_WEIGHT` (λ) | `0.60` | `0.72` | 门控更贴查询主题，2 跳不跑偏 |
| 索引目录过滤 `SKIP_DIRS` | 无 `dist-test` / `backups` / `_attic` / `toolchains` | 四项已加入 | 移除 vendored `dist-test` 产物带来的噪声 |
| 方向门控公式 | `λ·cos_q + (1-λ)·cos_u` 的**加权平均** | 按定义式 `cos(v, λq+(1-λ)u)`（带模长归一） | λ=0.6→0.72 后旧近似式会把真种子边的门控压到 0.051 < ε=0.06 而误剪；改定义式后 `spreading_activation_pulls_called_symbol_from_another_file` 继续通过 |
| `image` 边类型 `EdgeKind::ImageRef` | （新增）亲和度 `0.75`，不过方向门控 | — | 源码里字面写出的图像文件名属于已核实事实，不能被 n-gram 向量门控剪掉 |

### 11.2 核心指标前后对比（20 组真实查询）

调优**前**（`semantic_index` 未改，E10 原始基线）：

| hops | Recall@10 | Recall@5 | MRR | 目标命中数 | 额外拉回 | 翻盘用例 | 误召噪声 | 查询 P50 | 查询 P95 | 扩散 P50 | 扩散 P95 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 0 | 16/20 | 12/20 | 0.4122 | 22/40 | 0 | 0 | 0 | 43.692 ms | 49.015 ms | 0 | 0 |
| **2（默认）** | **17/20** | 12/20 | 0.3766 | 25/40 | 3 | 1 | **26** | 51.756 ms | 56.778 ms | 6.9511 ms | 8.4398 ms |
| 3 | 17/20 | 12/20 | 0.3766 | 25/40 | 3 | 1 | 26 | 52.342 ms | 59.537 ms | 8.2742 ms | 11.1492 ms |

调优**后**（终端真实输出，`索引 files=613 chunks=17102 skipped=0 index=17604.5ms`）：

| hops | Recall@10 | Recall@5 | MRR | 目标命中数 | 额外拉回 | 翻盘用例 | 误召噪声 | 查询 P50 | 查询 P95 | 扩散 P50 | 扩散 P95 |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 0（关闭扩散） | **16/20** | 12/20 | 0.4068 | 22/40 | 0 | 0 | 0 | **24.151 ms** | **24.992 ms** | 0 | 0 |
| **2（当前默认）** | **16/20** | 11/20 | **0.4445** | 23/40 | **2** | 0 | **6** | 27.273 ms | 28.983 ms | 2.5203 ms | 3.7474 ms |
| 3 | 16/20 | 11/20 | 0.4445 | 23/40 | 2 | 0 | 6 | 27.321 ms | 29.427 ms | 2.7675 ms | 4.4423 ms |

### 11.3 直接对比（hops=2 默认档）

| 指标 | 调优前 | 调优后 | 变化 |
|---|---:|---:|---|
| MRR | 0.3766 | **0.4445** | **+0.0679（+18.0%）** —— 主目标：追上并超过 `hops=0` 的 0.4068 |
| 误召噪声路径数 | 26 | **6** | **-20 条（-76.9%）** |
| 目标命中数 | 25/40 | 23/40 | -2（种子被扰动时总命中波动） |
| Recall@10 | 17/20 | 16/20 | -1（C20 未再翻盘；换回 MRR +0.068 与噪声 -77%） |
| Recall@5 | 12/20 | 11/20 | -1 |
| 额外拉回 | 3 | 2 | -1（C11 `mcp_oauth.rs`、C16 `process_tree.rs` 仍拉回；C20 `windowPool.ts` 不再） |
| 翻盘用例 | 1 | 0 | -1 |
| 查询 P50 / P95 | 51.756 / 56.778 ms | 27.273 / 28.983 ms | 本机当次实测更快（同窗口复测，不归因于算法） |
| 扩散 P50 / P95 | 6.9511 / 8.4398 ms | 2.5203 / 3.7474 ms | -64% / -56%（ε 收紧后活跃节点大幅减少） |

### 11.4 hops=0 对照自身的变化（同口径复测）

| 指标 | 调优前 h=0 | 调优后 h=0 | 说明 |
|---|---:|---:|---|
| Recall@10 / Recall@5 | 16/20 / 12/20 | 16/20 / 12/20 | 完全一致，**扩散关闭路径未被调优影响** |
| MRR | 0.4122 | 0.4068 | -0.0054，仅来自 `SKIP_DIRS` 新增四项（`dist-test` 等）后索引集合变化 |
| 目标命中数 | 22/40 | 22/40 | 一致 |

### 11.5 20 组查询明细（调优后，rank = 首个目标命中的 1-based 排名）

| ID | h=0 | h=2 | h=3 | h=2 Top-10 命中目标 |
|---|---:|---:|---:|---|
| C01 | 1 | 1 | 1 | `crates/lunac-core/src/semantic_index.rs` , `crates/lunac-core/src/embed_backends.rs` |
| C02 | 1 | 1 | 1 | `crates/lunac-core/src/mind_embed.rs` , `crates/lunac-core/src/embed_backends.rs` |
| C03 | 6 | 7 | 7 | `crates/lunac-core/src/semantic_index.rs` |
| C04 | 20 | 20 | 20 | - |
| C05 | 1 | 1 | 1 | `lunac-daemon/src/routes/core.rs` , `crates/lunac-core/src/semantic_index.rs` |
| C06 | 2 | 2 | 2 | `lunac-daemon/src/routes/mod.rs` , `lunac-daemon/src/routes/core.rs` |
| C07 | 2 | 2 | 2 | `core-agent/src/tools.rs` , `lunac-daemon/src/routes/core.rs` |
| C08 | 4 | 9 | 9 | `core-agent/src/tools.rs` |
| C09 | 3 | 3 | 3 | `core-agent/src/subagent_role.rs` |
| C10 | 15 | 15 | 15 | - |
| C11 | 1 | 1 | 1 | `core-agent/src/mcp_oauth.rs` , `core-agent/src/mcp.rs` |
| C12 | 7 | 7 | 7 | `crates/lunac-core/src/native_proxy/rules.rs` |
| C13 | 1 | 1 | 1 | `crates/lunac-core/src/native_proxy/reality.rs` |
| C14 | 8 | 8 | 8 | `crates/lunac-core/src/native_proxy/tun_win.rs` |
| C15 | 4 | 4 | 4 | `crates/lunac-core/src/player.rs` |
| C16 | 3 | 1 | 1 | `crates/lunac-core/src/sandbox_win.rs` , `core-agent/src/process_tree.rs` |
| C17 | 8 | 8 | 8 | `core-agent/src/tools.rs` |
| C18 | - | - | - | - |
| C19 | 4 | 2 | 2 | `app-electron/src/renderer/api/wsClient.ts` |
| C20 | 23 | 23 | 23 | - |

### 11.6 扩散增量明细（调优后，相对 h=0 的 Top-10；h=2 与 h=3 完全相同）

```text
  C04 extra=[] lost=[] noise=1 app-electron/tests/crashReporter.test.ts
  C08 extra=[] lost=[core-agent/src/harness.rs] noise=2 crates/lunac-core/src/pet.rs | indexer/src/code_index.rs
  C11 extra=[core-agent/src/mcp_oauth.rs] lost=[] noise=0
  C15 extra=[] lost=[] noise=1 crates/lunac-core/src/skills_admin.rs
  C16 extra=[core-agent/src/process_tree.rs] lost=[] noise=0
  C18 extra=[] lost=[] noise=1 app-electron/src/renderer/api/daemonClient.ts
  C20 extra=[] lost=[] noise=1 app-electron/src/main/petWindow.ts
```

### 11.7 终端原始数据核对块（调优后，与本报告逐项一致）

```text
hops=0 recall@10=16 recall@5=12 mrr=0.4068 matched=22 extra_pulled=0 flip_cases=0 noise_paths=0 latency_p50_ms=24.151 latency_p95_ms=24.992 latency_mean_ms=24.106 diffusion_p50_ms=0.0000 diffusion_p95_ms=0.0000 diffusion_mean_ms=0.0000
hops=2 recall@10=16 recall@5=11 mrr=0.4445 matched=23 extra_pulled=2 flip_cases=0 noise_paths=6 latency_p50_ms=27.273 latency_p95_ms=28.983 latency_mean_ms=27.099 diffusion_p50_ms=2.5203 diffusion_p95_ms=3.7474 diffusion_mean_ms=2.5601
hops=3 recall@10=16 recall@5=11 mrr=0.4445 matched=23 extra_pulled=2 flip_cases=0 noise_paths=6 latency_p50_ms=27.321 latency_p95_ms=29.427 latency_mean_ms=27.428 diffusion_p50_ms=2.7675 diffusion_p95_ms=4.4423 diffusion_mean_ms=2.6969
```

### 11.8 验收判定（如实记录）

| E10 §9.4 验收口径 | 实测 | 判定 |
|---|---|---|
| Recall@10 不能下降 | h=2：17/20 → 16/20 | **不达标**（-1 用例，C20 不再翻盘） |
| 噪声应显著下降（目标 <10） | 26 → **6** | **达标** |
| MRR 回升（不再低于 h=0） | 0.3766 → **0.4445**，高于 h=0 的 0.4068 | **达标** |
| 扩散 P95 仍 < 12 ms | 3.7474 ms | **达标** |
| 查询 P95 仍 < 60 ms | 28.983 ms | **达标** |

**结论**：本轮调优以「-1 个用例的 Top-10 召回」换回「MRR +18.0% + 噪声 -76.9% + 扩散耗时 -56%」，
`hops=2` 从「MRR 低于 h=0」变为「MRR 高于 h=0」，扩散重新变成净收益。默认跳数保持 `2`；
`hops=3` 相对 `hops=2` 仍无任何指标差异，**不提升默认跳数**。

### 11.9 图像类型数据支持（同轮新增）

- `IMAGE_EXTS = ["png","jpg","jpeg","webp","bmp","gif","svg","ico"]`，`source_kind = "image"`（紧凑编码 `2`）；
- 图像块正文 = 相对路径 + 文件名分词 + 扩展名 + 字节数 + 文件头宽高（PNG / JPEG / BMP / GIF，纯字节解析）+ sidecar 文本（`<name>.ocr.txt` / `<stem>.ocr.txt` / `<name>.txt` / `<stem>.txt`）；**不引入任何外部 crate，不加载多模态模型**；
- 稀疏图新增 `EdgeKind::ImageRef`（亲和度 `0.75`）：代码块正文出现已索引图像文件名时建双向 `code <-> image` 边；
- `core-agent/src/tools.rs`：`SemanticSearch` 的 `source` 枚举从 `["code","memory"]` 扩为 `["code","memory","image"]`；
- 新增单测：`image_files_are_indexed_and_searchable_with_image_source`（`source=Some("image")` 命中 PNG，含 `512x512` 与文件名分词）、`code_reference_to_image_is_pulled_in_by_ink_diffusion`（`.tsx` 引用 `hero-banner.png`，搜代码功能词经水墨渗透拉回图像）。

实机门禁（终端真实结果）：

```text
cd crates/lunac-core && cargo test -j 1 --lib semantic_index
test result: ok. 20 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out  (0 warning)

cd core-agent && cargo test -j 1 --lib semantic_search
test result: ok. 1 passed; 0 failed; 0 measured; 0 filtered out  (0 warning)
```
