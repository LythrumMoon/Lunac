// 目录 / 文件选择器（2026-11-23 统一版）。
//
// 所有应用内选择入口都走这里，外观与「音乐插件 → 添加音乐目录」一致：
//   · 左侧 = Windows 资源管理器式的「快速访问」（桌面 / 下载 / 文档 / 图片 /
//     音乐 / 视频 / OneDrive）+「此电脑」盘符；
//   · 顶部 = 路径输入 + 后退 / 前进 / 刷新（「上一级」按钮已下线：Backspace 与
//     Alt+Up 都直接上跳一级，鼠标后退侧键退一级）；
//   · 文件模式 = 文件类型筛选（下拉）+ 单选 / 多选；
//   · 目录模式 = 只列文件夹，选当前目录。
//
// 边界：只列目录 / 选已存在的路径，不创建、不删除、不改名。读写全部走 `dart:io`，
// 没有跨平台宿主依赖（Linux 上盘符列表为空，可手输路径）。
//
// 交互口径（2026-11-24 CMD-015，对齐 Windows 资源管理器）：
//   · 单击 = 选中（文件夹只高亮、不进入），双击 = 打开（文件夹进入 / 文件直接确认）；
//   · Enter / Backspace / Alt+方向 / 上下键 / Ctrl+F / Esc 全部可用；
//   · 顶部搜索框实时过滤当前目录，右侧 220px 预览栏显示选中项（图片缩略 / 文本片段）。
import 'dart:convert';
import 'dart:io';

import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../platform/file_preview.dart' show formatByteSize;
import '../platform/text_match.dart';
import '../theme.dart';
import '../widgets/lunac_controls.dart';

/// 文件类型筛选。`extensions` 不带点、小写；`*` 表示所有文件。
class PathFileFilter {
  const PathFileFilter(this.label, this.extensions);

  final String label;
  final List<String> extensions;

  bool get allowsAll => extensions.any((ext) => ext == '*');

  bool allows(String name) {
    final lower = name.toLowerCase();
    for (final ext in extensions) {
      final normalized = ext.toLowerCase();
      if (normalized == '*' || normalized.isEmpty) {
        return true;
      }
      if (lower.endsWith('.$normalized')) {
        return true;
      }
    }
    return false;
  }
}

const PathFileFilter allFilesFilter = PathFileFilter('所有文件', ['*']);

const PathFileFilter imageFileFilter = PathFileFilter('图片', [
  'png',
  'jpg',
  'jpeg',
  'jfif',
  'webp',
  'bmp',
  'tif',
  'tiff',
  'gif',
  'ico',
  'heic',
  'avif',
]);

const PathFileFilter audioFileFilter = PathFileFilter('音频', [
  'mp3',
  'wav',
  'wave',
  'flac',
  'm4a',
  'm4b',
  'aac',
  'ogg',
  'oga',
  'opus',
  'wma',
  'aif',
  'aiff',
  'aifc',
  'ape',
  'wv',
  'mpc',
  'amr',
]);

const PathFileFilter videoFileFilter = PathFileFilter('视频', [
  'mp4',
  'mkv',
  'webm',
  'avi',
  'mov',
  'wmv',
  'flv',
  'm4v',
  'mpg',
  'mpeg',
  'ts',
  '3gp',
  'rmvb',
]);

const PathFileFilter pdfFileFilter = PathFileFilter('PDF', ['pdf']);

const PathFileFilter playlistFileFilter = PathFileFilter('播放列表', [
  'm3u',
  'm3u8',
  'pls',
]);

const PathFileFilter programFileFilter = PathFileFilter('程序和快捷方式', [
  'exe',
  'lnk',
  'bat',
  'cmd',
  'com',
  'msc',
  'url',
  'appref-ms',
]);

const PathFileFilter tuningPresetFileFilter = PathFileFilter('调音预设', ['json']);

const PathFileFilter impulseResponseFileFilter = PathFileFilter(
  '脉冲响应',
  ['wav', 'wave', 'flac', 'aif', 'aiff'],
);

const PathFileFilter referenceAudioFileFilter = PathFileFilter('参考音频', [
  'wav',
  'wave',
  'mp3',
  'flac',
  'm4a',
  'ogg',
  'aif',
  'aiff',
]);

/// 弹目录选择器；返回选中的绝对路径，取消 / 无选择时返回 null。
Future<String?> pickFolderDialog(
  BuildContext context, {
  String title = '选择文件夹',
  String initialPath = '',
}) async {
  final paths = await _showPathPicker(
    context,
    directory: true,
    title: title,
    initialPath: initialPath,
  );
  return paths == null || paths.isEmpty ? null : paths.first;
}

/// 弹单文件选择器；返回选中的绝对路径，取消返回 null。
Future<String?> pickFileDialog(
  BuildContext context, {
  required String title,
  String initialPath = '',
  List<PathFileFilter> filters = const [],
}) async {
  final paths = await _showPathPicker(
    context,
    directory: false,
    title: title,
    initialPath: initialPath,
    filters: filters,
  );
  return paths == null || paths.isEmpty ? null : paths.first;
}

/// 弹多文件选择器；取消返回 null，确认返回至少一个绝对路径。
Future<List<String>?> pickFilesDialog(
  BuildContext context, {
  required String title,
  String initialPath = '',
  List<PathFileFilter> filters = const [],
}) {
  return _showPathPicker(
    context,
    directory: false,
    title: title,
    initialPath: initialPath,
    filters: filters,
    multiple: true,
  );
}

Future<List<String>?> _showPathPicker(
  BuildContext context, {
  required bool directory,
  required String title,
  String initialPath = '',
  List<PathFileFilter> filters = const [],
  bool multiple = false,
}) {
  return showDialog<List<String>>(
    context: context,
    barrierDismissible: false,
    builder: (_) => _PathPickerDialog(
      directory: directory,
      title: title,
      initialPath: initialPath,
      filters: filters,
      multiple: multiple,
    ),
  );
}

/// 纯函数：把若干筛选器合成「所有支持的文件」选项。
PathFileFilter combineFileFilters(List<PathFileFilter> filters) {
  if (filters.isEmpty) {
    return allFilesFilter;
  }
  if (filters.length == 1) {
    return filters.first;
  }
  final extensions = <String>[];
  for (final filter in filters) {
    for (final ext in filter.extensions) {
      if (!extensions.contains(ext)) {
        extensions.add(ext);
      }
    }
  }
  return PathFileFilter('所有支持的文件', extensions);
}

/// 纯函数：字节数 → 人类可读大小（文件列表展示用）。
///
/// 唯一实现在 [formatByteSize]（`forbidden.md` §62）；本地只补「负数给空串」这条
/// 列表口径（预览区那边给的是 `—`）。
String formatPickerFileSize(int bytes) => formatByteSize(bytes, placeholder: '');

/// 预览栏支持缩略图的图片后缀（不带点，小写）。
const Set<String> pickerImageExtensions = {
  'png',
  'jpg',
  'jpeg',
  'webp',
  'gif',
  'bmp',
};

