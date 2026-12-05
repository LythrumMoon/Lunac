#ifndef RUNNER_PLUGIN_WINDOW_H_
#define RUNNER_PLUGIN_WINDOW_H_

#include <flutter/dart_project.h>
#include <flutter/encodable_value.h>
#include <flutter/flutter_view_controller.h>
#include <flutter/method_channel.h>
#include <windows.h>

#include <map>
#include <memory>
#include <string>
#include <vector>
#include <cstdint>

#include "win32_window.h"

// One independent plugin window (music / proxy / convert / ocr / chat ...).
//
// User decision (2026-11-13): these plugins must live in their own top-level
// windows instead of the in-main 640px panel, matching v1's final behaviour.
// Each window owns a second Flutter engine running the "pluginWindowMain"
// entrypoint (lib/plugin_window_main.dart), so the existing panel widgets can
// be reused as-is.
//
// Relationship with v1 (app/src-tauri/src/plugin_window.rs):
//   - borderless like v1 (.decorations(false)); the panel draws its own header;
//   - dragging is started from Flutter ("drag" -> WM_NCLBUTTONDOWN/HTCAPTION) so
//     the buttons drawn in the panel header stay clickable;
//   - the frame edges are resize borders (8 physical px).
//   - listed in the taskbar (WS_EX_APPWINDOW), like v1's plugin windows.
class PluginWindow : public Win32Window {
 public:
  PluginWindow(std::string id,
               std::string title,
               int width,
               int height,
               int min_width,
               int min_height,
               HWND main_window,
               HWND anchor = nullptr);
  ~PluginWindow() override = default;

  // Creates (or re-creates) the window + its engine. The window stays hidden
  // until the first frame is rendered, then it is shown and focused.
  // Not named "CreateWindow": windows.h defines that as a macro.
  bool CreateHostWindow();

  // Attachments carried from the main window (OCR / convert need them at open
  // time). Forwarded to the window engine in the `init` message.
  void SetAttachments(std::vector<std::string> attachments) {
    attachments_ = std::move(attachments);
  }

  // Prefilled input (chat: the query the user searched for).
  void SetQuery(std::string query) { query_ = std::move(query); }
  /// The query this window was last opened / updated with. Open() compares it
  /// to decide whether the running engine needs a `updateQuery` push.
  const std::string& query() const { return query_; }

  // The window is already on screen and Dart asked for it again **with a
  // different payload** (Bug 5: the multi-plugin console switches from plugin
  // A to plugin B). Swap the payload and tell the running engine; the engine
  // and the HWND are reused.
  void UpdateQuery(std::string query);

  const std::string& id() const { return id_; }
  int min_width() const { return min_width_; }
  int min_height() const { return min_height_; }

  /// True only when the HWND exists **and** the window is on screen.
  ///
  /// Pooling (CMD-022) splits "the engine exists" from "the user sees the
  /// window": a hidden pooled window still owns its HWND + engine, but it must
  /// count as closed everywhere the UI asks "is this plugin open?".
  bool IsVisibleOpen() const { return GetHandle() != nullptr && visible_; }

  /// True while the "closeRequested" handshake with Dart is in flight. Open()
  /// uses it to cancel a close instead of reopening a window that is already
  /// disappearing (CMD-024, P1-12).
  bool IsClosing() const { return close_requested_; }

  /// True when this window's engine can be handed to another plugin id: the
  /// HWND still exists, the window is parked in the pool (not on screen), no
  /// close handshake is in flight, and nothing is attached to it.
  /// The 2+1 pool cap in PluginWindowManager::Open keys off exactly this.
  bool IsPooledReusable() const {
    return GetHandle() != nullptr && !visible_ && !close_requested_ &&
           !destroyed_ && anchor_ == nullptr;
  }

  // Hides the window and parks its engine for reuse ("关窗不销毁引擎").
  // Every close path (WM_CLOSE, the Dart "close" reply, the fallback timer)
  // ends here; only ForceDestroyForShutdown() actually tears the engine down.
  void HideToPool();

