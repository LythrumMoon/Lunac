#include "attachment_window.h"

#include <flutter/standard_method_codec.h>

#include <algorithm>
#include <cmath>
#include <variant>

#include "utils.h"

namespace {

// Layout constants (logical pixels). Keep in sync with
// lib/search/search_page.dart: page inset 12 / 8 and search bar height 52.
constexpr double kMainLeftInsetLogical = 12.0;
constexpr double kMainTopInsetLogical = 8.0;

}  // namespace

AttachmentWindow* AttachmentWindow::GetInstance() {
  static AttachmentWindow* instance = new AttachmentWindow();
  return instance;
}

void AttachmentWindow::AttachToMainWindow(HWND main_window) {
  main_window_ = main_window;
}

void AttachmentWindow::WarmUp() {
  if (GetHandle() == nullptr && main_window_ != nullptr) {
    EnsureCreated(main_window_);
  }
}

void AttachmentWindow::EnsureCreated(HWND main_window) {
  main_window_ = main_window;
  if (GetHandle() != nullptr) {
    return;
  }

  Win32Window::Point origin(0, 0);
  Win32Window::Size size(1, 1);
  if (!Create(L"lunac-attach", origin, size)) {
    return;
  }
  SetQuitOnClose(false);

  // Helper window: never activate (the main window keeps focus / does not
  // auto-hide) and stay off the taskbar. TOPMOST only when the main window is
  // also topmost (CMD-024): otherwise the strip floats above everything while
  // the search bar it belongs to does not.
  const bool main_topmost =
      main_window_ != nullptr &&
      (::GetWindowLongPtr(main_window_, GWL_EXSTYLE) & WS_EX_TOPMOST) != 0;
  LONG_PTR ex_style = ::GetWindowLongPtr(GetHandle(), GWL_EXSTYLE);
  ex_style |= WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
  ex_style = main_topmost ? (ex_style | WS_EX_TOPMOST)
                          : (ex_style & ~WS_EX_TOPMOST);
  ::SetWindowLongPtr(GetHandle(), GWL_EXSTYLE, ex_style);
  MakeWindowTransparent(GetHandle());
}

bool AttachmentWindow::OnCreate() {
  if (!Win32Window::OnCreate()) {
    return false;
  }

  RECT frame = GetClientArea();
  flutter::DartProject project(L"data");
  // Second entrypoint: lib/attachment_drawer_main.dart.
  project.set_dart_entrypoint("attachmentDrawerMain");
  // CMD-131A：同主窗 / 插件窗，Impeller 用程序化开关关掉（环境变量开关在
  // release 里不存在）。
  project.set_impeller_switch(flutter::ImpellerSwitch::Disabled);

  controller_ = std::make_unique<flutter::FlutterViewController>(
      frame.right - frame.left, frame.bottom - frame.top, project);
  if (!controller_->engine() || !controller_->view()) {
    return false;
  }
  SetChildContent(controller_->view()->GetNativeWindow());

  // 新引擎新通道：换一个存活令牌，上一轮 OnDestroy 置成 false 的那个不能复用。
  alive_ = std::make_shared<bool>(true);
  std::shared_ptr<bool> alive = alive_;
  channel_ = std::make_unique<flutter::MethodChannel<flutter::EncodableValue>>(
      controller_->engine()->messenger(), "lunac/attach",
      &flutter::StandardMethodCodec::GetInstance());
  channel_->SetMethodCallHandler(
      [this, alive](const flutter::MethodCall<flutter::EncodableValue>& call,
                    std::unique_ptr<flutter::MethodResult<flutter::EncodableValue>>
                        result) {
        // 引擎可能在窗口已经拆到一半时投递调用（CMD-024）：没了这个判据，
        // 下面每一次 `this->` 都写在已释放的对象上。
        if (!*alive) {
          result->Error("destroyed", "抽屉窗口正在销毁");
          return;
        }
        const std::string& method = call.method_name();
        if (method == "ready") {
          drawer_ready_ = true;
          SendFilesToDrawer();
          result->Success();
          return;
        }
        if (method == "resize") {
          const auto* size = std::get_if<flutter::EncodableList>(call.arguments());
          if (size != nullptr && size->size() == 2) {
            if (const auto* width = std::get_if<double>(&(*size)[0])) {
              logical_width_ = *width;
            }
            if (const auto* height = std::get_if<double>(&(*size)[1])) {
              logical_height_ = *height;
            }
          }
          ApplyBounds();
          result->Success();
          return;
        }
        if (method == "remove") {
          const auto* index = std::get_if<int32_t>(call.arguments());
          if (index != nullptr && host_channel_ != nullptr) {
            host_channel_->InvokeMethod(
                "remove", std::make_unique<flutter::EncodableValue>(*index));
          }
          result->Success();
          return;
        }
        if (method == "clear") {
          // 2026-11-21：抽屉顶部的「一键删除」浮层 → 主窗清空全部附件。
          if (host_channel_ != nullptr) {
            host_channel_->InvokeMethod(
                "clear", std::make_unique<flutter::EncodableValue>());
          }
          result->Success();
          return;
        }
        result->NotImplemented();
      });

  controller_->ForceRedraw();
  return true;
}

