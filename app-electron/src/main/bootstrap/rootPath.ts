/**
 * Resolve the Lunac data root: the single source of truth for every main-process path.
 */
import { app } from "electron";
import fs from "node:fs";
import path from "node:path";


export function resolveRoot(): string {
  const configured = process.env.LUNAC_ROOT_DIR ?? process.env.LUNAC_DATA_DIR;
  if (configured) {
    return configured;
  }
  const exeDir = path.dirname(process.execPath);
  const candidates = app.isPackaged
    ? [exeDir, path.resolve(app.getAppPath(), ".."), process.cwd()]
    : [path.resolve(app.getAppPath(), ".."), exeDir, process.cwd()];
  return (
    candidates.find((candidate) => fs.existsSync(path.join(candidate, "config"))) ??
    candidates[0]
  );
}