/// 预览栏支持文本片段的后缀（不带点，小写）。
const Set<String> pickerTextExtensions = {
  'txt',
  'md',
  'json',
  'yaml',
  'yml',
  'toml',
  'log',
  'csv',
  'xml',
  'html',
  'css',
  'js',
  'ts',
  'dart',
  'rs',
  'py',
  'ps1',
  'sh',
  'ini',
  'cfg',
  'm3u',
  'm3u8',
  'pls',
};

/// 文本预览最多读的字节数（超出只显示首段，避免大文件卡界面）。
const int pickerTextPreviewBytes = 2048;

/// 纯函数：路径的小写扩展名（不带点）；无扩展名返回空串。
String pickerExtension(String path) {
  final name = path.replaceAll('/', '\\').split('\\').last;
  final dot = name.lastIndexOf('.');
  if (dot <= 0 || dot >= name.length - 1) {
    return '';
  }
  return name.substring(dot + 1).toLowerCase();
}

/// 纯函数：该路径是否按图片渲染缩略图。
bool isPickerImage(String path) =>
    pickerImageExtensions.contains(pickerExtension(path));

/// 纯函数：该路径是否按文本渲染片段。
bool isPickerText(String path) =>
    pickerTextExtensions.contains(pickerExtension(path));

/// 纯函数：一段字节 → 可显示的文本片段。BOM 去掉，非法 UTF-8 用替换符兜底，
/// 截断到 [limit] 字节以内，永不抛异常（二进制文件也能安全预览）。
String decodePickerTextPreview(
  List<int> bytes, {
  int limit = pickerTextPreviewBytes,
}) {
  if (bytes.isEmpty) {
    return '';
  }
  final slice = bytes.length > limit ? bytes.sublist(0, limit) : bytes;
  String text;
  try {
    text = const Utf8Decoder(allowMalformed: true).convert(slice);
  } catch (_) {
    text = '';
  }
  if (text.isNotEmpty && text.codeUnitAt(0) == 0xFEFF) {
    text = text.substring(1);
  }
  return text.replaceAll('\r\n', '\n');
}

/// 读一个文件的文本预览片段；读不了返回空串（预览栏显示「无法预览」）。
String readPickerTextPreview(
  String path, {
  int limit = pickerTextPreviewBytes,
}) {
  try {
    final file = File(path);
    if (!file.existsSync()) {
      return '';
    }
    final handle = file.openSync();
    try {
      return decodePickerTextPreview(handle.readSync(limit), limit: limit);
    } finally {
      handle.closeSync();
    }
  } catch (_) {
    return '';
  }
}

/// 预览栏扫描目录条目数的上限（超出只显示到 200，避免大目录卡住）。
const int _previewScanCap = 200;

class _Shortcut {
  const _Shortcut(this.label, this.icon, this.path);

  final String label;
  final IconData icon;
  final String path;
}

class _Entry {
  const _Entry(this.path, this.directory, {this.size = 0});

  final String path;
  final bool directory;
  final int size;
}

class _PreviewData {
  const _PreviewData({
    required this.path,
    required this.name,
    required this.directory,
    required this.isImage,
    required this.text,
    required this.sizeLabel,
    this.modelHint = false,
  });

  final String path;
  final String name;
  final bool directory;
  final bool isImage;

  /// 文本片段（图片 / 二进制 / 文件夹为空串）。
  final String text;
  final String sizeLabel;

  /// 文件夹里有 `.model3.json` 时给一行提示。
  final bool modelHint;
}

class _PathPickerDialog extends StatefulWidget {
  const _PathPickerDialog({
    required this.directory,
    required this.title,
    required this.initialPath,
    required this.filters,
    required this.multiple,
  });

  final bool directory;
  final String title;
  final String initialPath;
  final List<PathFileFilter> filters;
  final bool multiple;

  @override
  State<_PathPickerDialog> createState() => _PathPickerDialogState();
}

class _PathPickerDialogState extends State<_PathPickerDialog> {
  static String _lastDirectory = '';
  late final TextEditingController _pathText;
  late final TextEditingController _searchText;
  late final FocusNode _pathFocus;
  late final FocusNode _searchFocus;
  late final FocusNode _listFocus;
  late final List<PathFileFilter> _filterOptions;
  List<_Shortcut> _quick = const [];
  List<_Shortcut> _drives = const [];
  final List<String> _history = [];
  final List<String> _forwardHistory = [];
  final Set<String> _selected = {};

  String _path = '';
  List<_Entry> _folders = const [];
  List<_Entry> _files = const [];
  int _filterIndex = 0;
  bool _loading = false;
  String _error = '';

  /// 当前高亮的条目（文件夹 / 文件 / 盘符的绝对路径）；预览栏只看它。
  String _active = '';

  /// 高亮项是不是目录：由产生高亮的那一处给出，`build()` 不再探磁盘。
  bool _activeIsDirectory = false;

  String _searchQuery = '';

  /// 预览数据：异步算好存在这里，`build()` 里只读，不做任何 I/O。
  _PreviewData? _previewData;
  int _previewGen = 0;

  /// 列表加载代号：只有最后一次 `_reload()` 的结果能落到界面。
  int _loadGen = 0;

  /// 关闭 / 确认的重入闸门：键盘连按不该 pop 两次。
  bool _popped = false;

  /// 上一次单击的条目与时间：350ms 内的第二击才算双击（与 `music_panel.dart`
  /// 同口径，用户 2026-11-25）。
  ///
  /// 不挂 `InkWell.onDoubleTap`：只要注册了双击识别器，手势竞技场会为**每次**
  /// 单击等满 300ms 才判它失败，高亮与预览跟着一起迟滞。这里自己记时间戳，
  /// 单击立刻高亮 + 立刻出预览（0ms），第二击落在 350ms 内才当双击处理。
  String _lastTapPath = '';
  DateTime? _lastTapAt;

  /// 单击判定：同一路径且距上次 350ms 内 ⇒ 是双击（并把计时清零）。
  bool _isSecondTap(String path) {
    final at = _lastTapAt;
    final again =
        at != null &&
        _lastTapPath == path &&
        DateTime.now().difference(at) <= const Duration(milliseconds: 350);
    if (again) {
      _lastTapPath = '';
      _lastTapAt = null;
    } else {
      _lastTapPath = path;
      _lastTapAt = DateTime.now();
    }
    return again;
  }

  PathFileFilter get _filter =>
      _filterOptions[_filterIndex.clamp(0, _filterOptions.length - 1)];

  /// 当前搜索词过滤后的文件夹。
  List<_Entry> get _visibleFolders => _searchQuery.isEmpty
      ? _folders
      : _folders
            .where((entry) => textMatches(_leaf(entry.path), _searchQuery))
            .toList(growable: false);

  /// 当前搜索词过滤后的文件。
  List<_Entry> get _visibleFiles => _searchQuery.isEmpty
      ? _files
      : _files
            .where((entry) => textMatches(_leaf(entry.path), _searchQuery))
            .toList(growable: false);

  /// 键盘上下键走的顺序：与列表显示顺序一致（文件夹在前，文件在后）。
  List<String> get _navPaths {
    if (_path.isEmpty) {
      return [for (final drive in _drives) drive.path];
    }
    return [
      for (final folder in _visibleFolders) folder.path,
      for (final file in _visibleFiles) file.path,
    ];
  }

