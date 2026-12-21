/**
 * `FilePickerModal` 的条目列表加载器（Batch 8 / Convert-1 / Shot-1）。
 *
 * 原先这个函数写在 `ConvertWindow.tsx` 里，`OcrWindow.tsx` 反向 import 它；
 * 截屏分页也要用同一个选择器，再互相 import 会在插件之间结成环，所以落到
 * 独立模块：改动点只有一个，`.tsx` 里的同名导出继续做 re-export。
 */

import { loadDaemonPickerEntries } from "../api/daemonBridge";
import type { FilePickerListing } from "../windows/chat/FilePickerModal";

/** Directory listing for `FilePickerModal`, served by the daemon fs core. */
export async function loadConvertPickerEntries(path: string): Promise<FilePickerListing> {
  return loadDaemonPickerEntries(path);
}
