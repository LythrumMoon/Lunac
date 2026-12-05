// 插件窗口**自身**的原生操作（与 `plugin_window.dart` 的宿主通道区分）。
//
// 用途：小窗播放（用户 2026-11-22）—— 把当前插件窗口本身缩成 360×148 的小窗，
// 退出时恢复原矩形。通道名与原生一致：`lunac/plugin-window`（每个插件 engine 都有）。
//
// 失败（无宿主 / 单测）静默：小窗只是布局偏好，不该让播放中断。
import 'package:flutter/services.dart';

const MethodChannel _channel = MethodChannel('lunac/plugin-window');

/// 进入 / 退出小窗播放（原生负责窗口矩形与最小尺寸）。
Future<void> setPluginWindowMini(bool mini) async {
  try {
    await _channel.invokeMethod<void>(mini ? 'miniOn' : 'miniOff');
  } on MissingPluginException {
    // 单测 / 内嵌面板：没有原生窗口。
  } on PlatformException {
    // 原生侧失败：保持当前窗口不动。
  }
}

/// Route A：把当前插件窗口向左扩 [deltaLogical] 逻辑像素（内嵌预览打开）。
///
/// 原生按 DPI 换算、夹进工作区并记住实际扩出的宽度；右缘保持不动，所以预览
/// 始终长在聊天侧左边，不会跳到屏幕右侧。
Future<void> expandPluginWindowLeft(double deltaLogical) async {
  if (deltaLogical <= 0) {
    return;
  }
  try {
    await _channel.invokeMethod<void>('expandLeft', deltaLogical);
  } on MissingPluginException {
    // 单测 / 内嵌面板：没有原生窗口。
  } on PlatformException {
    // 原生侧失败：保持当前窗口不动。
  }
}

/// Route A：把 [expandPluginWindowLeft] 扩出来的部分从左侧缩回。
Future<void> collapsePluginWindowLeft(double deltaLogical) async {
  if (deltaLogical <= 0) {
    return;
  }
  try {
    await _channel.invokeMethod<void>('collapseLeft', deltaLogical);
  } on MissingPluginException {
    // 单测 / 内嵌面板：没有原生窗口。
  } on PlatformException {
    // 原生侧失败：保持当前窗口不动。
  }
}
