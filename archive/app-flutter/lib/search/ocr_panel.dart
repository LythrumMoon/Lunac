// OCR 面板（v1 `ocr` 插件的原生等价物）。
//
// 版式对齐 v1 `app/src/plugins/builtin/ocr.ts` 的 `buildDetachedPanelHtml()`：
//   左半 50%：图片预览（空态「暂无图片」）+ 底部三按钮「截屏识别 / 识别剪贴板 / 选择文件」；
//   右半 50%：轨道分段（本地 WinRT / 云端 AI Vision）+ 状态回执（`WinRT · 42ms`）
//            + 右上「复制结果」+ 文本区（占位「识别结果显示在这里…」）。
// 文案全部取 v1 `i18n.ts` 的 `ocr.*` 原文；识别在 Rust 子进程里做，本面板只展示。
//
// 与 v1 的差异（如实登记）：
//   · 「截屏识别」v1 是宿主自绘的覆盖窗（`src-tauri/src/screenshot.rs`）；v2 还没有那扇窗，
//     改拉起系统截图浮层（`ms-screenclip:`）再取剪贴板里的新图，后续链路同 v1；
//   · 引擎已换成双轨（CMD-111）：本地走 Windows 自带的 WinRT，零下载就能识别，
//     所以默认不再出现「请先下载 PaddleOCR-json」的空围墙；那条安装入口只在
//     本机确实没有本地引擎时（非 Windows / 旧版 rust）才显示。
import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../platform/clipboard_payload.dart';
import '../platform/ocr.dart';
import '../platform/plugin_market.dart';
import '../platform/plugin_teardown.dart';
import '../theme.dart';
import '../widgets/lunac_controls.dart';
import 'folder_picker.dart';

/// 图片扩展名（与 v1 剪贴板图片判定同一组）。
const Set<String> _imageExtensions = {
  'png',
  'jpg',
  'jpeg',
  'bmp',
  'gif',
  'webp',
  'tif',
  'tiff',
};

/// v1 `ocr.*` 文案（zh-CN 原文）。
const String _noImageText = '暂无图片';
const String _loadFailedText = '图片加载失败';
const String _defaultStatus = '本地极速 (WinRT) · 零下载 · 中/英/日/韩/俄';
const String _readingText = '读取剪贴板...';
const String _noClipboardText = '剪贴板中暂无图片，请复制图片后重试';
const String _recognizingText = '识别中…';
const String _failedPrefix = '失败: ';
const String _loadingImageText = '加载图片...';
const String _shotCapturingText = '正在截屏…';
const String _shotFailedPrefix = '截屏失败：';
const String _noText = '（未识别到文字）';
const String _engineMissingText = '本地 OCR 引擎不可用';
const String _cloudUnavailableText = '云端识别需要在「设置 → AI 设置」里配置 API Key 后使用。';
const String _winrtTrackLabel = '本地极速 (WinRT)';
const String _visionTrackLabel = '高精度云端 (AI Vision)';
const String _placeholderText = '识别结果显示在这里…';

/// 识别轨道（CMD-111）：本地系统引擎 / 云端视觉模型。`mode` 即传给 Rust 的值。
enum _OcrTrack {
  winrt('winrt', _winrtTrackLabel),
  vision('vision', _visionTrackLabel);

  const _OcrTrack(this.mode, this.label);

  final String mode;
  final String label;
}

/// 回执里的引擎显示名（`winrt` → `WinRT`，`vision` → `AI Vision`）。
String _engineDisplayName(String engine) {
  switch (engine.trim().toLowerCase()) {
    case 'winrt':
      return 'WinRT';
    case 'vision':
    case 'cloud':
      return 'AI Vision';
    default:
      return engine.trim();
  }
}

/// 耗时回执：`42ms` / `1.8s`；0 或负数返回空串（旧版 rust 不报耗时）。
String _formatElapsed(int ms) {
  if (ms <= 0) {
    return '';
  }
  if (ms < 1000) {
    return '${ms}ms';
  }
  return '${(ms / 1000).toStringAsFixed(1)}s';
}