  // Brings a pooled window back online with the specs of the new open request.
  // 2026-11-26（CMD-024）：`id` 也一起传 —— 池化复用（见 PluginWindowManager::
  // Open 的 2+1 策略）会把同一个引擎改派给另一个插件，窗口必须跟着改身份。
  bool Reopen(std::string id,
              std::string title,
              int width,
              int height,
              int min_width,
              int min_height,
              HWND anchor,
              std::vector<std::string> attachments,
              std::string query);

  // 撤销一次还在进行中的关闭（Dart 正在卸载面板）：用户又点了同一个插件，
  // 窗口应该原样回来，而不是被那一次关闭顺手收进池子。
  // 返回 true 表示确实拦下了一次待完成的关闭。
  bool CancelPendingClose();

  // App shutdown only (PluginWindowManager::CloseAll): destroys the HWND and
  // the engine for real.
  void ForceDestroyForShutdown();

  // Notifies the window engine and closes the window (pools it, see HideToPool).
  void CloseFromHost();

  // 安全收尾：先请 Dart 卸载面板（停定时器 / 释放播放器 / 等隔离线程收工），
  // Dart 回 "close" 或兜底超时后才 Destroy。直接在 WM_CLOSE 里 Destroy 会让
  // 引擎带着活跃 Timer / 在跑的 isolate 被拆掉 —— 实测闪退（见 OnDestroy 注释）。
  void RequestClose();

  // Re-glues an attached preview (the sandbox) to its anchor window's left
  // edge. Called by the anchor on move / resize / show / hide.
  void SyncToAnchor();

  // Sets the window rectangle in physical pixels (used by the "preview open"
  // layout: AI window narrows to 720×720, preview sits at its left).
  void SetBoundsPhysical(int x, int y, int width, int height);

  // 「小窗播放」：把**这个窗口本身**缩成 360×140 的小窗（不是面板里的浮层），
  // 关闭时恢复原矩形与最小尺寸。用户 2026-11-22：原「打开播放界面」按钮换成小窗播放。
  void SetMiniMode(bool mini);

  // Route A（CMD-065）：把窗口**向左**扩 `delta_logical` 逻辑像素。右缘不动，
  // 预览区因此长在聊天侧左边；夹进工作区，绝不让窗口跳到聊天右侧。
  // 实际增加的物理像素记在 `expanded_left_px_`，供 CollapseLeft 精确缩回。
  void ExpandLeft(int delta_logical);

  // 把 ExpandLeft 扩出来的部分从左侧缩回（右缘仍然不动，夹到 min_width_）。
  void CollapseLeft(int delta_logical);

 protected:
  bool OnCreate() override;
  void OnDestroy() override;
  LRESULT MessageHandler(HWND window,
                         UINT const message,
                         WPARAM const wparam,
                         LPARAM const lparam) noexcept override;

 private:
  void ApplyBorderlessAndPlace();
  // Attached preview: no taskbar entry, glued to the left edge of `anchor_`.
  void PlaceBesideAnchor();
  // Manual resize (WM_NCLBUTTONDOWN + WM_MOUSEMOVE): the OS sizing loop needs
  // WS_THICKFRAME, which the borderless plugin windows intentionally lack.
  //
  // [capture] = true only for the WM_NCLBUTTONDOWN path. When the drag starts
  // inside Flutter (the panel draws its own 6px edge handles → channel
  // "resizeStart"), the mouse must stay with Flutter, so no SetCapture.
  void BeginResize(int hit, bool capture = true);
  void UpdateResize();
  void EndResize();
  void SendInit();

