#include "flutter_window.h"

#include <flutter/standard_method_codec.h>
#include <shellapi.h>

#include <cmath>
#include <cstdint>
#include <optional>
#include <string>
#include <vector>

#include "attachment_window.h"
#include "flutter/generated_plugin_registrant.h"
#include "plugin_window.h"
#include "utils.h"

namespace {

// Posted by the Rust hotkey / single-instance threads (see
// rust/src/hotkey.rs: WAKE_MESSAGE / ACTIVATE_MESSAGE).
constexpr UINT kLunacWakeMessage = WM_APP + 1;
constexpr UINT kLunacActivateMessage = WM_APP + 2;

}  // namespace

FlutterWindow::FlutterWindow(const flutter::DartProject& project)
    : project_(project) {}

FlutterWindow::~FlutterWindow() {}

bool FlutterWindow::OnCreate() {
  if (!Win32Window::OnCreate()) {
    return false;
  }

  RECT frame = GetClientArea();

  // The size here must match the window dimensions to avoid unnecessary surface
  // creation / destruction in the startup path.
  flutter_controller_ = std::make_unique<flutter::FlutterViewController>(
      frame.right - frame.left, frame.bottom - frame.top, project_);
  // Ensure that basic setup of the controller was successful.
  if (!flutter_controller_->engine() || !flutter_controller_->view()) {
    return false;
  }
  RegisterPlugins(flutter_controller_->engine());
  SetChildContent(flutter_controller_->view()->GetNativeWindow());

  // CMD-105：主搜索窗是透明分层窗，不再强行套 Win11 的圆角偏好 ——
  // 之前那层「玻璃方块」就是圆角属性把透明画布裁成了一块底板。
  // 插件窗（plugin_window.cpp）保持原样：不透明窗口仍要自然圆角。

  // File drop: accept WM_DROPFILES and forward paths to Dart ("lunac/drop").
  DragAcceptFiles(GetHandle(), TRUE);
  drop_channel_ =
      std::make_unique<flutter::MethodChannel<flutter::EncodableValue>>(
          flutter_controller_->engine()->messenger(), "lunac/drop",
          &flutter::StandardMethodCodec::GetInstance());

  // Attachment drawer bridge: forward the path list to the second window, and
  // receive its "remove" requests back on this engine.
  attach_channel_ =
      std::make_unique<flutter::MethodChannel<flutter::EncodableValue>>(
          flutter_controller_->engine()->messenger(), "lunac/attach-host",
          &flutter::StandardMethodCodec::GetInstance());
  AttachmentWindow::GetInstance()->SetHostChannel(attach_channel_.get());
  // CMD-033：主窗句柄在 OnCreate 就交出去，别只等 SetNextFrameCallback ——
  // 首帧回调在 --background 启动下可能晚到，抽屉那边会一直拿不到主窗。
  AttachmentWindow::GetInstance()->AttachToMainWindow(GetHandle());
  attach_channel_->SetMethodCallHandler(
      [](const flutter::MethodCall<flutter::EncodableValue>& call,
         std::unique_ptr<flutter::MethodResult<flutter::EncodableValue>>
             result) {
        const std::string& method = call.method_name();
        if (method == "update") {
          std::vector<std::string> files;
          if (const auto* list =
                  std::get_if<flutter::EncodableList>(call.arguments())) {
            for (const auto& item : *list) {
              if (const auto* path = std::get_if<std::string>(&item)) {
                files.push_back(*path);
              }
            }
          }
          AttachmentWindow::GetInstance()->UpdateFiles(files);
          result->Success();
          return;
        }
        if (method == "warmup") {
          // Create the second engine ahead of time (window stays hidden at
          // width 0) so the first file paste does not stall on engine startup.
          AttachmentWindow::GetInstance()->WarmUp();
          result->Success();
          return;
        }
        if (method == "visible") {
          const auto* visible = std::get_if<bool>(call.arguments());
          if (visible != nullptr) {
            if (*visible) {
              AttachmentWindow::GetInstance()->SyncToMainWindow();
            } else {
              AttachmentWindow::GetInstance()->HideDrawer();
            }
          }
          result->Success();
          return;
        }
        if (method == "shutdown") {
          AttachmentWindow::GetInstance()->Shutdown();
          result->Success();
          return;
        }
        if (method == "appForeground") {
          // The main window and the drawer are two top-level windows of the
          // same process; "hide on blur" must not fire while either of them is
          // in front (they act as one surface).
          HWND foreground = ::GetForegroundWindow();
          DWORD foreground_pid = 0;
          if (foreground != nullptr) {
            ::GetWindowThreadProcessId(foreground, &foreground_pid);
          }
          result->Success(
              flutter::EncodableValue(foreground_pid == ::GetCurrentProcessId()));
          return;
        }
        result->NotImplemented();
      });

  // Wake bridge: Dart asks for the window handle once and hands it to the Rust
  // hotkey thread, which posts WM_APP messages back (event-driven wake instead
  // of polling a counter in the background).
  wake_channel_ =
      std::make_unique<flutter::MethodChannel<flutter::EncodableValue>>(
          flutter_controller_->engine()->messenger(), "lunac/wake",
          &flutter::StandardMethodCodec::GetInstance());
  wake_channel_->SetMethodCallHandler(
      [this](const flutter::MethodCall<flutter::EncodableValue>& call,
             std::unique_ptr<flutter::MethodResult<flutter::EncodableValue>>
                 result) {
        if (call.method_name() == "hwnd") {
          result->Success(flutter::EncodableValue(static_cast<int64_t>(
              reinterpret_cast<intptr_t>(GetHandle()))));
          return;
        }
        result->NotImplemented();
      });

  // Clipboard bridge: Explorer "copy file" puts a CF_HDROP in the clipboard
  // (no plain text), which Flutter's Clipboard API cannot see. The chat input
  // asks for the path list on Ctrl+V. Channel name matches
  // lib/platform/clipboard_files.dart.
  clipboard_channel_ =
      std::make_unique<flutter::MethodChannel<flutter::EncodableValue>>(
          flutter_controller_->engine()->messenger(), "lunac/clipboard",
          &flutter::StandardMethodCodec::GetInstance());
  clipboard_channel_->SetMethodCallHandler(
      [](const flutter::MethodCall<flutter::EncodableValue>& call,
         std::unique_ptr<flutter::MethodResult<flutter::EncodableValue>>
             result) {
        if (call.method_name() == "files") {
          flutter::EncodableList files;
          for (const auto& path : ClipboardFilePaths()) {
            files.emplace_back(flutter::EncodableValue(path));
          }
          result->Success(flutter::EncodableValue(files));
          return;
        }
        result->NotImplemented();
      });

  // CMD-078: inline attachment drawer window shape. The drawer is rendered by
  // this same Flutter engine now; native only shifts the window's left edge and
  // width so the search bar keeps its screen position.
  app_window_channel_ =
      std::make_unique<flutter::MethodChannel<flutter::EncodableValue>>(
          flutter_controller_->engine()->messenger(), "lunac/app-window",
          &flutter::StandardMethodCodec::GetInstance());
  app_window_channel_->SetMethodCallHandler(
      [this](const flutter::MethodCall<flutter::EncodableValue>& call,
             std::unique_ptr<flutter::MethodResult<flutter::EncodableValue>>
                 result) {
        const std::string& method = call.method_name();
        if (method == "expandLeft") {
          int width_dip = 0;
          if (const auto* as_int =
                  std::get_if<int32_t>(call.arguments())) {
            width_dip = *as_int;
          } else if (const auto* as_int64 =
                         std::get_if<int64_t>(call.arguments())) {
            width_dip = static_cast<int>(*as_int64);
          } else if (const auto* as_double =
                         std::get_if<double>(call.arguments())) {
            width_dip = static_cast<int>(std::lround(*as_double));
          }
          result->Success(flutter::EncodableValue(ExpandLeft(width_dip)));
          return;
        }
        if (method == "collapseLeft") {
          CollapseLeft();
          result->Success();
          return;
        }
        result->NotImplemented();
      });

  // Plugin windows bridge (2026-11-13): independent windows for music / proxy /
  // convert / ocr / chat. Policy (max two + "close the oldest?" prompt) lives in
  // Dart; C++ only executes open/close and reports "closed" back.
  PluginWindowManager::GetInstance()->SetMainWindow(GetHandle());
  plugin_channel_ =
      std::make_unique<flutter::MethodChannel<flutter::EncodableValue>>(
          flutter_controller_->engine()->messenger(), "lunac/plugin-host",
          &flutter::StandardMethodCodec::GetInstance());
  PluginWindowManager::GetInstance()->SetHostChannel(plugin_channel_.get());
  plugin_channel_->SetMethodCallHandler(
      [](const flutter::MethodCall<flutter::EncodableValue>& call,
         std::unique_ptr<flutter::MethodResult<flutter::EncodableValue>>
             result) {
        auto* manager = PluginWindowManager::GetInstance();
        const std::string& method = call.method_name();
        if (method == "open") {
          const auto* args =
              std::get_if<flutter::EncodableMap>(call.arguments());
          if (args == nullptr) {
            result->Error("bad_args", "open expects a map");
            return;
          }
          auto str = [&args](const char* key) -> std::string {
            auto it = args->find(flutter::EncodableValue(key));
            if (it == args->end()) {
              return std::string();
            }
            const auto* value = std::get_if<std::string>(&it->second);
            return value != nullptr ? *value : std::string();
          };
          auto num = [&args](const char* key, int fallback) -> int {
            auto it = args->find(flutter::EncodableValue(key));
            if (it == args->end()) {
              return fallback;
            }
            if (const auto* value = std::get_if<int32_t>(&it->second)) {
              return *value;
            }
            if (const auto* value64 = std::get_if<int64_t>(&it->second)) {
              return static_cast<int>(*value64);
            }
            if (const auto* value = std::get_if<double>(&it->second)) {
              return static_cast<int>(*value);
            }
            return fallback;
          };
          // Attachments carried from the main window (OCR / convert need them).
          std::vector<std::string> attachments;
          auto files_it = args->find(flutter::EncodableValue("attachments"));
          if (files_it != args->end()) {
            if (const auto* list =
                    std::get_if<flutter::EncodableList>(&files_it->second)) {
              for (const auto& item : *list) {
                if (const auto* path = std::get_if<std::string>(&item)) {
                  attachments.push_back(*path);
                }
              }
            }
          }
          const bool ok =
              manager->Open(str("id"), str("title"), num("width", 820),
                            num("height", 560), num("minWidth", 300),
                            num("minHeight", 200), attachments, str("query"));
          // "limit" tells Dart to ask the user (close the oldest one or not);
          // the 2-window cap itself is enforced here.
          result->Success(flutter::EncodableValue(
              ok ? std::string("opened") : std::string("limit")));
          return;
        }
        if (method == "close") {
          const auto* id = std::get_if<std::string>(call.arguments());
          if (id != nullptr) {
            manager->Close(*id);
          }
          result->Success();
          return;
        }
        if (method == "list") {
          flutter::EncodableList ids;
          // 2026-11-26（CMD-024）：以前这里写死 5 个 id，`plugin-console` 之类
          // 新插件永远不出现在「已开窗口」里。改由管理器给出真实清单。
          for (const auto& id : manager->OpenIds()) {
            ids.emplace_back(flutter::EncodableValue(id));
          }
          result->Success(flutter::EncodableValue(ids));
          return;
        }
        if (method == "oldest") {
          result->Success(
              flutter::EncodableValue(manager->OldestOpenId()));
          return;
        }
        if (method == "count") {
          result->Success(flutter::EncodableValue(manager->PluginOpenCount()));
          return;
        }
        if (method == "closeAll") {
          manager->CloseAll();
          result->Success();
          return;
        }
        result->NotImplemented();
      });

  // Sandbox preview bridge (main engine side): the preview is a plugin window
  // with id "sandbox" that opens beside the main window. It does not consume
  // the two-plugin quota (see plugin_window.cpp).
  sandbox_channel_ =
      std::make_unique<flutter::MethodChannel<flutter::EncodableValue>>(
          flutter_controller_->engine()->messenger(), "lunac/sandbox-host",
          &flutter::StandardMethodCodec::GetInstance());
  sandbox_channel_->SetMethodCallHandler(
      [this](const flutter::MethodCall<flutter::EncodableValue>& call,
             std::unique_ptr<flutter::MethodResult<flutter::EncodableValue>>
                 result) {
        if (call.method_name() == "open") {
          const bool ok = PluginWindowManager::GetInstance()->Open(
              "sandbox", "Sandbox", 860, 560, 560, 380,
              std::vector<std::string>(), std::string(), GetHandle());
          result->Success(flutter::EncodableValue(ok));
          return;
        }
        if (call.method_name() == "close") {
          PluginWindowManager::GetInstance()->Close("sandbox");
          result->Success();
          return;
        }
        result->NotImplemented();
      });

  // Capture the liveness token by value, never `this` by reference: the engine
  // may deliver this frame after the window started tearing down.
  std::shared_ptr<bool> alive = alive_;
  flutter_controller_->engine()->SetNextFrameCallback([this, alive]() {
    if (!*alive) {
      return;
    }
    this->Show();
    // CMD-078: the attachment drawer is now rendered by this same engine, so no
    // second engine is created here. Keep the legacy window attached for the
    // dormant compatibility channel only.
    AttachmentWindow::GetInstance()->AttachToMainWindow(GetHandle());
  });

  // Flutter can complete the first frame before the "show window" callback is
  // registered. The following call ensures a frame is pending to ensure the
  // window is shown. It is a no-op if the first frame hasn't completed yet.
  flutter_controller_->ForceRedraw();

  return true;
}

