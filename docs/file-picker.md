# 统一文件 / 目录选择器（2026-11-23）

所有应用内的「选择文件 / 选择目录」入口都必须走同一套自绘选择器，不再直接弹
Windows 的 `GetOpenFileNameW` / `IFileOpenDialog`（保存对话框除外）。

## 主窗（Flutter）

实现：`app-flutter/lib/search/folder_picker.dart`

- `pickFolderDialog`：选一个目录（音乐目录、工作区、转换输出目录、桌宠模型文件夹…）；
- `pickFileDialog`：选一个文件；
- `pickFilesDialog`：多选文件；
- `PathFileFilter`：`标签 + 扩展名列表`，`*` = 所有文件；
  内置 `imageFileFilter` / `audioFileFilter` / `videoFileFilter` / `pdfFileFilter` /
  `playlistFileFilter` / `programFileFilter` / `tuningPresetFileFilter` /
  `impulseResponseFileFilter` / `referenceAudioFileFilter`。

界面固定形态（与音乐插件「添加音乐目录」一致）：

- 左侧「快速访问」（桌面 / 下载 / 文档 / 图片 / 音乐 / 视频 / OneDrive）+
  「此电脑」盘符；
- 顶部路径输入 + 后退 / 上一级 / 刷新 / 前往；
- 文件模式有「文件类型」下拉（默认「所有支持的文件」，末尾保留「所有文件」）；
- 多选时按文件切换勾选，底部显示「选择 N 个文件」；
- 目录模式只列文件夹，选当前目录。

调用点（2026-11-23 已切换）：

| 入口 | 模式 | 过滤 |
| --- | --- | --- |
| 音乐 → 添加音乐目录 | 目录 | — |
| 音乐 → 添加队列文件 | 多文件 | 音频 |
| 音乐 → 打开 / 导入播放列表 | 单文件 | m3u / m3u8 / pls |
| 文件转换 → 选择文件 | 多文件 | 按页签：PDF / 视频 / 音频 / 图片 |
| 文件转换 → 保存目录 | 目录 | — |
| OCR → 选择文件 | 单文件 | 图片 |
| 设置 → 背景图片 | 单文件 | 图片 |
| 调音 → 导入预设 / 选择 IR | 单文件 | json / wav·flac·aiff |
| 桌宠 → 参考音频 | 单文件 | 音频 |
| 桌宠 → 模型文件夹 | 目录 | — |
| AI 工作区 | 目录 | — |
| 快捷启动 → 添加启动项 | 多文件 | 程序 / 快捷方式 + 所有文件 |

## 桌宠原生 WebView

`pet.rs` 的 `HOST_HTML` 里有同一套结构的 HTML 选择器（`#picker`）：

- 左侧快速访问 / 此电脑由 Rust `list_dir_json` 统一给出（不猜环境变量）；
- 顶部路径栏、上一级、前往；
- 目录里显示子文件夹 + `*.model3.json`（只做提示，确认的是整个文件夹）；
- 打开时若控制台没开，窗口临时放大到 780×720，关闭恢复
  （`picker-size`；`WM_EXITSIZEMOVE` 不把选择器坐标写成桌宠位置）。

## 纪律

- 新增文件入口时**先加 `PathFileFilter`**，再调用 `pickFileDialog` / `pickFilesDialog`；
  不允许再写 `GetOpenFileNameW` 的前端按钮。
- 目录选择不要用「选单个模型 / 单个文件」代替；模型 / 运行包必须选整个文件夹。
- 选择器只做「列目录 + 选已存在路径」，不创建 / 删除 / 改名。

## 验证

- `test/folder_picker_test.dart`：扩展名匹配、组合筛选、文件大小格式；
- `test/folder_picker_dialog_test.dart`：真实临时目录下列表过滤、单选返回、目录返回；
- `pet::tests::dir_listing_exposes_folders_models_and_quick_access` +
  `model_folder_import_recurses_and_persists_the_model`；
- `music::tests::import_playlist_path_parses_an_explicit_file_without_a_dialog`；
- `HOST_HTML` 钩子测试覆盖 `#picker` / `list-dir` / `import-model-dir` / `picker-size`。