  std::string id_;
  std::string title_;
  int width_;
  int height_;
  int min_width_;
  int min_height_;
  HWND main_window_ = nullptr;
  // Non-null for the sandbox preview window: it opens beside the window that
  // asked for it (the AI chat window), instead of centred on the main window.
  HWND anchor_ = nullptr;
  bool notified_ = false;
  // 池化状态（CMD-022）。`visible_` = 用户看得见；`destroyed_` = 引擎已经拆掉。
  bool visible_ = false;
  bool destroyed_ = false;
  // CMD-130D：收尾**已经开始**（`OnDestroy` 一进来就置位，早于 `destroyed_`）。
  //
  // 为什么需要独立一个标志：`destroyed_` 是在几项清理动作**之后**才置位的，而
  // Win32 会在 `DestroyWindow` 过程中继续派发 `WM_NCDESTROY` / `WM_ACTIVATE` /
  // `WM_SIZE`。这些消息一旦走到 `controller_->HandleTopLevelWindowProc()`，就是在
  // 一个正在析构的 `FlutterViewController` 上调虚函数 —— Impeller 路径下表现为
  // `flutter_windows.dll` 里的 `0xC0000005` / `0xC000041D`（副窗关闭时闪退）。
  // 所以收尾一开闸就立刻封住消息入口，逐项清理仍在同一函数里顺序执行。
  bool tearing_down_ = false;
  // 回调（引擎下一帧 / 通道）只捕获这个 shared_ptr 的**值**：对象被析构后
  // `*alive_` 变 false，迟到的回调据此直接退出，不去碰已释放的 this。
  std::shared_ptr<bool> alive_ = std::make_shared<bool>(true);
  // WM_CLOSE 收尾协议（见 RequestClose）。
  bool close_requested_ = false;
  bool close_confirmed_ = false;
  // First Flutter frame already shown: from then on a sync may re-show the
  // attached preview when its anchor comes back from hidden / minimized.
  bool revealed_ = false;
  // 手动缩放状态（见 BeginResize）。
  bool resizing_ = false;
  int resize_hit_ = 0;
  POINT resize_start_cursor_ = {0, 0};
  RECT resize_start_rect_ = {0, 0, 0, 0};
  // 小窗播放状态（见 SetMiniMode）。
  bool mini_ = false;
  RECT mini_restore_ = {0, 0, 0, 0};
  int mini_saved_min_width_ = 0;
  int mini_saved_min_height_ = 0;
  // Route A：ExpandLeft 实际向左扩出去的物理像素；CollapseLeft 只缩回这一部分。
  int expanded_left_px_ = 0;
  std::vector<std::string> attachments_;
  std::string query_;

  // 「复活声明」代号（2026-11-26 / CMD-024）：CreateHostWindow / HideToPool /
  // Reopen 各 +1。引擎的下一帧回调会在 Show() 之前比对它，同时看到
  // `visible_ == true`；两者都对才允许把窗口顶出来 —— 否则「关了马上又开」
  // 的迟到帧会把已经收进池子的窗口重新显示出来。
  uint64_t show_epoch_ = 0;

  std::unique_ptr<flutter::FlutterViewController> controller_;
  std::unique_ptr<flutter::MethodChannel<flutter::EncodableValue>> channel_;
  // "lunac/sandbox-host": lets any panel (chat window included) open the
  // sandbox preview window. Same channel name as the main engine's.
  std::unique_ptr<flutter::MethodChannel<flutter::EncodableValue>>
      sandbox_channel_;
  // "lunac/drop": WM_DROPFILES -> Dart (attachment chips). Same channel name /
  // method as the main window (lib/platform/drop.dart).
  std::unique_ptr<flutter::MethodChannel<flutter::EncodableValue>> drop_channel_;
  // "lunac/clipboard": Ctrl+V with files in the clipboard
  // (lib/platform/clipboard_files.dart).
  std::unique_ptr<flutter::MethodChannel<flutter::EncodableValue>>
      clipboard_channel_;
};

// Hard cap: at most two plugin windows at the same time (user decision).
//
// The *policy* (asking the user "close the oldest one or cancel?") lives in
// Dart; this class only executes open/close and reports closed windows back to
// the main engine channel "lunac/plugin-host".
class PluginWindowManager {
 public:
  static PluginWindowManager* GetInstance();

  void SetHostChannel(flutter::MethodChannel<flutter::EncodableValue>* channel);
  void SetMainWindow(HWND main_window);

