#include <flutter/dart_project.h>
#include <flutter/flutter_view_controller.h>
#include <windows.h>

#include <cstdlib>
#include <string>

#include "flutter_window.h"
#include "utils.h"

namespace {

// RAII for COM. Before CMD-024 this file called CoInitializeEx and then returned
// straight out of the message loop on early failures, leaving COM initialised on
// the thread. The guard keeps the pairing correct on every exit path.
class ScopedCom {
 public:
  ScopedCom() {
    const HRESULT hr = ::CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);
    // S_FALSE = already initialised on this thread; RPC_E_CHANGED_MODE = someone
    // else picked another model. Neither is ours to undo.
    should_uninitialize_ = SUCCEEDED(hr) && hr != S_FALSE;
  }
  ~ScopedCom() {
    if (should_uninitialize_) {
      ::CoUninitialize();
    }
  }

  ScopedCom(const ScopedCom&) = delete;
  ScopedCom& operator=(const ScopedCom&) = delete;

 private:
  bool should_uninitialize_ = false;
};

}  // namespace

int APIENTRY wWinMain(_In_ HINSTANCE instance, _In_opt_ HINSTANCE prev,
                      _In_ wchar_t *command_line, _In_ int show_command) {
  // CMD-131A：Impeller 改用 **DartProject 程序化开关**关掉，不再走环境变量。
  //
  // 为什么以前那条路是死的（一手证据，2026-12-05）：
  //   · `engine_switches.cc::GetSwitchesFromEnvironment()` 整个包在
  //     `#ifndef FLUTTER_RELEASE` 里 —— release 构建把读环境变量的代码**整段编译掉**；
  //   · 安装目录里的 `flutter_windows.dll` 二进制里搜不到 `FLUTTER_ENGINE_SWITCH`
  //     这个字符串（ASCII / UTF-16 都没有），进一步确认它没有这段逻辑；
  //   · 所以 `AppendEngineSwitch("enable-impeller=false")` 在 release 里是空操作，
  //     日志一直打印 `Using the Impeller rendering backend (OpenGLESSDF)`，
  //     `flutter_windows.dll+0x1e220`（0xC0000005）继续崩。
  // 程序化开关走 `DartProject::set_impeller_switch()`，引擎在两个构建里都认。
  // 主窗 / 插件窗 / 附件抽屉三个引擎都必须设（见各自的 OnCreate）。
  // Attach to console when present (e.g., 'flutter run') or create a
  // new console when running with a debugger.
  if (!::AttachConsole(ATTACH_PARENT_PROCESS) && ::IsDebuggerPresent()) {
    CreateAndAttachConsole();
  }

  // Initialize COM, so that it is available for use in the library and/or
  // plugins. Uninitialised by the guard on every exit path.
  ScopedCom com;

  flutter::DartProject project(L"data");
  project.set_impeller_switch(flutter::ImpellerSwitch::Disabled);

  std::vector<std::string> command_line_arguments =
      GetCommandLineArguments();

  project.set_dart_entrypoint_arguments(std::move(command_line_arguments));

  FlutterWindow window(project);
  Win32Window::Point origin(10, 10);
  Win32Window::Size size(1280, 720);
  if (!window.Create(L"lunac", origin, size)) {
    return EXIT_FAILURE;
  }
  window.SetQuitOnClose(true);

  ::MSG msg;
  while (::GetMessage(&msg, nullptr, 0, 0)) {
    ::TranslateMessage(&msg);
    ::DispatchMessage(&msg);
  }

  return EXIT_SUCCESS;
}
