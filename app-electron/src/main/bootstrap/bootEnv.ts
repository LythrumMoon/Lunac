/**
 * Process-level boot flags and the deferred warm-up scheduler.
 */



export const isSmoke = process.argv.includes("--smoke");
export const isWindowBenchmark = process.argv.includes("--benchmark-windows");
export const isStreamBenchmark = process.argv.includes("--benchmark-stream");
export const isIdleBenchmark = process.argv.includes("--benchmark-idle");
/**
 * v-2 style login auto-start: `<exe> --background` boots the daemon and the
 * global hotkey but never flashes the launcher window.
 */
export const startInBackground = process.argv.includes("--background");
/**
 * Boot phase stopwatch. Cold start is measured from `app.whenReady()` so the
 * `[boot]` lines can be diffed on a real machine (login auto-start was ~4s).
 */
const bootStartedAt = Date.now();
export function bootMark(): number {
  return Date.now() - bootStartedAt;
}
/**
 * Non-critical warm-up work is pushed past the first paint. It must never sit
 * on the `app.whenReady()` path: every millisecond there delays the tray, the
 * global hotkey and the launcher window.
 */
const BOOT_DEFER_MS = 1500;
export function deferBootWork(label: string, work: () => void | Promise<void>): void {
  const timer = setTimeout(() => {
    const startedAt = Date.now();
    try {
      const result = work();
      if (result && typeof (result as Promise<void>).then === "function") {
        void (result as Promise<void>).then(
          () => console.log(`[boot] ${label}=${Date.now() - startedAt}ms (deferred)`),
          (error: unknown) =>
            console.warn(`[boot] ${label} failed:`, error),
        );
      } else {
        console.log(`[boot] ${label}=${Date.now() - startedAt}ms (deferred)`);
      }
    } catch (error) {
      console.warn(`[boot] ${label} failed:`, error);
    }
  }, BOOT_DEFER_MS);
  // A pending warm-up must never keep the app alive on quit.
  timer.unref?.();
}