/// 状态回执：`WinRT · 42ms` / `AI Vision · 1.8s`。
String _receiptText(_OcrTrack track, OcrResult result, int fallbackMs) {
  final reported = _engineDisplayName(result.engine);
  final engine = reported.isEmpty ? _engineDisplayName(track.mode) : reported;
  final elapsed = _formatElapsed(result.elapsedMs > 0 ? result.elapsedMs : fallbackMs);
  return elapsed.isEmpty ? engine : '$engine · $elapsed';
}

/// 依据扩展名判断是不是图片路径（不碰文件系统）。
bool isOcrImagePath(String path) {
  final dot = path.lastIndexOf('.');
  if (dot < 0 || dot + 1 >= path.length) {
    return false;
  }
  return _imageExtensions.contains(path.substring(dot + 1).toLowerCase());
}

/// OCR 面板：搜索「OCR / 识别 / 图片转文字」进入。
class OcrPanel extends StatefulWidget {
  const OcrPanel({
    super.key,
    required this.onClose,
    this.attachments = const [],
    this.windowControls,
  });

  /// 关闭面板（Esc / 返回按钮）。
  final VoidCallback onClose;

  /// 独立窗的「置顶 / 最小化 / 关闭」（由 `plugin_window_main` 注入）。
  /// 非 null ⇒ 内嵌模式不再画「返回」，三个窗口键常驻右上角。
  final Widget? windowControls;

  /// 当前搜索栏附件（只取第一张图片，与 v1 单图识别同口径）。
  final List<String> attachments;

  @override
  State<OcrPanel> createState() => _OcrPanelState();
}

class _OcrPanelState extends State<OcrPanel> {
  late final FocusNode _panelFocus = FocusNode(
    debugLabel: 'ocr-panel',
    onKeyEvent: _onKey,
  );

  final TextEditingController _resultCtrl = TextEditingController();

  /// 引擎状态；null = rust 桥接不可用。
  OcrStatus? _status;

  /// 当前预览 / 识别的图片。
  String? _imagePath;

  /// v1 的 `#ocr-status-line`。
  String _statusText = _defaultStatus;

  /// 当前轨道（默认本地极速，零下载）。
  _OcrTrack _track = _OcrTrack.winrt;

  bool _busy = false;
  bool _copied = false;
  Timer? _copiedTimer;

  /// 正在跑的识别（关窗时等它收工，见 `plugin_teardown.dart`）。
  Future<OcrReply>? _inFlight;

