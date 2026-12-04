#ifndef RUNNER_FLUTTER_WINDOW_H_
#define RUNNER_FLUTTER_WINDOW_H_

#include <flutter/dart_project.h>
#include <flutter/encodable_value.h>
#include <flutter/flutter_view_controller.h>
#include <flutter/method_channel.h>

#include <memory>

#include "win32_window.h"

// A window that does nothing but host a Flutter view.
class FlutterWindow : public Win32Window {
 public:
  // Creates a new FlutterWindow hosting a Flutter view running |project|.
  explicit FlutterWindow(const flutter::DartProject& project);
  virtual ~FlutterWindow();

  // CMD-078: single-engine attachment drawer.
  //
  // Grows the window leftwards by |extra_width_dip| so the search bar (and the
  // results panel below it) keeps its exact screen position: |left| moves left
  // by the same amount the width grows. The applied width is clamped to the
  // monitor work area and returned in DIP (0 when nothing could be applied).
  // Repeated calls replace the previous extra width instead of stacking it.
  int ExpandLeft(int extra_width_dip);

  // Restores the collapsed width from the current right edge (so a window that
  // was dragged while the drawer was open still collapses sensibly).
  void CollapseLeft();

 protected:
  // Win32Window:
  bool OnCreate() override;
  void OnDestroy() override;
  LRESULT MessageHandler(HWND window, UINT const message, WPARAM const wparam,
                         LPARAM const lparam) noexcept override;

 private:
  // The project to run.
  flutter::DartProject project_;

  // Liveness token for engine callbacks (`SetNextFrameCallback`). Capturing
  // `this` by reference in the first-frame callback is a use-after-free: the
  // engine can still deliver that frame while the window is being torn down.
  // Callbacks capture the shared_ptr value and bail when it reads false.
  std::shared_ptr<bool> alive_ = std::make_shared<bool>(true);

  // The Flutter instance hosted by this window.
  std::unique_ptr<flutter::FlutterViewController> flutter_controller_;

  // File-drop channel (WM_DROPFILES -> Dart "drop" with a list of paths).
  // Channel name / method name must match lib/platform/drop.dart.
  std::unique_ptr<flutter::MethodChannel<flutter::EncodableValue>> drop_channel_;

  // Legacy attachment bridge (main engine side). CMD-078 moved the drawer into
  // this same engine, so `search_page.dart` no longer calls "set" / "warmUp";
  // the channel and `attachment_window.h` stay only as a compatibility surface
  // for older builds. Channel name must match lib/platform/attachment_window.dart.
  std::unique_ptr<flutter::MethodChannel<flutter::EncodableValue>>
      attach_channel_;

  // Wake bridge: the Rust hotkey / single-instance threads post WM_APP+1 / +2
  // to this window; we forward them to Dart ("wake" / "activate") so the app
  // does not have to poll a counter in the background. Channel name must match
  // lib/platform/hotkey.dart.
  std::unique_ptr<flutter::MethodChannel<flutter::EncodableValue>> wake_channel_;

  // Plugin windows bridge (main engine side): open / close / list / oldest.
  // The windows themselves are separate engines, see plugin_window.h. Channel
  // name must match lib/platform/plugin_window.dart.
  std::unique_ptr<flutter::MethodChannel<flutter::EncodableValue>>
      plugin_channel_;

  // Sandbox preview bridge (main engine side). The preview itself is a plugin
  // window with id "sandbox"; channel name must match lib/platform/sandbox.dart.
  std::unique_ptr<flutter::MethodChannel<flutter::EncodableValue>>
      sandbox_channel_;

  // Clipboard bridge: Explorer "copy file" puts a CF_HDROP in the clipboard
  // (no plain text), so the chat input's Ctrl+V asks the native side for the
  // path list. Channel name must match lib/platform/clipboard_files.dart.
  std::unique_ptr<flutter::MethodChannel<flutter::EncodableValue>>
      clipboard_channel_;

  // CMD-078: window-shape bridge for the inline attachment drawer. Channel name
  // must match lib/platform/app_window.dart.
  std::unique_ptr<flutter::MethodChannel<flutter::EncodableValue>>
      app_window_channel_;

  // Collapsed (drawer closed) window geometry, captured on the first expansion.
  // Only |right| / width are authoritative: ExpandLeft / CollapseLeft anchor on
  // the current right edge so the window can be dragged while expanded.
  RECT collapsed_rect_ = {};
  bool left_expanded_ = false;
};

#endif  // RUNNER_FLUTTER_WINDOW_H_
