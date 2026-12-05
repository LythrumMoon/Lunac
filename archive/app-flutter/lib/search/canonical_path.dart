// 文件路径的「同一个文件」判据（CMD-130A）。
//
// **为什么需要它**：同一个文件会以三种写法到达界面 —— `harness.rs`（工具回执里的
// 裸文件名）、`core-agent/src/harness.rs`（工作区相对）、`D:\cc\...\harness.rs`
// （绝对）。三种写法字符串都不相等，于是「改动文件」列表出现三行、Preview 开出三个
// 标签，而快照查找一个都对不上（Rust 侧 `change_review::canonical_path` 同一套规则）。
//
// 规则固定三步，不做 IO、不猜软链接：
//   1. 相对路径按工作区根解析成绝对路径（工作区为空时保留原文）；
//   2. `/` 统一成 `\`，去掉多余的尾部分隔符；
//   3. 小写 —— Windows 文件系统大小写不敏感。
//
// 非 Windows 平台仍然套用同一套规则：这是**判据**，不是路径转换；判等时更严格只会
// 让两个本该合并的写法各自成行，不会把两个不同文件合成一个（大小写不同的两个真实
// 文件在 Windows 上本来就无法共存）。因此这里不读 `Platform`：判据必须与平台无关，
// 单测也才能在任意 host 上跑出同一结果。

/// 是否是绝对路径（`C:\x` / `\\server\share` / Unix `/x`）。
bool isAbsoluteFilePath(String path) {
  if (path.startsWith(r'\\')) {
    return true;
  }
  if (RegExp(r'^[A-Za-z]:[\\/]').hasMatch(path)) {
    return true;
  }
  return path.startsWith('/');
}

/// 把 [path] 规范成「同一个文件」的判据键。
///
/// [workspace] 是工作区根（可空）。相对路径会拼在它后面；工作区本身也会被规范化，
/// 这样 `D:\cc\proj` 与 `d:\cc\proj\` 给出同一把键。
String canonicalFileKey(String path, [String workspace = '']) {
  var text = path.trim().replaceAll('/', r'\');
  if (text.isEmpty) {
    return '';
  }
  final root = workspace.trim().replaceAll('/', r'\');
  if (root.isNotEmpty && !isAbsoluteFilePath(text)) {
    text = root.endsWith(r'\') ? '$root$text' : '$root\\$text';
  }
  while (text.length > 3 && text.endsWith(r'\')) {
    text = text.substring(0, text.length - 1);
  }
  return text.toLowerCase();
}

/// 给用户看的短路径：取相对工作区的部分（拿不到就原样返回）。
String displayRelativePath(String path, [String workspace = '']) {
  final key = canonicalFileKey(path, workspace);
  final root = canonicalFileKey(workspace);
  if (root.isEmpty || key == root) {
    return path.trim();
  }
  final prefix = root.endsWith(r'\') ? root : '$root\\';
  if (key.startsWith(prefix) && key.length > prefix.length) {
    return path.trim().replaceAll('/', r'\').substring(prefix.length);
  }
  return path.trim();
}

/// 该路径是否落在构建 / 缓存目录里（不该算作「AI 改过的文件」）。
///
/// `cargo test` / `flutter build` 会往 `target/`、`build/`、`.dart_tool/` 里写几万个
/// 文件；`.git/` 里的变动更不是用户的改动。这些目录下的文件一旦进了「改动文件」，
/// Preview 会被刷屏，用户真正的改动被淹掉。
bool isBuildOrCachePath(String path) {
  const segments = <String>{
    'target',
    'build',
    '.git',
    '.dart_tool',
    '.gradle',
    'node_modules',
    'ephemeral',
    '.idea',
    // 下面这些不叫「构建目录」，但同样是**命令自己写出来的副作用**，不是 AI 的
    // 改动（2026-12-05 口径：一回合只改 3 个文件，卡里却列出十几个）：
    //   · `tool-outputs/` / `scratch/` / `conclusions/` —— 工具回执与实验产物落盘；
    //   · `.cargo/` / `.rustup/` / `.pub-cache/` —— 包管理器缓存；
    //   · `__pycache__` / `.venv` / `venv` —— Python 运行时。
    'tool-outputs',
    'scratch',
    'conclusions',
    '.cargo',
    '.rustup',
    '.pub-cache',
    '__pycache__',
    '.venv',
    'venv',
  };
  final normalized = path.trim().replaceAll('/', r'\').toLowerCase();
  if (normalized.isEmpty) {
    return false;
  }
  for (final segment in normalized.split(r'\')) {
    if (segments.contains(segment)) {
      return true;
    }
  }
  return false;
}
