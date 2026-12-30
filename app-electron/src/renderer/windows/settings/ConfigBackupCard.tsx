/**
 * 设置 → 常规 →「个人配置备份与恢复」卡片（Wave 5A）。
 *
 * 对接后端 `POST /api/settings/backup/export` 与 `POST /api/settings/backup/import`：
 *   · 一键导出：展示导出路径与已打包文件数，默认自动排除 `ai.json` 等敏感文件；
 *   · 从备份路径恢复：恢复前自动备份当前配置，失败无损回滚。
 */

import { useState } from "react";

/** 备份卡片只需要 daemon client 的 POST 能力（结构化类型，便于测试注入）。 */
export interface ConfigBackupClient {
  postJson<T = Record<string, unknown>>(path: string, body?: unknown): Promise<T>;
}

export interface ConfigBackupCardProps {
  client?: ConfigBackupClient | null;
}

function asRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" ? (value as Record<string, unknown>) : {};
}

function asText(value: unknown): string {
  return typeof value === "string" ? value.trim() : "";
}

function asCount(value: unknown): number | null {
  if (typeof value === "number" && Number.isFinite(value)) {
    return value;
  }
  if (Array.isArray(value)) {
    return value.length;
  }
  return null;
}

export function ConfigBackupCard({ client = null }: ConfigBackupCardProps) {
  const [exporting, setExporting] = useState(false);
  const [restoring, setRestoring] = useState(false);
  const [exportPath, setExportPath] = useState("");
  const [exportedCount, setExportedCount] = useState<number | null>(null);
  const [restorePath, setRestorePath] = useState("");
  const [note, setNote] = useState("");
  const [failed, setFailed] = useState(false);

  const busy = exporting || restoring;

  const exportBackup = async () => {
    if (!client) {
      setFailed(true);
      setNote("后端连接未就绪，无法导出配置备份");
      return;
    }
    setExporting(true);
    setNote("");
    try {
      const raw = await client.postJson<unknown>("/api/settings/backup/export", {});
      const data = asRecord(raw);
      if (data.ok === false) {
        setFailed(true);
        setNote(asText(data.error) || "导出配置备份失败");
        return;
      }
      const nextPath =
        asText(data.exportPath) ||
        asText(data.path) ||
        asText(data.backupPath) ||
        asText(data.archivePath);
      const nextCount =
        asCount(data.fileCount) ??
        asCount(data.files) ??
        asCount(data.packedFiles) ??
        asCount(data.count);
      setExportPath(nextPath);
      setExportedCount(nextCount);
      setFailed(false);
      setNote(
        nextPath
          ? `已导出配置备份${nextCount !== null ? `（共 ${nextCount} 个文件）` : ""}：${nextPath}`
          : "已导出配置备份",
      );
    } catch (error) {
      setFailed(true);
      setNote(error instanceof Error ? error.message : "导出配置备份失败");
    } finally {
      setExporting(false);
    }
  };

  const restoreBackup = async () => {
    const target = restorePath.trim();
    if (!target) {
      setFailed(true);
      setNote("请先填写备份路径");
      return;
    }
    if (!client) {
      setFailed(true);
      setNote("后端连接未就绪，无法恢复配置备份");
      return;
    }
    setRestoring(true);
    setNote("");
    try {
      const raw = await client.postJson<unknown>("/api/settings/backup/import", {
        path: target,
      });
      const data = asRecord(raw);
      if (data.ok === false) {
        setFailed(true);
        setNote(asText(data.error) || "恢复配置备份失败，已无损回滚");
        return;
      }
      const restored =
        asCount(data.restoredFiles) ?? asCount(data.restored) ?? asCount(data.files) ?? asCount(data.fileCount);
      const preBackup = asText(data.preBackupPath) || asText(data.backupPath);
      setFailed(false);
      setNote(
        `已从备份恢复${restored !== null ? `（共 ${restored} 个文件）` : ""}${
          preBackup ? `，恢复前配置已备份到 ${preBackup}` : "，恢复前已自动备份当前配置"
        }`,
      );
    } catch (error) {
      setFailed(true);
      setNote(error instanceof Error ? error.message : "恢复配置备份失败，已无损回滚");
    } finally {
      setRestoring(false);
    }
  };

  return (
    <section className="lunac-config-backup-card" data-testid="config-backup-card" aria-label="个人配置备份与恢复">
      <header className="lunac-config-backup-card__head">
        <h3 className="lunac-config-backup-card__title">个人配置备份与恢复</h3>
        <p className="lunac-config-backup-card__desc">
          导出默认自动排除 ai.json 等含 API Key 的敏感文件
        </p>
      </header>

      <div className="lunac-config-backup-card__row">
        <span className="lunac-config-backup-card__label">一键备份</span>
        <span className="lunac-config-backup-card__actions">
          <button
            type="button"
            className="lunac-settings-pill-btn"
            data-testid="config-backup-export-btn"
            disabled={busy}
            onClick={() => void exportBackup()}
          >
            {exporting ? "导出中..." : "一键导出配置备份"}
          </button>
        </span>
      </div>
      {exportPath ? (
        <div className="lunac-config-backup-card__result" data-testid="config-backup-export-result">
          {`导出位置：${exportPath}${
            exportedCount !== null ? ` · 已打包 ${exportedCount} 个文件` : ""
          }`}
        </div>
      ) : null}

      <div className="lunac-config-backup-card__row">
        <span className="lunac-config-backup-card__label">从备份恢复</span>
        <span className="lunac-config-backup-card__actions">
          <input
            type="text"
            className="lunac-config-backup-card__input"
            data-testid="config-backup-import-path"
            placeholder="粘贴备份文件路径"
            aria-label="备份路径"
            value={restorePath}
            disabled={busy}
            onChange={(event) => setRestorePath(event.target.value)}
          />
          <button
            type="button"
            className="lunac-settings-pill-btn"
            data-testid="config-backup-import-btn"
            disabled={busy}
            onClick={() => void restoreBackup()}
          >
            {restoring ? "恢复中..." : "从备份路径恢复"}
          </button>
        </span>
      </div>
      <p className="lunac-config-backup-card__hint">
        恢复前会自动备份当前配置，失败无损回滚
      </p>

      {note ? (
        <div
          className="lunac-settings-note"
          data-testid="config-backup-note"
          data-state={failed ? "error" : "ok"}
          role="status"
        >
          {note}
        </div>
      ) : null}
    </section>
  );
}
