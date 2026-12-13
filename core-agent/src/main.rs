// core-agent/src/main.rs
//
// R1（2026-12-09）：独立 `agent.exe` 的入口只剩一层薄壳。
//
// 真正的 CLI 实现（模块、参数解析、stream-json 协议、工具循环）全部搬进
// `src/lib.rs`，由 `lunac_agent` rlib 导出 `run_cli()`。这样：
//   · 独立 `agent.exe` 仍按原样构建、运行、测试；
//   · `lunac-daemon.exe --agent …` 可以直接复用同一份 `run_cli_from(…)`，
//     不会出现第二份参数解析 / 两套 CLI 行为漂移。
fn main() {
    std::process::exit(lunac_agent::run_cli());
}
