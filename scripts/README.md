# `scripts/` 目录索引

## 根目录（v3 / Electron 活跃脚本与门禁）
- `hot-deploy.ps1`：本地源码热更新部署到运行目录（由 `selfSourceUpdate.ts` 直接调用）。
- `check-backend-gate.ps1`：Rust 后端快速门禁检查。
- `build-release-v3.ps1` / `build-release-v3.sh`：v3（Electron）Windows / Linux 发行打包。
- `publish-release.ps1`：发布 GitHub Release。
- `verify-v3.ps1`：v3 综合校验（静态门禁 + 测试 + 打包）。
- `verify-git.ps1` / `commit.ps1`：Git 状态校验与提交辅助（含 PowerShell BOM 检查）。
- `run-live-eval-core15.mjs`：core-15 真模型基准评估脚本。
- `gemini-command-hooks.json` / `guard-gemini-command.ps1`：`gemini-command.md` 运行时只读守卫 Hook。

## 子目录
- `assets/`：图标与资源生成脚本（`generate-lunac-icon.py`、`make-icon.ts`、`make-tray-icon.ps1`）。
- `tools/`：辅助排查与对账工具（`reconcile-usage.ps1`、`probe-plugin/`）。
- `legacy-v2/`：历史 v2（Flutter）构建、验证、插件发布及 NSIS/InnoSetup 安装包脚本与位图资产（仅作存档保留）。