  @override
  void initState() {
    super.initState();
    _status = readOcrStatus();
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) {
        return;
      }
      _panelFocus.requestFocus();
      final first = _firstImageAttachment(widget.attachments);
      if (first != null) {
        // v1 带预置图片进面板时直接识别（`__lunac_ocr_image` 分支）。
        unawaited(_recognizeFile(first));
      }
    });
  }

  @override
  void dispose() {
    _copiedTimer?.cancel();
    _engineInstallTimer?.cancel();
    final inFlight = _inFlight;
    if (inFlight != null) {
      registerPluginTeardown(inFlight.then((_) {}, onError: (Object _) {}));
    }
    // 引擎下载（几百 MB）不能因为关面板就被原生把 isolate 拆掉 —— 与识别同一条纪律。
    final installJob = _engineInstallJob;
    if (installJob != null) {
      registerPluginTeardown(installJob.then((_) {}, onError: (Object _) {}));
    }
    _resultCtrl.dispose();
    _panelFocus.dispose();
    super.dispose();
  }

  static String? _firstImageAttachment(List<String> attachments) {
    for (final path in attachments) {
      if (isOcrImagePath(path)) {
        return path;
      }
    }
    return null;
  }

  KeyEventResult _onKey(FocusNode node, KeyEvent event) {
    if (event is KeyDownEvent &&
        event.logicalKey == LogicalKeyboardKey.escape) {
      widget.onClose();
      return KeyEventResult.handled;
    }
    return KeyEventResult.ignored;
  }

  /// 本地轨道是否就绪（WinRT 系统自带；旧版 rust 只看 `installed`）。
  bool get _winrtReady => _status?.winrtReady == true;

  /// 云端轨道是否就绪（`config/ai.json` 配了 key）。
  bool get _visionReady => _status?.visionReady == true;

  /// 「从插件市场下载 OCR 引擎」的进行中状态（CMD-050）。
  ///
  /// 下载本身在后台 isolate 里跑（`installMarketPluginByIdInBackground`），
  /// 这里只每 400 ms 拉一次 `readMarketInstallState()` 快照刷新进度文字。
  bool _engineInstalling = false;
  String? _engineInstallText;
  Timer? _engineInstallTimer;
  Future<String?>? _engineInstallJob;

  Future<void> _installOcrEngine() async {
    if (_engineInstalling) {
      return;
    }
    setState(() {
      _engineInstalling = true;
      _engineInstallText = '准备下载…';
    });
    _engineInstallTimer?.cancel();
    _engineInstallTimer = Timer.periodic(const Duration(milliseconds: 400), (_) {
      final text = marketInstallProgressText(readMarketInstallState());
      if (mounted && text != null && text != _engineInstallText) {
        setState(() => _engineInstallText = text);
      }
    });

    final job = installMarketPluginByIdInBackground('ocr');
    _engineInstallJob = job;
    final raw = await job;
    _engineInstallTimer?.cancel();
    _engineInstallTimer = null;
    if (!mounted) {
      return;
    }
    final result = MarketActionResult.fromRaw(raw, 'ocr');
    setState(() {
      _engineInstalling = false;
      _engineInstallText = null;
      // 装完立刻重读引擎状态：Rust 侧 `search_paths` 每次调用都重新扫描，
      // 所以下载完这一秒就应该变成「已就绪」，不用重启应用。
      _status = readOcrStatus();
    });
    _setStatus(
      result.ok
          ? (_winrtReady ? _defaultStatus : '安装完成，但本地 OCR 引擎仍不可用（检查包内容）')
          : '下载失败：${result.error}',
    );
  }

  /// 取消当前这次下载：Rust 侧删断点、下一次从头来（幂等）。
  void _cancelOcrEngineDownload() {
    cancelMarketDependency();
    setState(() => _engineInstallText = '正在取消…');
  }

  void _setStatus(String text) {
    if (mounted) {
      setState(() => _statusText = text);
    }
  }

  /// v1 `ensureEngineReady`：轨道不可用时把状态行换成一句人话。
  ///
  /// 本地轨道在 Windows 上恒可用（WinRT 系统自带），所以默认路径不再拦人；
  /// 只有选了云端而没配 key 时才提前拦一下，并给出配置入口提示。
  bool _ensureEngineReady() {
    if (_track == _OcrTrack.vision) {
      if (_visionReady) {
        return true;
      }
      _setStatus(_cloudUnavailableText);
      return false;
    }
    if (_winrtReady) {
      return true;
    }
    _setStatus(_engineMissingText);
    return false;
  }

  /// 切换轨道：只改「下一次识别」跟谁走，不动已有结果。
  void _selectTrack(_OcrTrack track) {
    if (_track == track) {
      return;
    }
    setState(() {
      _track = track;
      _statusText = track.label;
    });
  }

  /// 识别一张图（v1 `ocrImageFile` / `ocrFromDataUrl` 的公共后续）。
  Future<void> _recognizeFile(String path) async {
    if (_busy) {
      return;
    }
    setState(() {
      _imagePath = path;
      _statusText = _loadingImageText;
    });
    if (!_ensureEngineReady()) {
      return;
    }
    await _runRecognize();
  }

  Future<void> _runRecognize() async {
    final path = _imagePath;
    if (path == null) {
      return;
    }
    final track = _track;
    setState(() {
      _busy = true;
      _statusText = _recognizingText;
    });
    final stopwatch = Stopwatch()..start();
    final inFlight = recognizeImage(path, mode: track.mode);
    _inFlight = inFlight;
    final reply = await inFlight;
    _inFlight = null;
    stopwatch.stop();
    if (!mounted) {
      return;
    }
    setState(() {
      _busy = false;
      if (reply.isError) {
        _statusText = '$_failedPrefix${reply.error}';
        return;
      }
      final result = reply.result!;
      // 旧版 rust 不报 `elapsedMs`：用工位侧计时兜底，回执始终有数。
      _statusText = _receiptText(
        track,
        result,
        stopwatch.elapsedMilliseconds,
      );
      final text = result.text.trim();
      _resultCtrl.text = text.isEmpty ? _noText : text;
    });
  }

  /// 「识别剪贴板」（v1 `ocr-clipboard-btn`）。
  Future<void> _recognizeClipboard() async {
    if (_busy) {
      return;
    }
    _setStatus(_readingText);
    _resultCtrl.clear();
    final payload = readClipboardPayload();
    final picked = <String>[];
    if (payload.kind == ClipboardPayloadKind.image) {
      picked.addAll(payload.paths);
    } else if (payload.kind == ClipboardPayloadKind.files) {
      picked.addAll(payload.paths.where(isOcrImagePath));
    }
    final path = picked.isEmpty ? null : picked.first;
    if (path == null) {
      _setStatus(_noClipboardText);
      return;
    }
    await _recognizeFile(path);
  }

  /// 「截屏识别」（v1 `ocr-screen-btn`：先截、再识别）。
  Future<void> _captureScreen() async {
    if (_busy) {
      return;
    }
    _setStatus(_shotCapturingText);
    final capture = await captureScreenForOcr();
    if (!mounted) {
      return;
    }
    if (capture.isError) {
      _setStatus('$_shotFailedPrefix${capture.error}');
      return;
    }
    await _recognizeFile(capture.path!);
  }

  /// 「选择文件」（v1 `ocr-file-btn`）。
  Future<void> _pickFile() async {
    if (_busy) {
      return;
    }
    final path = await pickFileDialog(
      context,
      title: '选择要识别的图片',
      filters: const [imageFileFilter],
    );
    if (!mounted || path == null || path.isEmpty) {
      return; // 取消：状态行不变（v1 同）。
    }
    await _recognizeFile(path);
  }

  /// 「复制结果」（v1 `ocr-copy-btn`）。
  Future<void> _copyResult() async {
    try {
      await Clipboard.setData(ClipboardData(text: _resultCtrl.text));
    } catch (_) {
      return; // 无平台通道：不假装复制成功。
    }
    if (!mounted) {
      return;
    }
    setState(() => _copied = true);
    _copiedTimer?.cancel();
    _copiedTimer = Timer(const Duration(milliseconds: 1500), () {
      if (mounted) {
        setState(() => _copied = false);
      }
    });
  }

  @override
  Widget build(BuildContext context) {
    return Focus(
      focusNode: _panelFocus,
      autofocus: true,
      onKeyEvent: _onKey,
      child: Container(
        decoration: BoxDecoration(
          color: LunacColors.surface,
          border: Border.all(color: LunacColors.border),
          borderRadius: const BorderRadius.vertical(
            bottom: Radius.circular(12),
          ),
        ),
        // 上沿 1px 接缝盖在描边上：与搜索栏的分界线（与结果区同口径）。
        foregroundDecoration: BoxDecoration(
          border: Border(top: BorderSide(color: LunacColors.divider)),
        ),
        clipBehavior: Clip.antiAlias,
        child: Column(
          children: [
            _buildHeader(),
            Expanded(child: _buildTwoColumnBody()),
          ],
        ),
      ),
    );
  }

  Widget _buildHeader() {
    return Padding(
      padding: const EdgeInsets.fromLTRB(6, 6, 12, 4),
      child: Row(
        children: [
          // 内嵌模式才画「返回」；独立窗的三个窗口键放**右上角**（用户 2026-11-20 口径）。
          if (widget.windowControls == null) ...[
            IconButton(
              tooltip: '返回（Esc）',
              icon: const Icon(Icons.arrow_back, size: 18),
              color: LunacColors.textDim,
              visualDensity: VisualDensity.compact,
              onPressed: widget.onClose,
            ),
            const SizedBox(width: 2),
          ],
          Text(
            'OCR 文字识别',
            style: TextStyle(
              color: LunacColors.text,
              fontSize: 14,
              fontWeight: FontWeight.w600,
            ),
          ),
          if (widget.windowControls != null) ...[
            const Spacer(),
            widget.windowControls!,
          ],
        ],
      ),
    );
  }

  /// v1 `.ocr-detached-layout`：左右各 50%，中间一条分隔线。
  Widget _buildTwoColumnBody() {
    return Row(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Expanded(child: _buildImagePanel()),
        Container(width: 1, color: LunacColors.border),
        Expanded(child: _buildTextPanel()),
      ],
    );
  }

  Widget _buildImagePanel() {
    return Column(
      children: [
        Expanded(child: _buildPreview()),
        Container(height: 1, color: LunacColors.border),
        Padding(
          padding: const EdgeInsets.fromLTRB(12, 10, 12, 10),
          child: Row(
            children: [
              Expanded(
                child: _actionButton('截屏识别', onPressed: _captureScreen),
              ),
              const SizedBox(width: 6),
              Expanded(
                child: _actionButton(
                  '识别剪贴板',
                  primary: true,
                  onPressed: _recognizeClipboard,
                ),
              ),
              const SizedBox(width: 6),
              Expanded(
                child: _actionButton('选择文件', onPressed: _pickFile),
              ),
            ],
          ),
        ),
      ],
    );
  }

  Widget _buildPreview() {
    final path = _imagePath;
    if (path == null) {
      return Center(
        child: Text(
          _noImageText,
          style: TextStyle(color: LunacColors.textMuted, fontSize: 13),
        ),
      );
    }
    return Padding(
      padding: const EdgeInsets.all(12),
      child: Center(
        child: Image.file(
          File(path),
          fit: BoxFit.contain,
          errorBuilder: (context, error, stackTrace) => Text(
            _loadFailedText,
            style: TextStyle(color: LunacColors.textMuted, fontSize: 13),
          ),
        ),
      ),
    );
  }

  /// 底部三颗动作按钮：统一走 [LunacButton]（6px 硬角 + 1px 发丝描边）。
  Widget _actionButton(
    String label, {
    required VoidCallback onPressed,
    bool primary = false,
  }) {
    return LunacButton(
      label: label,
      tone: primary ? LunacButtonTone.primary : LunacButtonTone.secondary,
      compact: true,
      onPressed: onPressed,
    );
  }

  /// v1 `.ocr-text-panel`：状态行在顶、复制按钮绝对定位右上、文本区占满其余。
  Widget _buildTextPanel() {
    // 桥接缺失时状态行如实说明（单测环境没有 lunac_core.dll）。
    final statusText = _status == null ? '不可用（rust 桥接未加载）' : _statusText;
    return Stack(
      children: [
        Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Padding(
              padding: const EdgeInsets.fromLTRB(12, 8, 96, 4),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  _buildTrackSelector(),
                  const SizedBox(height: 6),
                  Text(
                    statusText,
                    style: TextStyle(
                      color: LunacColors.textDim,
                      fontSize: 11,
                      height: 1.3,
                    ),
                  ),
                  if (_status != null &&
                      _track == _OcrTrack.vision &&
                      !_visionReady) ...[
                    const SizedBox(height: 2),
                    Text(
                      _cloudUnavailableText,
                      style: TextStyle(
                        color: LunacColors.textMuted,
                        fontSize: 10,
                        height: 1.4,
                      ),
                    ),
                  ],
                  if (_status != null &&
                      _track == _OcrTrack.winrt &&
                      !_winrtReady) ...[
                    const SizedBox(height: 2),
                    Text(
                      _engineHint(_status!),
                      style: TextStyle(
                        color: LunacColors.textMuted,
                        fontSize: 10,
                        height: 1.4,
                      ),
                    ),
                    const SizedBox(height: 6),
                    _buildEngineDownloadRow(),
                  ],
                ],
              ),
            ),
            Expanded(
              child: Padding(
                padding: const EdgeInsets.fromLTRB(12, 0, 12, 12),
                // 结果文本区：共享输入装饰（6px 硬角 + 1px 发丝描边），
                // 顶部面板本身保持透明、不自加暗化（`docs/ui-style.md` §界面 6）。
                child: TextField(
                  controller: _resultCtrl,
                  expands: true,
                  maxLines: null,
                  minLines: null,
                  textAlignVertical: TextAlignVertical.top,
                  style: TextStyle(
                    color: LunacColors.text,
                    fontSize: 13,
                    height: 1.7,
                  ),
                  decoration: lunacInputDecoration(
                    hintText: _placeholderText,
                    fillColor: LunacColors.background,
                    contentPadding:
                        const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
                  ).copyWith(
                    hintStyle: TextStyle(
                      color: LunacColors.textMuted,
                      fontSize: 13,
                    ),
                  ),
                ),
              ),
            ),
          ],
        ),
        Positioned(
          top: 8,
          right: 10,
          child: LunacButton(
            label: _copied ? '已复制' : '复制结果',
            tone: LunacButtonTone.secondary,
            compact: true,
            onPressed: _copyResult,
          ),
        ),
      ],
    );
  }

  /// 轨道分段控件：两个 6px 硬角小按钮，选中那颗走强调色。
  ///
  /// 右半栏只有 ~300px（640 面板对半分再让出「复制结果」的右侧留白），两颗
  /// 「本地极速 (WinRT) / 高精度云端 (AI Vision)」并排约需 381px，所以这里用
  /// [Wrap]：宽够就一行，窄了自动折成两行，绝不横向溢出。
  Widget _buildTrackSelector() {
    return Wrap(
      spacing: 6,
      runSpacing: 4,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        for (final track in _OcrTrack.values)
          LunacButton(
            label: track.label,
            tone: _track == track
                ? LunacButtonTone.primary
                : LunacButtonTone.ghost,
            compact: true,
            tooltip: track == _OcrTrack.winrt
                ? 'Windows 自带的离线引擎，零下载，通常几十毫秒'
                : '走「设置 → AI 设置」里的视觉模型，更准但需要网络',
            onPressed: () => _selectTrack(track),
          ),
      ],
    );
  }

  /// 未装引擎时的落点提示（v1 是「下载并安装」按钮，v2 现在也给一键下载）。
  static String _engineHint(OcrStatus status) {
    if (status.error != null) {
      return status.error!;
    }
    return '本地引擎（WinRT）只在 Windows 上可用；可改用「高精度云端 (AI Vision)」，'
        '或从插件市场安装本地引擎。';
  }

  /// 「从插件市场下载 OCR 引擎」+ 实时进度 + 取消（CMD-050）。
  ///
  /// 同样落在这条约 300px 的窄栏里，按钮文案又不短，所以和轨道控件一样用
  /// [Wrap]：一行放不下就折行，进度文字按剩余宽度省略。
  Widget _buildEngineDownloadRow() {
    final progress = _engineInstallText;
    return Wrap(
      spacing: 8,
      runSpacing: 6,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        LunacButton(
          label: _engineInstalling ? '下载中…' : '从插件市场安装本地 OCR 引擎',
          tone: LunacButtonTone.primary,
          compact: true,
          onPressed: _engineInstalling ? null : _installOcrEngine,
        ),
        if (_engineInstalling) ...[
          if (progress != null)
            Text(
              progress,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(
                color: LunacColors.textMuted,
                fontSize: 10,
              ),
            ),
          LunacButton(
            label: '取消',
            tone: LunacButtonTone.ghost,
            compact: true,
            onPressed: _cancelOcrEngineDownload,
          ),
        ],
      ],
    );
  }
}
