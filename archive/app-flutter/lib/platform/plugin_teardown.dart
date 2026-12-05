// 插件窗关闭前的「收工等待」登记处。
//
// 背景（实测闪退）：插件窗是独立 FlutterEngine。关闭时原生会立刻拆引擎，而面板
// 里可能还有在跑的异步活（音乐解码走 `Isolate.run`、转换任务、网络安装）。引擎一
// 拆，这些 isolate 所在的 VM 被释放，回来时写结果就是非法内存访问 —— 表现为
// 「关掉音乐插件 Lunac 就闪退」。
//
// 约定：面板在 `dispose()` 里把自己「收工 Future」登记进来（停播放器、await
// 在跑的 job），`plugin_window_main._close()` 在通知原生关窗**之前**等它们完成。
// 这是纯 Dart 层能做的收口；原生侧同样有兜底计时器（`plugin_window.cpp`）。
import 'dart:async';

/// 等待上限：真的卡住（例如 ffmpeg 抽长视频音轨）也不能让窗口永远关不掉。
const Duration _kTeardownTimeout = Duration(seconds: 10);

/// 已登记的收工 Future（按登记顺序）。
final List<Future<void>> _pending = <Future<void>>[];

/// 登记一个「关窗前必须等它完成」的 Future。失败（抛异常）也视为收工。
void registerPluginTeardown(Future<void> task) {
  _pending.add(task);
  // 完成即摘掉，避免长期开着的窗口越积越多。
  unawaited(
    task.then((_) {}, onError: (Object _) {}).whenComplete(() {
      _pending.remove(task);
    }),
  );
}

/// 等待所有已登记的收工 Future（含等待期间新登记的），返回是否全部按时完成。
///
/// 单个任务失败不算失败 —— 关窗不能被它的异常卡住；只有超时才返回 false。
Future<bool> awaitPluginTeardown({
  Duration timeout = _kTeardownTimeout,
}) async {
  final deadline = Duration(milliseconds: timeout.inMilliseconds);
  final started = DateTime.now();
  var rounds = 0;
  while (_pending.isNotEmpty) {
    final remaining = deadline - DateTime.now().difference(started);
    if (remaining <= Duration.zero) {
      return false;
    }
    rounds++;
    if (rounds > 8) {
      return false; // 每轮都有新任务登记：判定为卡死。
    }
    final batch = List<Future<void>>.of(_pending);
    try {
      await Future.wait(
        batch.map((task) => task.then((_) {}, onError: (Object _) {})),
      ).timeout(remaining);
    } on TimeoutException {
      return false;
    }
  }
  return true;
}

/// 单测用：清空登记（不会取消已登记的任务）。
void resetPluginTeardownForTest() => _pending.clear();