void AttachmentWindow::OnDestroy() {
  // 先作废令牌，再摘 handler —— 反过来的话，摘的过程中引擎仍可能派发一次
  // 已经在队列里的调用进到 lambda 里。
  // 令牌本身也可能是空的（默认构造后再析构），解引用前判一次。
  if (alive_) {
    *alive_ = false;
  }
  if (channel_ != nullptr) {
    channel_->SetMethodCallHandler(nullptr);
  }
  channel_.reset();
  // 子窗（Flutter view）必须先脱钩：controller 析构时 view 会跟着消失，
  // 留着 child_content_ 指向它，父窗下一次布局就会碰到野句柄。
  ClearChildContent();
  controller_.reset();
  drawer_ready_ = false;
  logical_width_ = 0.0;
  logical_height_ = 0.0;
  // main_window_ 必须留着！Win32Window::Create() 第一行就是 Destroy() ->
  // OnDestroy()，在这里清掉它会让 EnsureCreated() 之后永远拿不到主窗句柄，
  // ApplyBounds()/SyncToMainWindow() 全部直接 return，抽屉再也不出现。
  // 它只在 Shutdown() 里 Destroy() 之后才清（CMD-033）。
  Win32Window::OnDestroy();
}

LRESULT AttachmentWindow::MessageHandler(HWND window,
                                         UINT const message,
                                         WPARAM const wparam,
                                         LPARAM const lparam) noexcept {
  // Clicking the drawer must not activate it: the main window keeps the
  // foreground, so its "hide on blur" logic does not fire and the search field
  // keeps keyboard focus (the two windows behave as one surface).
  if (message == WM_MOUSEACTIVATE) {
    return MA_NOACTIVATE;
  }
  // 抽屉有自己的引擎（`attachmentDrawerMain`）：文字输入 / 滚轮 / 光标这类消息
  // 必须先交给它，否则 Flutter 侧收不到，输入框点了也不出光标（CMD-058）。
  if (controller_) {
    if (auto res =
            controller_->HandleTopLevelWindowProc(window, message, wparam, lparam)) {
      return *res;
    }
  }
  return Win32Window::MessageHandler(window, message, wparam, lparam);
}

void AttachmentWindow::UpdateFiles(const std::vector<std::string>& files) {
  // First real attachment arrives before the idle timer fired: create on
  // demand. An empty initial list must NOT create the second engine, otherwise
  // it would block the main window's reveal animation.
  if (!files.empty() && GetHandle() == nullptr && main_window_ != nullptr) {
    EnsureCreated(main_window_);
  }
  files_ = files;
  SendFilesToDrawer();
}

void AttachmentWindow::SetHostChannel(
    flutter::MethodChannel<flutter::EncodableValue>* channel) {
  host_channel_ = channel;
}

void AttachmentWindow::SendFilesToDrawer() {
  if (!drawer_ready_ || channel_ == nullptr) {
    return;
  }
  flutter::EncodableList list;
  list.reserve(files_.size());
  for (const std::string& file : files_) {
    list.emplace_back(file);
  }
  channel_->InvokeMethod("update",
                         std::make_unique<flutter::EncodableValue>(list));
}