int FlutterWindow::ExpandLeft(int extra_width_dip) {
  HWND hwnd = GetHandle();
  if (hwnd == nullptr || extra_width_dip <= 0) {
    return 0;
  }
  RECT current = {};
  if (!::GetWindowRect(hwnd, &current)) {
    return 0;
  }
  if (!left_expanded_) {
    collapsed_rect_ = current;
    left_expanded_ = true;
  }

  // DIP -> physical pixels. The runner is per-monitor DPI aware, so the window
  // rectangle is in physical pixels while Dart sends logical pixels.
  const double scale = DpiScaleOf(hwnd);
  int extra_px = static_cast<int>(std::lround(extra_width_dip * scale));

  // Never let the drawer leave the monitor work area: clamp the leftward shift.
  MONITORINFO monitor_info = {};
  monitor_info.cbSize = sizeof(monitor_info);
  HMONITOR monitor = ::MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
  if (monitor != nullptr && ::GetMonitorInfo(monitor, &monitor_info)) {
    const int collapsed_width_px =
        collapsed_rect_.right - collapsed_rect_.left;
    const int target_left = current.right - collapsed_width_px - extra_px;
    const int min_left = monitor_info.rcWork.left;
    if (target_left < min_left) {
      extra_px = current.right - collapsed_width_px - min_left;
    }
  }
  if (extra_px < 0) {
    extra_px = 0;
  }

  const int collapsed_width_px = collapsed_rect_.right - collapsed_rect_.left;
  const int width_px = collapsed_width_px + extra_px;
  const int left_px = current.right - width_px;
  ::SetWindowPos(hwnd, nullptr, left_px, current.top, width_px,
                 current.bottom - current.top,
                 SWP_NOZORDER | SWP_NOACTIVATE);
  return static_cast<int>(std::lround(static_cast<double>(extra_px) / scale));
}