  // True when the window was created (or was already open).
  bool Open(const std::string& id,
            const std::string& title,
            int width,
            int height,
            int min_width,
            int min_height,
            std::vector<std::string> attachments = std::vector<std::string>(),
            std::string query = std::string(),
            HWND anchor = nullptr);
  void Close(const std::string& id);
  bool IsOpen(const std::string& id) const;
  // Ids of the windows that are actually on screen, oldest first. `list` in
  // flutter_window.cpp reports exactly this (no hardcoded id table).
  std::vector<std::string> OpenIds() const;
  int OpenCount() const;
  // OpenCount() excluding the sandbox preview window (it does not consume the
  // "at most two plugin windows" quota).
  int PluginOpenCount() const;
  // Oldest open plugin id (used by the "close the oldest one" choice).
  std::string OldestOpenId() const;
  void CloseAll();

  // Called by PluginWindow::OnDestroy (host shutdown).
  void OnWindowDestroyed(const std::string& id);
  // Called by PluginWindow::HideToPool (every normal close). Same bookkeeping as
  // OnWindowDestroyed, but the engine stays alive for the next open.
  void OnWindowHidden(const std::string& id, HWND hwnd);
  // Closes the sandbox preview window when the window it was attached to
  // (the AI chat window) disappears.
  void OnAnchorDestroyed(HWND anchor);
  // Keeps the attached preview glued to `anchor` (move / resize / show / hide).
  void SyncSandbox(HWND anchor);

  // 「打开预览」的双窗布局（用户 2026-11-14）：AI 窗收窄到 720×720 并保留左缘
  // 作为粘合线，预览窗 1280×720 贴在它的左侧；整块夹进工作区。
  // 只对 AI 助手窗生效（主搜索窗 / 其它插件窗保持原样）。
  void LayoutForPreview(HWND anchor);

  // 预览窗关闭后把 AI 窗宽度恢复（1280 逻辑像素），左缘不动、夹进工作区。
  void RestoreAnchorWidth(HWND anchor);

  // ── 应用预览（二档：停靠浮窗）─────────────────────────────────
  // 把目标 exe 的真实窗口挪到 `screen_rect`（屏幕物理像素），owner 设为预览窗；
  // 不改父窗口（不做 SetParent），停靠期跟随预览窗移动 / 缩放，还回时恢复原矩形。
  bool DockApp(HWND host, const std::string& target, const RECT& screen_rect,
               std::string* error);
  // [host] 为空 = 强制还回（切换 / 重开）；传宿主 HWND 时只在它自己停靠时才还回。
  void UndockApp(HWND host = nullptr);
  void SyncDock(HWND host);

 private:
  PluginWindowManager() = default;

  // 这个 HWND 是哪个插件窗（没有则空串；主搜索窗也返回空串）。
  std::string IdOfHandle(HWND handle) const;

  // 当前停靠的应用窗（同一时刻只停靠一个）。
  struct DockedApp {
    HWND hwnd = nullptr;
    HWND host = nullptr;
    RECT original_rect = {0, 0, 0, 0};
    LONG_PTR original_ex_style = 0;
    // 原来的 GWLP_HWNDPARENT 与摆放状态：还回时要一模一样（P1-13）。
    LONG_PTR original_owner = 0;
    WINDOWPLACEMENT original_placement = {0, 0, 0, {0, 0}, {0, 0}};
    bool placement_valid = false;
    // 相对宿主客户区原点的矩形（宿主移动 / 缩放后按它重贴）。
    RECT rel_rect = {0, 0, 0, 0};
    std::string target;
  };
  DockedApp dock_;

  // 打开预览前 AI 窗的原始矩形（关闭预览时「回弹」到这里；用户 2026-11-14 报障）。
  RECT chat_restore_rect_ = {0, 0, 0, 0};
  bool chat_restore_valid_ = false;

  std::map<std::string, std::unique_ptr<PluginWindow>> windows_;
  // Insertion order of the currently open windows (oldest first).
  std::vector<std::string> open_order_;
  // Window the sandbox preview was attached to (nullptr = not open / no anchor).
  HWND sandbox_anchor_ = nullptr;
  flutter::MethodChannel<flutter::EncodableValue>* host_channel_ = nullptr;
  HWND main_window_ = nullptr;
};

#endif  // RUNNER_PLUGIN_WINDOW_H_
