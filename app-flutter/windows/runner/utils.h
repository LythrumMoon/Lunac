#ifndef RUNNER_UTILS_H_
#define RUNNER_UTILS_H_

#include <windows.h>

#include <string>
#include <vector>

// Creates a console for the process, and redirects stdout and stderr to
// it for both the runner and the Flutter library.
void CreateAndAttachConsole();

// Takes a null-terminated wchar_t* encoded in UTF-16 and returns a std::string
// encoded in UTF-8. Returns an empty std::string on failure.
std::string Utf8FromUtf16(const wchar_t* utf16_string);

// Gets the command line arguments passed in as a std::vector<std::string>,
// encoded in UTF-8. Returns an empty std::vector<std::string> on failure.
std::vector<std::string> GetCommandLineArguments();

// 剪贴板里的**文件**（资源管理器 Ctrl+C 复制出来的 CF_HDROP）→ UTF-8 完整路径。
//
// Flutter 的 Clipboard 只读纯文本，复制文件时剪贴板里没有文本，所以对话输入框
// 的 Ctrl+V 需要这条原生通道（`lunac/clipboard` 的 files 方法）。
// 没有文件 / 剪贴板被别的进程占着时返回空表。
std::vector<std::string> ClipboardFilePaths();

// WM_DROPFILES 的 HDROP → UTF-8 完整路径，并释放句柄（DragFinish）。
std::vector<std::string> TakeDropPaths(HDROP drop);

// ── 多窗口共用的 Win32 小工具 ─────────────────────────────────────
//
// 2026-11-26（CMD-024）：`plugin_window.cpp` 与 `attachment_window.cpp` 各有一份
// 一模一样的拷贝（透明背景 / DPI 缩放 / 工作区 / UTF-8 互转），合并到这里，
// 以后只改一处。

// 让窗口背景透明（ACCENT_ENABLE_TRANSPARENTGRADIENT + 全透明色）：
// 面板自己画底色，窗口本身不能有一块不透明底。
void MakeWindowTransparent(HWND hwnd);

// 窗口所在显示器的缩放系数（96 DPI = 1.0）；拿不到时为 1.0。
double DpiScaleOf(HWND hwnd);

// 窗口所在显示器的工作区（物理像素；拿不到时退回 1280x720）。
RECT WorkAreaOf(HWND hwnd);

// UTF-8（Dart 侧）→ UTF-16（Win32 API）。
std::wstring WideFromUtf8(const std::string& text);

// UTF-16（Win32 API）→ UTF-8（回给 Dart）；内部委托 Utf8FromUtf16。
std::string Utf8FromWide(const std::wstring& text);

#endif  // RUNNER_UTILS_H_