void FlutterWindow::CollapseLeft() {
  if (!left_expanded_) {
    return;
  }
  left_expanded_ = false;
  HWND hwnd = GetHandle();
  if (hwnd == nullptr) {
    return;
  }
  RECT current = {};
  if (!::GetWindowRect(hwnd, &current)) {
    return;
  }
  const int collapsed_width_px = collapsed_rect_.right - collapsed_rect_.left;
  ::SetWindowPos(hwnd, nullptr, current.right - collapsed_width_px,
                 current.top, collapsed_width_px,
                 current.bottom - current.top,
                 SWP_NOZORDER | SWP_NOACTIVATE);
}

void FlutterWindow::OnDestroy() {
  // 2026-11-26（CMD-024）：收尾顺序决定 release 会不会在
  // flutter_windows.dll 里炸（0xC000041D）。旧代码直接 reset controller，而
  // 附件抽屉 / 插件窗仍握着本引擎的 host channel 指针，插件窗还在跑引擎；
  // 主引擎一拆，它们的下一次回调就写进已释放的 messenger。
  // 顺序：先断回调 → 再让卫星窗口退场 → 最后拆本引擎。

  // 1) 迟到的帧回调不要再去 Show()/碰窗口。
  *alive_ = false;

  // 2) 卫星窗口的 host channel 一律摘掉（它们会 InvokeMethod 回这个引擎）。
  AttachmentWindow::GetInstance()->SetHostChannel(nullptr);
  PluginWindowManager::GetInstance()->SetHostChannel(nullptr);

  // 3) 停靠的外部应用窗还原、插件窗真正拆掉、抽屉窗关掉。
  PluginWindowManager::GetInstance()->UndockApp();
  PluginWindowManager::GetInstance()->CloseAll();
  AttachmentWindow::GetInstance()->Shutdown();

  // 4) 本引擎的 7 条通道：先摘 handler 再 reset，避免引擎销毁期间派发到
  //    已经释放的 lambda（wake/sandbox/app-window 三条捕获了 this）。
  for (auto* channel :
       {&drop_channel_, &attach_channel_, &wake_channel_, &plugin_channel_,
        &sandbox_channel_, &clipboard_channel_, &app_window_channel_}) {
    if (*channel) {
      (*channel)->SetMethodCallHandler(nullptr);
    }
  }
  drop_channel_.reset();
  attach_channel_.reset();
  wake_channel_.reset();
  plugin_channel_.reset();
  sandbox_channel_.reset();
  clipboard_channel_.reset();
  app_window_channel_.reset();

  // 5) 子窗（Flutter view）先脱钩再拆 controller。
  ClearChildContent();
  flutter_controller_.reset();

  Win32Window::OnDestroy();
}

