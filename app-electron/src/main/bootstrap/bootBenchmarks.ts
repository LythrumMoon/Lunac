/**
 * Benchmark hooks for boot-time window / stream / idle measurements.
 */
import { app } from "electron";
import fs from "node:fs";
import { WindowPool, type WindowKind } from "../windowPool";


function delay(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

/** Benchmark markers go to a file so a GUI-subsystem Electron still reports. */
function benchmarkLog(line: string): void {
  console.log(line);
  const target = process.env.LUNAC_BENCHMARK_OUT;
  if (target) {
    try {
      fs.appendFileSync(target, `${line}\n`, "utf8");
    } catch {
      // A missing marker file must not crash the benchmark run.
    }
  }
}

export async function runWindowBenchmark(active: WindowPool): Promise<void> {
  active.hide("launcher");
  const kinds: WindowKind[] = ["chat", "preview", "music", "pet"];
  for (let round = 0; round < 20; round += 1) {
    for (const kind of kinds) {
      const window = active.open(kind);
      await delay(250);
      window.destroy();
      await delay(50);
    }
  }
  await delay(500);
  benchmarkLog("BENCHMARK_WINDOWS_OK rounds=20 kinds=4");
  app.quit();
}

export async function runStreamBenchmark(active: WindowPool): Promise<void> {
  active.hide("launcher");
  active.open("chat");
  await delay(3000);
  const chat = active.get("chat");
  const before = await chat?.webContents.executeJavaScript?.(
    "document.body.innerText.length",
  );
  const diag = await chat?.webContents.executeJavaScript?.(
    "JSON.stringify({title:document.title,kind:window.lunac?.windowKind??null,root:document.getElementById('root')?.innerHTML.length??-1,html:document.documentElement.outerHTML.slice(0,220)})",
  );
  benchmarkLog(`BENCHMARK_STREAM_DIAG ${String(diag ?? "unknown")}`);
  benchmarkLog(`BENCHMARK_STREAM_DOM_BEFORE ${String(before ?? "unknown")}`);
  benchmarkLog("BENCHMARK_STREAM_START");
  const chunk = "流式输出基准测试 token stream 0123456789\n";
  for (let i = 0; i < 600; i += 1) {
    chat?.webContents.send("benchmark:stream", { delta: chunk });
    await delay(35);
  }
  const after = await chat?.webContents.executeJavaScript?.(
    "document.body.innerText.length",
  );
  benchmarkLog(`BENCHMARK_STREAM_DOM_AFTER ${String(after ?? "unknown")}`);
  benchmarkLog("BENCHMARK_STREAM_END");
  await delay(1000);
  app.quit();
}

export async function runIdleBenchmark(active: WindowPool): Promise<void> {
  active.hide("launcher");
  await delay(2000);
  benchmarkLog("BENCHMARK_IDLE_START");
  await delay(30000);
  benchmarkLog("BENCHMARK_IDLE_END");
  app.quit();
}