  /// 有文字焦点时让输入框自己处理按键（Esc / Ctrl+F / Alt+方向除外）。
  bool get _typing => _pathFocus.hasFocus || _searchFocus.hasFocus;

  @override
  void initState() {
    super.initState();
    _filterOptions = _buildFilterOptions(widget.filters);
    // 2026-11-24（启动闪退）：initState 里绝不做同步 I/O，也不 setState。
    // 快速访问 / 盘符 / 初始目录全部放到首帧之后的异步 bootstrap 里。
    _quick = const [];
    _drives = const [];
    _loading = true;
    _path = _normalize(widget.initialPath);
    _pathText = TextEditingController(text: _path);
    _searchText = TextEditingController();
    _pathFocus = FocusNode(debugLabel: 'pathPickerPath');
    _searchFocus = FocusNode(debugLabel: 'pathPickerSearch');
    _listFocus = FocusNode(debugLabel: 'pathPickerList');
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) {
        return;
      }
      // 外层 Focus 的 autofocus 关掉了，这里补一次（首帧后焦点树已稳定）。
      _listFocus.requestFocus();
      _bootstrap();
    });
  }

  /// 首帧之后的异步初始化：快速访问 / 盘符 / 初始目录并发解析，最后加载列表。
  Future<void> _bootstrap() async {
    final results = await Future.wait([
      _buildQuickAccess(),
      _buildDrives(),
    ]);
    if (!mounted) {
      return;
    }
    setState(() {
      _quick = results[0];
      _drives = results[1];
    });
    final directory = await _resolveInitialDirectory(widget.initialPath);
    if (!mounted) {
      return;
    }
    setState(() {
      _path = directory;
      _pathText.text = directory;
    });
    await _reload();
  }

  @override
  void dispose() {
    _pathText.dispose();
    _searchText.dispose();
    _pathFocus.dispose();
    _searchFocus.dispose();
    _listFocus.dispose();
    super.dispose();
  }

  static List<PathFileFilter> _buildFilterOptions(List<PathFileFilter> filters) {
    if (filters.isEmpty) {
      return const [allFilesFilter];
    }
    final combined = combineFileFilters(filters);
    final options = <PathFileFilter>[combined];
    for (final filter in filters) {
      final duplicate = options.any(
        (item) =>
            item.label == filter.label &&
            item.extensions.length == filter.extensions.length &&
            item.extensions.every(filter.extensions.contains),
      );
      if (!duplicate) {
        options.add(filter);
      }
    }
    if (!combined.allowsAll) {
      options.add(allFilesFilter);
    }
    return options;
  }

  /// 快速访问：逐个异步 `exists()`（并发，不串行），任一路径失败只跳过它。
  static Future<List<_Shortcut>> _buildQuickAccess() async {
    final env = Platform.environment;
    final home = env['USERPROFILE'] ?? env['HOME'] ?? '';
    final candidates = <(String, IconData, String)>[
      ('桌面', Icons.desktop_windows_outlined, _join(home, 'Desktop')),
      ('下载', Icons.download_outlined, _join(home, 'Downloads')),
      ('文档', Icons.description_outlined, _join(home, 'Documents')),
      ('图片', Icons.image_outlined, _join(home, 'Pictures')),
      ('音乐', Icons.library_music_outlined, _join(home, 'Music')),
      ('视频', Icons.video_library_outlined, _join(home, 'Videos')),
    ];
    final oneDrive = env['OneDrive'] ?? env['OneDriveConsumer'] ?? '';
    if (oneDrive.trim().isNotEmpty) {
      candidates.add(('OneDrive', Icons.cloud_outlined, oneDrive));
    }
    final verdicts = await Future.wait([
      for (final (_, _, path) in candidates)
        path.trim().isEmpty ? Future.value(false) : _isDirectory(_normalize(path)),
    ]);
    final shortcuts = <_Shortcut>[];
    for (var i = 0; i < candidates.length; i++) {
      if (!verdicts[i]) {
        continue;
      }
      final (label, icon, path) = candidates[i];
      shortcuts.add(_Shortcut(label, icon, _normalize(path)));
    }
    return shortcuts;
  }

  static Future<List<_Shortcut>> _buildDrives() async {
    final roots = [
      for (var code = 65; code <= 90; code++)
        '${String.fromCharCode(code)}:\\',
    ];
    // A: 码点 65 = 'A'；一次性并发探测 26 个根，别串行等 26 次磁盘。
    final verdicts = await Future.wait([
      for (final root in roots) _isDirectory(root),
    ]);
    final drives = <_Shortcut>[];
    for (var i = 0; i < roots.length; i++) {
      if (verdicts[i]) {
        drives.add(_Shortcut(roots[i], Icons.storage_outlined, roots[i]));
      }
    }
    return drives;
  }

  static Future<bool> _isDirectory(String path) async {
    if (path.trim().isEmpty) {
      return false;
    }
    try {
      return await Directory(path).exists();
    } catch (_) {
      return false;
    }
  }

  static String _join(String root, String child) {
    if (root.trim().isEmpty) {
      return '';
    }
    final sep = root.endsWith('\\') || root.endsWith('/') ? '' : Platform.pathSeparator;
    return '$root$sep$child';
  }

  static String _normalize(String input) {
    var text = input.trim();
    if (text.isEmpty) {
      return '';
    }
    text = text.replaceAll('/', '\\');
    while (text.length > 3 && text.endsWith('\\')) {
      text = text.substring(0, text.length - 1);
    }
    return text;
  }

  /// 初始目录：`initialPath` -> 上次目录 -> `USERPROFILE`/`HOME` -> `''`。
  static Future<String> _resolveInitialDirectory(String input) async {
    final normalized = _normalize(input);
    if (normalized.isNotEmpty) {
      if (await _isDirectory(normalized)) {
        return normalized;
      }
      try {
        if (await File(normalized).exists()) {
          final parent = _normalize(File(normalized).parent.path);
          if (await _isDirectory(parent)) {
            return parent;
          }
        }
      } catch (_) {
        // 路径不可用：继续尝试上次目录 / 主文件夹。
      }
    }
    if (_lastDirectory.isNotEmpty && await _isDirectory(_lastDirectory)) {
      return _lastDirectory;
    }
    final home = Platform.environment['USERPROFILE'] ??
        Platform.environment['HOME'] ??
        '';
    if (await _isDirectory(home)) {
      return _normalize(home);
    }
    return '';
  }

  /// 异步、逐条容错的目录列表：NTFS junction / 无权限条目只跳过自己。
  Future<void> _reload() async {
    final gen = ++_loadGen;
    if (mounted) {
      setState(() {
        _loading = true;
        _error = '';
      });
    }
    final target = _path;
    if (target.isEmpty) {
      if (!mounted || gen != _loadGen) {
        return;
      }
      setState(() {
        _loading = false;
        _folders = const [];
        _files = const [];
      });
      return;
    }
    final folders = <_Entry>[];
    final files = <_Entry>[];
    final filter = _filter;
    final directoriesOnly = widget.directory;
    var error = '';
    try {
      await for (final entity in Directory(target).list(followLinks: false)) {
        // 每一条都自己兜底：C:\Users\<user> 里的 junction 不能拖垮整个列表。
        try {
          var isDirectory = entity is Directory;
          var isFile = entity is File;
          if (!isDirectory && !isFile) {
            final type = await FileSystemEntity.type(
              entity.path,
              followLinks: true,
            );
            isDirectory = type == FileSystemEntityType.directory;
            isFile = type == FileSystemEntityType.file;
          }
          if (isDirectory) {
            folders.add(_Entry(entity.path, true));
          } else if (!directoriesOnly && isFile && filter.allows(entity.path)) {
            var size = 0;
            try {
              size = await File(entity.path).length();
            } catch (_) {
              // 没权限读大小：显示 0，不影响选择。
            }
            files.add(_Entry(entity.path, false, size: size));
          }
        } catch (_) {
          // 单条不可读：跳过，继续下一条。
        }
      }
    } catch (e) {
      error = '读不了这个目录：${_reason(e)}';
    }
    int byLeaf(_Entry a, _Entry b) =>
        _leaf(a.path).toLowerCase().compareTo(_leaf(b.path).toLowerCase());
    folders.sort(byLeaf);
    files.sort(byLeaf);
    if (!mounted || gen != _loadGen) {
      return;
    }
    setState(() {
      _loading = false;
      _error = error;
      _folders = folders;
      _files = files;
      _selected.removeWhere(
        (path) => !files.any((entry) => entry.path == path),
      );
      if (_active.isNotEmpty &&
          !folders.any((entry) => entry.path == _active) &&
          !files.any((entry) => entry.path == _active)) {
        _active = '';
        _activeIsDirectory = false;
      }
    });
  }

  static String _leaf(String path) {
    final text = path.replaceAll('/', '\\');
    final parts = text.split('\\')..removeWhere((item) => item.isEmpty);
    if (parts.isEmpty) {
      return text;
    }
    return parts.length == 1 ? '${parts.first}\\' : parts.last;
  }

  static String _reason(Object error) {
    final text = error.toString();
    if (text.contains('Access is denied') ||
        text.contains('拒绝访问') ||
        text.contains('errno = 5')) {
      return '没有访问权限';
    }
    if (text.contains('does not exist') || text.contains('找不到')) {
      return '目录不存在';
    }
    return '路径不可用';
  }

  bool get _canChoose => widget.directory
      ? _targetDirectory.isNotEmpty && _error.isEmpty && !_loading
      : _selected.isNotEmpty;

  String get _chooseLabel {
    if (widget.directory) {
      return '选择此文件夹';
    }
    if (widget.multiple) {
      return _selected.isEmpty ? '选择文件' : '选择 ${_selected.length} 个文件';
    }
    return '选择文件';
  }

  void _go(String path, {bool record = true}) {
    // 目录存在性检查要走异步磁盘访问，所以真正的跳转在 _navigateTo 里。
    _navigateTo(path, record: record);
  }

  Future<void> _navigateTo(String path, {required bool record}) async {
    final next = _normalize(path);
    if (next.isNotEmpty && !await _isDirectory(next)) {
      if (!mounted) {
        return;
      }
      setState(() => _error = '目录不存在：$next');
      return;
    }
    if (!mounted) {
      return;
    }
    if (record && _path != next) {
      if (_path.isNotEmpty) {
        _history.add(_path);
      }
      // 新的一次跳转 = 截断前进栈（与资源管理器一致）。
      _forwardHistory.clear();
    }
    setState(() {
      _path = next;
      _pathText.text = next;
      _selected.clear();
      _active = '';
      _activeIsDirectory = false;
      _previewData = null;
      _previewGen++;
      // 换目录 = 上一轮的搜索词不再有意义。
      if (_searchQuery.isNotEmpty) {
        _searchQuery = '';
        _searchText.clear();
      }
    });
    await _reload();
  }

  void _back({bool fallbackUp = true}) {
    if (_history.isEmpty) {
      // 后退栈空了：Backspace 退到上一级（资源管理器的手感），Alt+Left 不动。
      if (fallbackUp) {
        _up();
      }
      return;
    }
    final previous = _history.removeLast();
    if (_path.isNotEmpty) {
      _forwardHistory.add(_path);
    }
    _go(previous, record: false);
  }

  void _forward() {
    if (_forwardHistory.isEmpty) {
      return;
    }
    final next = _forwardHistory.removeLast();
    if (_path.isNotEmpty) {
      _history.add(_path);
    }
    _go(next, record: false);
  }

  void _up() {
    if (_path.isEmpty) {
      return;
    }
    final text = _path.replaceAll('/', '\\');
    if (text.length <= 3) {
      _go('', record: true);
      return;
    }
    final parent = _normalize(Directory(_path).parent.path);
    _go(parent == _path ? '' : parent, record: true);
  }

  /// 单击：只高亮 + 置预览；多选模式下文件顺带切换勾选。
  ///
  /// 同一个条目 350ms 内再点一次 = 双击（[handleEntryTap] 走的也是这条）。
  void _selectEntry(_Entry entry) {
    if (_isSecondTap(entry.path)) {
      _openEntry(entry);
      return;
    }
    setState(() {
      _active = entry.path;
      _activeIsDirectory = entry.directory;
      if (!entry.directory && widget.multiple) {
        if (!_selected.add(entry.path)) {
          _selected.remove(entry.path);
        }
      } else if (!entry.directory) {
        _selected
          ..clear()
          ..add(entry.path);
      }
    });
    _updatePreview(entry.path, directory: entry.directory);
  }

  /// 双击文件夹 / 盘符 = 进入；双击文件 = 选中并立即确认。
  void _openEntry(_Entry entry) {
    if (entry.directory) {
      _go(entry.path);
      return;
    }
    if (widget.directory) {
      return;
    }
    // 双击文件 = 确认，不走 _selectEntry 的勾选切换：
    // 多选模式下那样会把一个已经勾上的文件反选掉，再 _finish() 就丢文件。
    setState(() {
      _active = entry.path;
      _activeIsDirectory = false;
      if (widget.multiple) {
        _selected.add(entry.path);
      } else {
        _selected
          ..clear()
          ..add(entry.path);
      }
    });
    _finish();
  }

  /// Enter：文件夹进入，文件确认。
  void _confirmActive() {
    final active = _active;
    if (active.isEmpty) {
      if (widget.directory) {
        _finish();
      }
      return;
    }
    if (_activeIsDirectory) {
      // 当前目录内的子文件夹 / 盘符根：进入。
      _go(active);
      return;
    }
    for (final file in _files) {
      if (file.path == active) {
        if (!widget.multiple) {
          _selected
            ..clear()
            ..add(file.path);
        } else {
          _selected.add(file.path);
        }
        _finish();
        return;
      }
    }
    // 不在列表里的高亮项（例如侧栏快捷方式）：异步确认它是不是目录。
    _confirmActiveAsync(active);
  }

  Future<void> _confirmActiveAsync(String active) async {
    final isDirectory = await _isDirectory(active);
    if (!mounted) {
      return;
    }
    if (isDirectory) {
      _activeIsDirectory = true;
      _go(active);
      return;
    }
    if (widget.directory) {
      _finish();
    }
  }

  /// 上下键移动高亮：到边界处夹住不回绕。
  void _moveSelection(int delta) {
    final paths = _navPaths;
    if (paths.isEmpty) {
      return;
    }
    final current = paths.indexOf(_active);
    final next = current < 0
        ? (delta > 0 ? 0 : paths.length - 1)
        : (current + delta).clamp(0, paths.length - 1);
    final target = paths[next];
    var targetIsDirectory = _path.isEmpty;
    setState(() {
      _active = target;
      if (_path.isEmpty) {
        // 盘符列表：全都是目录。
        _activeIsDirectory = true;
        return;
      }
      for (final file in _files) {
        if (file.path == target) {
          _activeIsDirectory = false;
          if (widget.multiple) {
            _selected.add(file.path);
          } else {
            _selected
              ..clear()
              ..add(file.path);
          }
          return;
        }
      }
      _activeIsDirectory = true;
      targetIsDirectory = true;
    });
    _updatePreview(target, directory: targetIsDirectory);
  }

  void _setSearch(String value) {
    setState(() {
      _searchQuery = value;
      final paths = _navPaths;
      if (paths.isNotEmpty && !paths.contains(_active)) {
        _active = '';
        _activeIsDirectory = false;
        _previewData = null;
        _previewGen++;
      }
    });
  }

  void _clearSearch() {
    _searchText.clear();
    _setSearch('');
  }

  void _focusSearch() {
    _listFocus.unfocus();
    _searchFocus.requestFocus();
    _searchText.selection = TextSelection(
      baseOffset: 0,
      extentOffset: _searchText.text.length,
    );
  }

  /// 异步算预览内容：文件大小 / 目录条目数 / 文本片段，全部离开 `build()`。
  /// 目录条目数最多数 [_previewScanCap] 项，超大目录不会拖慢界面。
  /// [directory] 已知时直接沿用（列表条目本来就知道自己是不是文件夹）。
  Future<void> _updatePreview(String target, {bool? directory}) async {
    final gen = ++_previewGen;
    if (target.isEmpty) {
      if (!mounted || gen != _previewGen) {
        return;
      }
      setState(() => _previewData = null);
      return;
    }
    final name = _leaf(target);
    final isDir = directory ?? await _isDirectory(target);
    if (!mounted || gen != _previewGen) {
      return;
    }
    if (isDir) {
      var items = 0;
      var models = 0;
      try {
        await for (final entity in Directory(target).list(followLinks: false)) {
          if (items >= _previewScanCap) {
            break;
          }
          items++;
          if (entity.path.toLowerCase().endsWith('.model3.json')) {
            models++;
          }
        }
      } catch (_) {
        items = 0;
      }
      if (!mounted || gen != _previewGen) {
        return;
      }
      setState(() {
        _previewData = _PreviewData(
          path: target,
          name: name,
          directory: true,
          isImage: false,
          text: '',
          sizeLabel: '$items 项',
          modelHint: models > 0,
        );
      });
      return;
    }
    final image = isPickerImage(target);
    var text = '';
    var size = 0;
    if (image) {
      try {
        size = await File(target).length();
      } catch (_) {
        size = 0;
      }
    } else if (isPickerText(target)) {
      text = await _readPreviewTextAsync(target);
      try {
        size = await File(target).length();
      } catch (_) {
        size = 0;
      }
    } else {
      try {
        size = await File(target).length();
      } catch (_) {
        size = 0;
      }
    }
    if (!mounted || gen != _previewGen) {
      return;
    }
    setState(() {
      _previewData = _PreviewData(
        path: target,
        name: name,
        directory: false,
        isImage: image,
        text: text,
        sizeLabel: formatPickerFileSize(size),
      );
    });
  }

  /// 异步读文件头做文本预览：读不了返回空串，绝不抛（大文件只读首段）。
  static Future<String> _readPreviewTextAsync(
    String path, {
    int limit = pickerTextPreviewBytes,
  }) async {
    try {
      final file = File(path);
      if (!await file.exists()) {
        return '';
      }
      final handle = await file.open();
      try {
        return decodePickerTextPreview(await handle.read(limit), limit: limit);
      } finally {
        await handle.close();
      }
    } catch (_) {
      return '';
    }
  }

  /// 关对话框：不在按键回调里同步 pop，且只 pop 一次。
  void _close() {
    if (_popped) {
      return;
    }
    _popped = true;
    // 按键事件派发途中卸载带焦点的子树会让 focus_manager 迭代中被改，先让这次
    // 事件走完（与 plugin_window_main.dart 同一手法）。
    Future<void>.delayed(Duration.zero, () {
      if (!mounted) {
        return;
      }
      Navigator.of(context).pop();
    });
  }

  /// 鼠标侧键（CMD-063）：后退侧键 = 退浏览历史，前进侧键 = 走前进栈。
  ///
  /// 与左上角 ← / → 两颗按钮同一对方法：后退不落到「上一级」（`fallbackUp: false`），
  /// 上跳一级交给 Backspace / Alt+Up。
  void _handleSideButton(PointerDownEvent event) {
    if ((event.buttons & kBackMouseButton) != 0) {
      _back(fallbackUp: false);
      return;
    }
    if ((event.buttons & kForwardMouseButton) != 0) {
      _forward();
    }
  }

  /// 对话框级快捷键（与资源管理器对齐）。
  KeyEventResult _handleKey(FocusNode node, KeyEvent event) {
    if (event is! KeyDownEvent && event is! KeyRepeatEvent) {
      return KeyEventResult.ignored;
    }
    final key = event.logicalKey;
    final control = HardwareKeyboard.instance.isControlPressed;
    final alt = HardwareKeyboard.instance.isAltPressed;
    final shift = HardwareKeyboard.instance.isShiftPressed;

    // Esc：先清搜索，再关对话框（输入框里也生效）。
    if (key == LogicalKeyboardKey.escape) {
      if (_searchText.text.isNotEmpty) {
        _clearSearch();
        return KeyEventResult.handled;
      }
      _close();
      return KeyEventResult.handled;
    }
    // Ctrl+F：聚焦搜索框（输入框里也生效）。
    if (key == LogicalKeyboardKey.keyF && control && !alt) {
      _focusSearch();
      return KeyEventResult.handled;
    }
    // Alt+方向：浏览历史 / 上一级（输入框里也生效）。
    if (alt && !control) {
      if (key == LogicalKeyboardKey.arrowLeft) {
        _back(fallbackUp: false);
        return KeyEventResult.handled;
      }
      if (key == LogicalKeyboardKey.arrowRight) {
        _forward();
        return KeyEventResult.handled;
      }
      if (key == LogicalKeyboardKey.arrowUp) {
        _up();
        return KeyEventResult.handled;
      }
    }
    // 以下按键在输入框里交给文本编辑，不抢。
    if (_typing) {
      return KeyEventResult.ignored;
    }
    if (key == LogicalKeyboardKey.enter ||
        key == LogicalKeyboardKey.numpadEnter) {
      _confirmActive();
      return KeyEventResult.handled;
    }
    if (key == LogicalKeyboardKey.backspace) {
      // CMD-063：「上一级」按钮下线后，Backspace 直接上跳一级（资源管理器的手感），
      // 不再先走后退栈 —— 否则「退回去」和「上一层」两个动作混在同一个键上。
      _up();
      return KeyEventResult.handled;
    }
    if (key == LogicalKeyboardKey.arrowDown) {
      _moveSelection(shift ? 5 : 1);
      return KeyEventResult.handled;
    }
    if (key == LogicalKeyboardKey.arrowUp) {
      _moveSelection(shift ? -5 : -1);
      return KeyEventResult.handled;
    }
    return KeyEventResult.ignored;
  }

  /// 目录模式下「确定」会返回的目录：高亮的子文件夹优先，否则当前目录。
  /// 高亮项是不是目录由输入处记在 [_activeIsDirectory] 里，build 不再碰磁盘。
  String get _targetDirectory {
    final active = _active;
    if (active.isNotEmpty &&
        _activeIsDirectory &&
        !_samePath(active, _path)) {
      return active;
    }
    return _path;
  }

  void _finish() {
    if (_popped) {
      return;
    }
    final List<String> result;
    if (widget.directory) {
      final target = _targetDirectory;
      if (target.isEmpty) {
        return;
      }
      _lastDirectory = target;
      result = [target];
    } else {
      if (_selected.isEmpty) {
        return;
      }
      final paths = _files
          .map((entry) => entry.path)
          .where(_selected.contains)
          .toList(growable: false);
      result = paths.isEmpty ? _selected.toList() : paths;
      if (paths.isNotEmpty) {
        try {
          _lastDirectory = _normalize(File(paths.first).parent.path);
        } catch (_) {
          // 父目录不可用就不记忆。
        }
      }
    }
    _popped = true;
    // 与 _close 同理：按键回调里不当场卸载带焦点的子树。
    Future<void>.delayed(Duration.zero, () {
      if (!mounted) {
        return;
      }
      Navigator.of(context).pop(result);
    });
  }

  void _changeFilter(int index) {
    if (index == _filterIndex) {
      return;
    }
    setState(() {
      _filterIndex = index;
      _selected.clear();
    });
    _reload();
  }

  @override
  Widget build(BuildContext context) {
    final size = MediaQuery.sizeOf(context);
    // 窗口很窄 / 很矮时也要放得下：尺寸先按可用空间收紧，再夹到合理区间。
    final width = (size.width - 40).clamp(280.0, 860.0);
    final height = (size.height - 40).clamp(240.0, 580.0);
    // 窄了先砍预览栏，再窄砍侧栏，列表始终留着。
    final showPreview = width >= 660;
    final showSidebar = width >= 460;
    return Dialog(
      insetPadding: const EdgeInsets.all(20),
      backgroundColor: LunacColors.surface,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(10),
        side: BorderSide(color: LunacColors.border),
      ),
      child: Listener(
        // 鼠标侧键（CMD-063）：后退 = 退浏览历史；前进 = 走前进栈。
        // 与左上角的 ← / → 按钮走同一对方法，行为完全一致。
        onPointerDown: _handleSideButton,
        child: Focus(
          focusNode: _listFocus,
          // 不在 build 里抢焦点：焦点在首帧后由 initState 的 postFrame 回调请求，
          // 避免多引擎 focus_manager 在迭代中被改。
          autofocus: false,
          onKeyEvent: _handleKey,
          child: SizedBox(
            width: width,
            height: height,
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                _buildHeader(),
                _buildPathBar(),
                _buildSearchBar(),
                if (!widget.directory) _buildFilterBar(),
                Expanded(
                  child: Row(
                    children: [
                      if (showSidebar) _buildSidebar(),
                      if (showSidebar)
                        VerticalDivider(width: 1, color: LunacColors.border),
                      Expanded(child: _buildMain()),
                      if (showPreview) ...[
                        Container(width: 1, color: LunacColors.border),
                        _buildPreviewPane(),
                      ],
                    ],
                  ),
                ),
                _buildFooter(),
              ],
            ),
          ),
        ),
      ),
    );
  }

  Widget _buildHeader() {
    return Padding(
      padding: const EdgeInsets.fromLTRB(16, 13, 10, 6),
      child: Row(
        children: [
          Icon(
            widget.directory ? Icons.folder_open_outlined : Icons.attach_file,
            size: 18,
            color: LunacColors.accent,
          ),
          const SizedBox(width: 8),
          Expanded(
            child: Text(
              widget.title,
              style: TextStyle(
                color: LunacColors.text,
                fontSize: 13,
                fontWeight: FontWeight.w600,
              ),
            ),
          ),
          IconButton(
            tooltip: '关闭',
            onPressed: _close,
            icon: const Icon(Icons.close, size: 16),
            color: LunacColors.textDim,
            visualDensity: VisualDensity.compact,
          ),
        ],
      ),
    );
  }

  Widget _buildPathBar() {
    return Padding(
      padding: const EdgeInsets.fromLTRB(16, 0, 12, 8),
      child: Row(
        children: [
          IconButton(
            tooltip: '后退',
            onPressed: _history.isEmpty ? null : _back,
            icon: const Icon(Icons.arrow_back, size: 16),
            color: LunacColors.textDim,
            visualDensity: VisualDensity.compact,
          ),
          IconButton(
            tooltip: '前进',
            onPressed: _forwardHistory.isEmpty ? null : _forward,
            icon: const Icon(Icons.arrow_forward, size: 16),
            color: LunacColors.textDim,
            visualDensity: VisualDensity.compact,
          ),
          IconButton(
            tooltip: '刷新',
            onPressed: _loading ? null : _reload,
            icon: const Icon(Icons.refresh, size: 16),
            color: LunacColors.textDim,
            visualDensity: VisualDensity.compact,
          ),
          Expanded(
            child: TextField(
              controller: _pathText,
              focusNode: _pathFocus,
              style: TextStyle(color: LunacColors.text, fontSize: 12),
              // 与设置项 / 面板内输入框同口径：内凹石墨底 + 6px 硬角 + 1px 发丝描边。
              decoration: lunacInputDecoration(
                hintText: r'输入路径，例如 D:\Music 或 \\NAS\share',
                contentPadding: const EdgeInsets.symmetric(
                  horizontal: 10,
                  vertical: 8,
                ),
              ),
              onSubmitted: (value) {
                _go(value);
                // 跳转完把按键交还给列表（否则方向键会被输入框吃掉）。
                _listFocus.requestFocus();
              },
            ),
          ),
          const SizedBox(width: 6),
          LunacButton(
            label: '前往',
            tone: LunacButtonTone.primary,
            compact: true,
            onPressed: () => _go(_pathText.text),
          ),
        ],
      ),
    );
  }

  Widget _buildSearchBar() {
    return Padding(
      padding: const EdgeInsets.fromLTRB(16, 0, 16, 8),
      child: Row(
        children: [
          Expanded(
            child: TextField(
              controller: _searchText,
              focusNode: _searchFocus,
              style: TextStyle(color: LunacColors.text, fontSize: 12),
              cursorColor: LunacColors.accent,
              textAlignVertical: TextAlignVertical.center,
              onChanged: _setSearch,
              decoration: lunacInputDecoration(
                hintText: '搜索当前目录…',
                prefixIcon: const Icon(Icons.search, size: 14),
                contentPadding: const EdgeInsets.symmetric(
                  horizontal: 8,
                  vertical: 6,
                ),
                suffixIcon: _searchQuery.isEmpty
                    ? null
                    : IconButton(
                        tooltip: '清空搜索',
                        icon: const Icon(Icons.close, size: 14),
                        color: LunacColors.textMuted,
                        visualDensity: VisualDensity.compact,
                        constraints: const BoxConstraints(
                          minWidth: 26,
                          minHeight: 26,
                        ),
                        padding: EdgeInsets.zero,
                        onPressed: _clearSearch,
                      ),
              ).copyWith(
                prefixIconConstraints: const BoxConstraints(minWidth: 26),
                suffixIconConstraints: const BoxConstraints(minWidth: 26),
              ),
            ),
          ),
          if (_searchQuery.isNotEmpty) ...[
            const SizedBox(width: 8),
            Text(
              '${_navPaths.length} 项匹配',
              style: TextStyle(color: LunacColors.textMuted, fontSize: 10.5),
            ),
          ],
        ],
      ),
    );
  }

  Widget _buildFilterBar() {
    return Padding(
      padding: const EdgeInsets.fromLTRB(16, 0, 16, 8),
      child: Row(
        children: [
          Text(
            '文件类型',
            style: TextStyle(color: LunacColors.textDim, fontSize: 11),
          ),
          const SizedBox(width: 8),
          Expanded(
            child: Container(
              height: 30,
              padding: const EdgeInsets.symmetric(horizontal: 8),
              decoration: BoxDecoration(
                color: LunacColors.surfaceHover,
                borderRadius: BorderRadius.circular(6),
                border: Border.all(color: LunacColors.border),
              ),
              child: DropdownButtonHideUnderline(
                child: DropdownButton<int>(
                  value: _filterIndex,
                  isExpanded: true,
                  dropdownColor: LunacColors.surface,
                  style: TextStyle(color: LunacColors.text, fontSize: 11.5),
                  icon: Icon(
                    Icons.expand_more,
                    size: 16,
                    color: LunacColors.textDim,
                  ),
                  items: [
                    for (var i = 0; i < _filterOptions.length; i++)
                      DropdownMenuItem<int>(
                        value: i,
                        child: Text(
                          _filterOptionLabel(_filterOptions[i]),
                          overflow: TextOverflow.ellipsis,
                        ),
                      ),
                  ],
                  onChanged: (value) {
                    if (value != null) {
                      _changeFilter(value);
                    }
                  },
                ),
              ),
            ),
          ),
          const SizedBox(width: 10),
          Text(
            _path.isEmpty
                ? '${_drives.length} 个磁盘'
                : '${_folders.length} 个文件夹 · ${_files.length} 个文件',
            style: TextStyle(color: LunacColors.textMuted, fontSize: 10.5),
          ),
        ],
      ),
    );
  }

  static String _filterOptionLabel(PathFileFilter filter) {
    if (filter.allowsAll) {
      return '${filter.label} (*.*)';
    }
    final patterns = filter.extensions.map((ext) => '*.$ext').join(';');
    return '${filter.label} ($patterns)';
  }

  Widget _buildSidebar() {
    final width = 168.0;
    return SizedBox(
      width: width,
      child: ListView(
        padding: const EdgeInsets.fromLTRB(8, 4, 8, 8),
        children: [
          if (_quick.isNotEmpty) ...[
            _sidebarHeading('快速访问'),
            for (final shortcut in _quick)
              _sidebarRow(shortcut, selected: _samePath(_path, shortcut.path)),
          ],
          if (_drives.isNotEmpty) ...[
            const SizedBox(height: 6),
            _sidebarHeading('此电脑'),
            for (final drive in _drives)
              _sidebarRow(drive, selected: _samePath(_path, drive.path)),
          ],
        ],
      ),
    );
  }

  Widget _sidebarHeading(String text) {
    return Padding(
      padding: const EdgeInsets.fromLTRB(8, 6, 8, 4),
      child: Text(
        text,
        style: TextStyle(
          color: LunacColors.textMuted,
          fontSize: 10,
          fontWeight: FontWeight.w600,
          letterSpacing: .3,
        ),
      ),
    );
  }

  Widget _sidebarRow(_Shortcut shortcut, {required bool selected}) {
    return InkWell(
      onTap: () => _go(shortcut.path),
      borderRadius: BorderRadius.circular(5),
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 7),
        decoration: BoxDecoration(
          color: selected ? LunacColors.surfaceHover : Colors.transparent,
          borderRadius: BorderRadius.circular(5),
        ),
        child: Row(
          children: [
            Icon(
              shortcut.icon,
              size: 15,
              color: selected ? LunacColors.accent : LunacColors.textDim,
            ),
            const SizedBox(width: 7),
            Expanded(
              child: Text(
                shortcut.label,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  color: selected ? LunacColors.text : LunacColors.textDim,
                  fontSize: 11.5,
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }

  Widget _buildMain() {
    if (_loading) {
      return Center(
        child: Text(
          '正在读取…',
          style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
        ),
      );
    }
    if (_error.isNotEmpty) {
      return Center(
        child: Padding(
          padding: const EdgeInsets.all(16),
          child: Text(
            _error,
            textAlign: TextAlign.center,
            style: TextStyle(color: LunacColors.danger, fontSize: 11.5),
          ),
        ),
      );
    }
    if (_path.isEmpty) {
      return _buildDriveList();
    }
    final folders = _visibleFolders;
    final files = _visibleFiles;
    if (folders.isEmpty && files.isEmpty) {
      return Center(
        child: Padding(
          padding: const EdgeInsets.all(16),
          child: Text(
            _searchQuery.isEmpty
                ? (widget.directory ? '这个目录里没有子文件夹' : '这个目录里没有匹配的文件')
                : '没有匹配「$_searchQuery」的条目',
            textAlign: TextAlign.center,
            style: TextStyle(color: LunacColors.textMuted, fontSize: 11),
          ),
        ),
      );
    }
    return ListView(
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
      children: [
        for (final folder in folders)
          _entryRow(
            folder,
            icon: Icons.folder_outlined,
            subtitle: '文件夹',
            // 单击立刻高亮 + 出预览（0ms），350ms 内再点一次才进目录。
            selected: _samePath(_active, folder.path),
            onTap: () => _selectEntry(folder),
          ),
        for (final file in files)
          _entryRow(
            file,
            icon: Icons.insert_drive_file_outlined,
            subtitle: _fileSubtitle(file),
            selected: _selected.contains(file.path),
            active: _samePath(_active, file.path),
            // 单击立刻高亮 + 出预览（0ms），350ms 内再点一次才确认。
            onTap: () => _selectEntry(file),
          ),
      ],
    );
  }

  Widget _buildDriveList() {
    return ListView(
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
      children: [
        for (final drive in _drives)
          InkWell(
            // 单击立刻高亮 + 出预览（0ms），350ms 内再点一次才进入盘根。
            onTap: () => _tapDrive(drive),
            borderRadius: BorderRadius.circular(4),
            child: Container(
              padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
              decoration: BoxDecoration(
                color: _samePath(_active, drive.path)
                    ? LunacColors.surfaceHover
                    : Colors.transparent,
                borderRadius: BorderRadius.circular(4),
                border: Border.all(
                  color: _samePath(_active, drive.path)
                      ? LunacColors.accent
                      : Colors.transparent,
                ),
              ),
              child: Row(
                children: [
                  Icon(
                    Icons.storage_outlined,
                    size: 16,
                    color: LunacColors.textDim,
                  ),
                  const SizedBox(width: 8),
                  Text(
                    drive.label,
                    style: TextStyle(color: LunacColors.text, fontSize: 12),
                  ),
                ],
              ),
            ),
          ),
      ],
    );
  }

  /// 盘符行的单击：高亮 + 预览；350ms 内第二击才进盘根。
  void _tapDrive(_Shortcut drive) {
    if (_isSecondTap(drive.path)) {
      _go(drive.path);
      return;
    }
    setState(() {
      _active = drive.path;
      _activeIsDirectory = true;
    });
    _updatePreview(drive.path, directory: true);
  }

  String _fileSubtitle(_Entry entry) {
    final name = _leaf(entry.path);
    final dot = name.lastIndexOf('.');
    final ext = dot >= 0 && dot < name.length - 1
        ? name.substring(dot + 1).toUpperCase()
        : '文件';
    final size = formatPickerFileSize(entry.size);
    return size.isEmpty ? ext : '$ext · $size';
  }

  Widget _entryRow(
    _Entry entry, {
    required IconData icon,
    required String subtitle,
    bool selected = false,
    bool active = false,
    required VoidCallback onTap,
  }) {
    final row = InkWell(
      onTap: onTap,
      borderRadius: BorderRadius.circular(4),
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
        decoration: BoxDecoration(
          // 勾选 / 高亮共用同一层底色；高亮额外描一圈主色边。
          color: selected || active
              ? LunacColors.surfaceHover
              : Colors.transparent,
          borderRadius: BorderRadius.circular(4),
          border: Border.all(
            color: active
                ? LunacColors.accent
                : selected
                ? LunacColors.divider
                : Colors.transparent,
          ),
        ),
        child: Row(
          children: [
            Icon(
              icon,
              size: 16,
              color: entry.directory
                  ? LunacColors.accent
                  : LunacColors.textDim,
            ),
            const SizedBox(width: 8),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    _leaf(entry.path),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(color: LunacColors.text, fontSize: 12),
                  ),
                  Text(
                    subtitle,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      color: LunacColors.textMuted,
                      fontSize: 9.5,
                    ),
                  ),
                ],
              ),
            ),
            if (selected)
              Icon(Icons.check, size: 15, color: LunacColors.accent),
          ],
        ),
      ),
    );
    return row;
  }

  /// 右侧预览栏：图片缩略图 / 文本片段 / 文件夹概要 / 未选中提示。
  /// 数据来自 `_updatePreview()` 的缓存，这里只画，不碰磁盘。
  Widget _buildPreviewPane() {
    final data = _previewData;
    return Container(
      width: 220,
      padding: const EdgeInsets.fromLTRB(12, 10, 12, 10),
      alignment: Alignment.topLeft,
      child: data == null
          ? Text(
              '选择文件或文件夹以预览',
              style: TextStyle(color: LunacColors.textMuted, fontSize: 10.5),
            )
          : ListView(
              padding: EdgeInsets.zero,
              children: [
                _previewBody(data),
                const SizedBox(height: 10),
                Text(
                  data.name,
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    color: LunacColors.text,
                    fontSize: 12,
                    fontWeight: FontWeight.w600,
                  ),
                ),
                const SizedBox(height: 4),
                Text(
                  data.sizeLabel,
                  style: TextStyle(color: LunacColors.textMuted, fontSize: 10),
                ),
                const SizedBox(height: 2),
                Text(
                  data.path,
                  maxLines: 3,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(color: LunacColors.textDim, fontSize: 10),
                ),
                if (data.modelHint) ...[
                  const SizedBox(height: 6),
                  Text(
                    '包含 .model3.json（可用于桌宠模型）',
                    style: TextStyle(
                      color: LunacColors.accent,
                      fontSize: 10,
                    ),
                  ),
                ],
              ],
            ),
    );
  }

  Widget _previewBody(_PreviewData data) {
    if (data.isImage) {
      return ClipRRect(
        borderRadius: BorderRadius.circular(4),
        child: Container(
          height: 132,
          width: double.infinity,
          color: LunacColors.background,
          alignment: Alignment.center,
          child: Image.file(
            File(data.path),
            fit: BoxFit.contain,
            // 缩略图只解码到 240 宽，原图再大也不占内存。
            cacheWidth: 240,
            // 坏图 / 不支持的解码器：退回图标，不留红屏。
            errorBuilder: (_, _, _) => Icon(
              Icons.broken_image_outlined,
              size: 28,
              color: LunacColors.textMuted,
            ),
          ),
        ),
      );
    }
    if (data.directory) {
      return Container(
        height: 96,
        width: double.infinity,
        alignment: Alignment.center,
        child: Icon(
          Icons.folder_outlined,
          size: 34,
          color: LunacColors.accent,
        ),
      );
    }
    if (data.text.trim().isEmpty) {
      return Container(
        height: 96,
        width: double.infinity,
        alignment: Alignment.center,
        child: Icon(
          Icons.insert_drive_file_outlined,
          size: 30,
          color: LunacColors.textMuted,
        ),
      );
    }
    return Container(
      constraints: const BoxConstraints(maxHeight: 200),
      padding: const EdgeInsets.all(8),
      decoration: BoxDecoration(
        color: LunacColors.background,
        borderRadius: BorderRadius.circular(4),
        border: Border.all(color: LunacColors.border),
      ),
      child: SingleChildScrollView(
        child: Text(
          data.text,
          style: TextStyle(
            color: LunacColors.textDim,
            fontSize: 10,
            height: 1.35,
          ),
        ),
      ),
    );
  }

  Widget _buildFooter() {
    final summary = widget.directory
        ? (_path.isEmpty ? '选择一个文件夹' : _targetDirectory)
        : _selected.isEmpty
        ? '还没有选择文件'
        : widget.multiple
        ? '已选 ${_selected.length} 个文件'
        : _selected.first;
    return Container(
      padding: const EdgeInsets.fromLTRB(16, 8, 16, 12),
      decoration: BoxDecoration(
        border: Border(top: BorderSide(color: LunacColors.border)),
      ),
      child: Row(
        children: [
          Expanded(
            child: Text(
              summary,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(color: LunacColors.textMuted, fontSize: 10.5),
            ),
          ),
          const SizedBox(width: 8),
          LunacButton(
            label: '取消',
            tone: LunacButtonTone.ghost,
            compact: true,
            onPressed: _close,
          ),
          const SizedBox(width: 4),
          LunacButton(
            label: _chooseLabel,
            tone: LunacButtonTone.primary,
            compact: true,
            onPressed: _canChoose ? _finish : null,
          ),
        ],
      ),
    );
  }

  static bool _samePath(String a, String b) {
    if (a.trim().isEmpty || b.trim().isEmpty) {
      return false;
    }
    return _normalize(a).toLowerCase() == _normalize(b).toLowerCase();
  }
}