LRESULT
FlutterWindow::MessageHandler(HWND hwnd, UINT const message,
                              WPARAM const wparam,
                              LPARAM const lparam) noexcept {
  // File drop: send the real path list to Dart (attachment chips).
  if (message == WM_DROPFILES) {
    flutter::EncodableList files;
    // TakeDropPaths 负责 DragFinish（释放 HDROP）。
    for (const auto& path :
         TakeDropPaths(reinterpret_cast<HDROP>(wparam))) {
      files.emplace_back(flutter::EncodableValue(path));
    }
    if (drop_channel_) {
      drop_channel_->InvokeMethod(
          "drop", std::make_unique<flutter::EncodableValue>(files));
    }
    return 0;
  }

  // Native wake events (hotkey / second instance) forwarded to Dart. Posted by
  // the Rust side, so the app does not poll a counter in the background.
  if (message == kLunacWakeMessage || message == kLunacActivateMessage) {
    if (wake_channel_) {
      wake_channel_->InvokeMethod(
          message == kLunacWakeMessage ? "wake" : "activate",
          std::make_unique<flutter::EncodableValue>());
    }
    return 0;
  }
  // Session end (logoff / shutdown): hand any docked external app back before the
  // process disappears, otherwise we leave someone else's window parked at the
  // docked rectangle and stripped of its extended styles.
  if (message == WM_ENDSESSION && wparam == TRUE) {
    PluginWindowManager::GetInstance()->UndockApp();
  }

  // Give Flutter, including plugins, an opportunity to handle window messages.
  if (flutter_controller_) {
    std::optional<LRESULT> result =
        flutter_controller_->HandleTopLevelWindowProc(hwnd, message, wparam,
                                                      lparam);
    if (result) {
      return *result;
    }
  }

  switch (message) {
    case WM_FONTCHANGE:
      // The engine may already be gone while the HWND still exists (teardown
      // order in OnDestroy): never dereference a null controller here.
      if (flutter_controller_ && flutter_controller_->engine()) {
        flutter_controller_->engine()->ReloadSystemFonts();
      }
      break;
  }

  LRESULT result =
      Win32Window::MessageHandler(hwnd, message, wparam, lparam);
  // Keep the drawer glued to the search bar while the window moves / resizes
  // (its height is clamped to the main window's bottom edge), and hide it
  // together with the main window. `WM_SHOWWINDOW(false)` must explicitly hide
  // the drawer as well: a stale async `visible:true` can otherwise re-show it
  // after the main window is already gone.
  if (message == WM_SHOWWINDOW && wparam == FALSE) {
    AttachmentWindow::GetInstance()->HideDrawer();
    // CMD-078: never keep the left-expanded blank strip around while the main
    // window is hidden; Dart re-expands after it is shown again.
    CollapseLeft();
  } else if (message == WM_MOVE || message == WM_SIZE ||
             message == WM_SHOWWINDOW) {
    AttachmentWindow::GetInstance()->SyncToMainWindow();
  } else if (message == WM_WINDOWPOSCHANGED) {
    // 2026-11-28（CMD-058）：`windowManager.show()` 走 `ShowWindowAsync(SW_SHOW)`。
    // `WM_SHOWWINDOW(wparam = TRUE)` 送达时 `WS_VISIBLE` 还没翻上去 —— 那一帧里
    // `AttachmentWindow::ApplyBounds()` 看到 `!IsWindowVisible(main_window_)` 就
    // 直接放弃，抽屉于是要等下一次粘贴才出现。`WM_WINDOWPOSCHANGED` 在
    // `WS_VISIBLE` 已经置位之后才发（`SWP_SHOWWINDOW`），才是同步显隐的正确时机。
    // 只认「真的改了显隐 / 位置 / 尺寸」的那些：Z 序空转（`SWP_NOMOVE|SWP_NOSIZE`
    // 且没动可见性）每帧都有，跟着同步会把抽屉反复推来推去。
    const auto* pos = reinterpret_cast<const WINDOWPOS*>(lparam);
    if (pos != nullptr && (pos->flags & SWP_HIDEWINDOW) != 0) {
      AttachmentWindow::GetInstance()->HideDrawer();
    } else if (pos != nullptr && (pos->flags & SWP_SHOWWINDOW) != 0) {
      AttachmentWindow::GetInstance()->SyncToMainWindow();
    } else if (pos != nullptr && ::IsWindowVisible(hwnd) &&
               (pos->flags & (SWP_NOMOVE | SWP_NOSIZE)) !=
                   (SWP_NOMOVE | SWP_NOSIZE)) {
      // 纯移动 / 改尺寸：抽屉跟着走。
      AttachmentWindow::GetInstance()->SyncToMainWindow();
    }
  }
  return result;
}