void AttachmentWindow::SyncToMainWindow() {
  if (main_window_ == nullptr || GetHandle() == nullptr) {
    return;
  }
  ApplyBounds();
}

void AttachmentWindow::ApplyBounds() {
  if (main_window_ == nullptr || GetHandle() == nullptr) {
    return;
  }
  if (!::IsWindowVisible(main_window_)) {
    SetDrawerVisible(false);
    return;
  }

  const double scale = DpiScaleOf(main_window_);
  const int width = static_cast<int>(std::lround(logical_width_ * scale));
  const int height = static_cast<int>(std::lround(logical_height_ * scale));
  if (width <= 0 || height <= 0) {
    SetDrawerVisible(false);
    return;
  }

  RECT main_rect;
  ::GetWindowRect(main_window_, &main_rect);
  const int right = main_rect.left + static_cast<int>(
                                         std::lround(kMainLeftInsetLogical *
                                                     scale));
  const int top = main_rect.top + static_cast<int>(
                                       std::lround(kMainTopInsetLogical *
                                                   scale));
  // The drawer grows downwards but must never pass the main window's bottom
  // edge (user decision 2026-11-09); anything taller scrolls inside the panel.
  const int available = main_rect.bottom - top;
  if (available <= 0) {
    SetDrawerVisible(false);
    return;
  }
  const int clamped_height = std::min(height, available);
  // 2026-11-28（CMD-058）：抽屉刚显示的那一帧，Flutter 的透明表面不会自己重画
  // —— 之前只能等下一次布局。`!was_visible -> visible` 这个跃迁里显式催一帧。
  const bool was_visible = ::IsWindowVisible(GetHandle()) != FALSE;
  // Z 序跟随主窗（CMD-024 / CMD-033）：主窗是普通层时用 HWND_NOTOPMOST
  // 把抽屉明确钉回普通层；用 HWND_TOP 的话，之前被置成 TOPMOST 的抽屉会
  // 一直压在最顶层，降不下来。
  const bool main_topmost =
      (::GetWindowLongPtr(main_window_, GWL_EXSTYLE) & WS_EX_TOPMOST) != 0;
  ::SetWindowPos(GetHandle(), main_topmost ? HWND_TOPMOST : HWND_NOTOPMOST,
                 right - width, top, width, clamped_height,
                 SWP_NOACTIVATE | SWP_SHOWWINDOW);
  SetDrawerVisible(true);
  if (!was_visible && controller_) {
    controller_->ForceRedraw();
  }
}

void AttachmentWindow::HideDrawer() { SetDrawerVisible(false); }

void AttachmentWindow::Shutdown() {
  SetDrawerVisible(false);
  if (GetHandle() != nullptr) {
    // Destroys the window and (in OnDestroy) the second engine. This blocks the
    // message loop, so the main window must already be hidden by now.
    Destroy();
  }
  // 主窗判断放到最后清（CMD-033）：OnDestroy() 不再碰它，否则 Create() 那次
  // Destroy() 会把句柄抹掉。走到这里抽屉已经拆完，可以放开。
  main_window_ = nullptr;
}

void AttachmentWindow::SetDrawerVisible(bool visible) {
  if (GetHandle() == nullptr) {
    return;
  }
  // Never show the drawer while the main window is hidden: a stale async
  // `visible:true` (show -> focus -> drawer) can arrive after hideMainWindow()
  // and otherwise leave the attachment strip floating on the desktop.
  if (visible && main_window_ != nullptr &&
      !::IsWindowVisible(main_window_)) {
    return;
  }
  const bool was_visible = ::IsWindowVisible(GetHandle()) != FALSE;
  if (visible) {
    if (!was_visible) {
      ::ShowWindow(GetHandle(), SW_SHOWNOACTIVATE);
    }
  } else if (was_visible) {
    ::ShowWindow(GetHandle(), SW_HIDE);
  }
  // 显隐跃迁后透明表面同样需要一次显式重画（否则要等下一次布局才看得到内容）。
  if (visible && !was_visible && controller_) {
    controller_->ForceRedraw();
  }
}
