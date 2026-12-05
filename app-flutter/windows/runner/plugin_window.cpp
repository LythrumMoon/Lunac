#include "plugin_window.h"

#include <flutter/standard_method_codec.h>
#include <dwmapi.h>
#include <shellapi.h>
#include <windowsx.h>

#include <algorithm>
#include <cmath>
#include <cwctype>
#include <filesystem>
#include <fstream>
#include <iterator>
#include <optional>
#include <system_error>
#include <vector>

#include "utils.h"

#ifndef DWMWA_CLOAKED
// Windows SDK older than 10.0.17134: DWMWA_CLOAKED is attribute 14.
#define DWMWA_CLOAKED 14
#endif

namespace {

// Resize grip width, in logical pixels (scaled by the window DPI).
constexpr int kResizeBorder = 8;

// Gap between the attached preview and its anchor window's left edge.
// 0 = 严密贴合（用户 2026-11-14 要求）：两块窗口看起来是一整块。
constexpr int kAnchorGap = 0;

constexpr int kMaxPluginWindows = 2;

// WM_CLOSE 的兜底：Dart 侧没在时限内回 "close"（引擎卡住 / 没跑起来）也必须关窗，
// 否则用户点 X 之后窗口纹丝不动。
constexpr UINT_PTR kCloseFallbackTimer = 0x4C43;
constexpr UINT kCloseFallbackMs = 12000;

// 预览窗与 AI 窗的默认形态（逻辑像素，2026-12-03 CMD-097 指定）：
// preview 1440×860 贴左，AI 窗收窄到 720×1140，两者之间的粘合线 = AI 窗左缘。
constexpr int kPreviewLogicalWidth = 1440;
constexpr int kChatDockedLogicalWidth = 720;
constexpr int kDockedLogicalHeight = 1140;

// CMD-101：AI 窗默认占工作区的 78% × 80%（2560×1440 -> ~2000×1140），
// 1920×1080 -> ~1498×864，1366×768 -> ~1065×614，随屏幕等比缩放。
constexpr double kChatWidthFraction = 0.78;
constexpr double kChatHeightFraction = 0.80;

// CMD-101：AI 窗的「规格宽度」= 2000 逻辑像素（2560 宽的 78%）。关掉预览后
// 回弹宽度用它（见 RestoreAnchorWidth）；实际开窗尺寸按屏幕自适应，见 AdaptiveChatSize。
constexpr int kChatSpecLogicalWidth = 2000;

// 默认窗口 / 双窗布局最多占显示器工作区的 92%：小屏（1366×768）上 1440×860
// 也不会被裁到屏幕外，同时仍尊重各窗口的 minWidth / minHeight。
constexpr double kWorkAreaFraction = 0.92;

// Windows 11 自然圆角：属性 33 = DWMWA_WINDOW_CORNER_PREFERENCE，
// 值 2 = DWMWCP_ROUND。Win10 不认识该属性，调用失败忽略即可。
constexpr DWORD kDwmWindowCornerPreference = 33;
constexpr DWORD kDwmWindowCornerRound = 2;

int LogicalToPhysical(int logical, double scale) {
  return static_cast<int>(std::lround(logical * scale));
}

// 把物理尺寸夹进「92% 工作区」与最小尺寸之间；min 比 92% 还大时以 min 为准
// （但仍不超出工作区，宁可少露一点也不能把窗口推到屏幕外）。
int ClampDimension(int physical, int work, int min_logical, double scale) {
  if (work <= 0) {
    return std::max(physical, 1);
  }
  const int min_physical = std::max(LogicalToPhysical(min_logical, scale), 1);
  const int cap = std::min(
      std::max(static_cast<int>(std::lround(work * kWorkAreaFraction)),
               min_physical),
      work);
  return std::min(std::max(physical, min_physical), cap);
}

struct WindowSize {
  int width = 0;
  int height = 0;
};

// CMD-101：AI 窗的默认尺寸 = round(工作区 * 0.78) × round(工作区 * 0.80)，
// 先夹到各窗口的 minWidth / minHeight，再夹到 92% 工作区上限。
// 这样 2560×1440 正好落在 ~2000×1140，其它分辨率按比例缩。
WindowSize AdaptiveChatSize(int work_width,
                            int work_height,
                            int min_logical_width,
                            int min_logical_height,
                            double scale) {
  const int safe_work_w = std::max(work_width, 1);
  const int safe_work_h = std::max(work_height, 1);
  const int min_w = std::max(LogicalToPhysical(min_logical_width, scale), 1);
  const int min_h = std::max(LogicalToPhysical(min_logical_height, scale), 1);
  const int cap_w = std::min(
      std::max(static_cast<int>(std::lround(safe_work_w * kWorkAreaFraction)),
               min_w),
      safe_work_w);
  const int cap_h = std::min(
      std::max(static_cast<int>(std::lround(safe_work_h * kWorkAreaFraction)),
               min_h),
      safe_work_h);
  WindowSize size;
  size.width = std::min(
      std::max(static_cast<int>(std::lround(safe_work_w * kChatWidthFraction)),
               min_w),
      cap_w);
  size.height = std::min(
      std::max(static_cast<int>(std::lround(safe_work_h * kChatHeightFraction)),
               min_h),
      cap_h);
  return size;
}

}  // namespace

// ── 应用预览：找窗口 / 抓一帧 / 停靠 ───────────────────────────────
//
// **口径（如实）**：抓帧只读、不回传任何数据给被捕获的应用；能拿到的是
// PrintWindow(PW_RENDERFULLCONTENT) 的画面，部分 GPU 合成应用会返回黑屏，
// 主动设了 SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE) 的应用也抓不到。
// 停靠 = 把真实窗口挪到面板区域（不重父化），失败时如实报错。
namespace {

std::wstring ExeBaseNameLower(const std::string& target) {
  std::wstring wide = WideFromUtf8(target);
  const size_t slash = wide.find_last_of(L"\\/");
  std::wstring base = slash == std::wstring::npos ? wide : wide.substr(slash + 1);
  std::transform(base.begin(), base.end(), base.begin(),
                 [](wchar_t ch) { return static_cast<wchar_t>(::towlower(ch)); });
  if (!base.empty() && base.find(L'.') == std::wstring::npos) {
    base += L".exe";
  }
  return base;
}

struct FindWindowContext {
  std::wstring exe_lower;
  DWORD self_pid = 0;
  HWND found = nullptr;
};

BOOL CALLBACK FindWindowProc(HWND hwnd, LPARAM lparam) {
  auto* context = reinterpret_cast<FindWindowContext*>(lparam);
  if (context == nullptr || ::IsWindowVisible(hwnd) == 0) {
    return TRUE;
  }
  // 2026-11-26（CMD-024 / P1-13）：只认真正的顶层应用主窗。
  // 以前会把工具窗 / 带 owner 的弹出层 / DWM 隐藏的「幽灵窗口」也当成目标，
  // 于是经常停靠到一个小工具栏或一块不可见的占位窗口上。
  if ((::GetWindowLongPtr(hwnd, GWL_EXSTYLE) & WS_EX_TOOLWINDOW) != 0) {
    return TRUE;
  }
  if (::GetWindow(hwnd, GW_OWNER) != nullptr) {
    return TRUE;
  }
  // Cloaked = DWM 已经把它藏起来了（UWP 后台、虚拟桌面切换后的残留）：
  // IsWindowVisible 仍返回 TRUE，但它其实不在屏幕上。
  BOOL cloaked = FALSE;
  if (SUCCEEDED(::DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &cloaked,
                                        sizeof(cloaked))) &&
      cloaked != FALSE) {
    return TRUE;
  }
  RECT bounds;
  if (::GetWindowRect(hwnd, &bounds) == 0) {
    return TRUE;
  }
  if (bounds.right - bounds.left < 50 || bounds.bottom - bounds.top < 50) {
    return TRUE;
  }
  DWORD pid = 0;
  ::GetWindowThreadProcessId(hwnd, &pid);
  if (pid == 0 || pid == context->self_pid) {
    return TRUE;
  }
  HANDLE process = ::OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
  if (process == nullptr) {
    return TRUE;
  }
  wchar_t path[MAX_PATH * 2];
  DWORD size = static_cast<DWORD>(std::size(path));
  bool match = false;
  if (::QueryFullProcessImageNameW(process, 0, path, &size) != 0) {
    std::wstring full(path, size);
    const size_t slash = full.find_last_of(L"\\/");
    std::wstring base = slash == std::wstring::npos ? full : full.substr(slash + 1);
    std::transform(base.begin(), base.end(), base.begin(),
                   [](wchar_t ch) { return static_cast<wchar_t>(::towlower(ch)); });
    match = base == context->exe_lower;
  }
  ::CloseHandle(process);
  if (match) {
    context->found = hwnd;
    return FALSE;
  }
  return TRUE;
}

HWND FindWindowByExe(const std::wstring& exe_lower) {
  if (exe_lower.empty()) {
    return nullptr;
  }
  FindWindowContext context;
  context.exe_lower = exe_lower;
  context.self_pid = ::GetCurrentProcessId();
  ::EnumWindows(FindWindowProc, reinterpret_cast<LPARAM>(&context));
  return context.found;
}

std::wstring AppPreviewDir() {
  wchar_t exe_path[MAX_PATH * 2];
  const DWORD size = ::GetModuleFileNameW(nullptr, exe_path,
                                          static_cast<DWORD>(std::size(exe_path)));
  std::wstring root(exe_path, size);
  const size_t slash = root.find_last_of(L"\\/");
  if (slash != std::wstring::npos) {
    root = root.substr(0, slash);
  }
  // CMD-047A：预览图落在 `<exe>\cache\media\app-preview`（缓存桶），不再堆在 `temp\` 下。
  return root + L"\\cache\\media\\app-preview";
}

// PrintWindow 抓一帧 → 24 位 BMP（Flutter 能直接解码；32 位 BMP 的 alpha
// 会被当成透明，所以这里显式落 24 位）。
bool CaptureWindowToBmp(HWND target, const std::wstring& path, int* out_width,
                        int* out_height, std::string* error) {
  if (target == nullptr || ::IsWindow(target) == 0) {
    *error = "窗口不可用";
    return false;
  }
  // Minimised windows have no client surface to print: PrintWindow on them
  // yields an empty/black bitmap that would silently replace the previous
  // capture. Refuse up front with a clear message.
  if (::IsIconic(target) != 0) {
    *error = "窗口已最小化，无法抓帧";
    return false;
  }
  RECT rect;
  if (::GetWindowRect(target, &rect) == 0) {
    *error = "取窗口矩形失败";
    return false;
  }
  const int width = static_cast<int>(rect.right - rect.left);
  const int height = static_cast<int>(rect.bottom - rect.top);
  if (width <= 0 || height <= 0) {
    *error = "窗口尺寸为 0";
    return false;
  }
  // 4K 应用也只抓 1600 宽：降采样后再落 BMP，减少 IO 与解码开销。
  const int max_width = 1600;
  int out_w = width;
  int out_h = height;
  if (width > max_width) {
    out_w = max_width;
    out_h = std::max(1, static_cast<int>(static_cast<long long>(height) * max_width / width));
  }

  // 2026-11-26（CMD-024 / P0-11）：原实现把 src 与 dst 两张 DIB 都选进**同一个**
  // 兼容 DC 再 StretchBlt(mem -> mem)。同一个 DC 里选两张位图只有最后选中的那张
  // 有效，等于把 dst 往自己身上拉伸 —— 输出恒为空白。这里按原意拆成 src_dc 与
  // dst_dc 两个 DC，并且每一步检查句柄，失败路径统一走同一个清理出口。
  bool ok = false;
  HDC screen = ::GetDC(nullptr);
  HDC src_dc = nullptr;
  HDC dst_dc = nullptr;
  HBITMAP src = nullptr;
  HBITMAP dst = nullptr;
  void* src_bits = nullptr;
  void* dst_bits = nullptr;
  HGDIOBJ old_src = nullptr;
  HGDIOBJ old_dst = nullptr;
  BITMAPINFO dst_info = {};
  int stride = 0;

  do {
    if (screen == nullptr) {
      *error = "取屏幕 DC 失败";
      break;
    }
    src_dc = ::CreateCompatibleDC(screen);
    dst_dc = ::CreateCompatibleDC(screen);
    if (src_dc == nullptr || dst_dc == nullptr) {
      *error = "创建兼容 DC 失败";
      break;
    }

    BITMAPINFO src_info = {};
    src_info.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    src_info.bmiHeader.biWidth = width;
    src_info.bmiHeader.biHeight = height;
    src_info.bmiHeader.biPlanes = 1;
    src_info.bmiHeader.biBitCount = 32;
    src_info.bmiHeader.biCompression = BI_RGB;
    src = ::CreateDIBSection(src_dc, &src_info, DIB_RGB_COLORS, &src_bits,
                             nullptr, 0);
    if (src == nullptr || src_bits == nullptr) {
      *error = "创建位图失败";
      break;
    }
    old_src = ::SelectObject(src_dc, src);
    if (old_src == nullptr || old_src == HGDI_ERROR) {
      old_src = nullptr;
      *error = "选入源位图失败";
      break;
    }
    // 2 = PW_RENDERFULLCONTENT：走 DWM，能抓到 GPU 渲染的内容（Win8.1+）。
    const BOOL printed = ::PrintWindow(target, src_dc, 2);
    (void)printed;  // 有的应用返回 0 但画面仍然画出来了，这里不据此判失败。

    stride = ((out_w * 24 + 31) / 32) * 4;
    dst_info.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    dst_info.bmiHeader.biWidth = out_w;
    dst_info.bmiHeader.biHeight = out_h;
    dst_info.bmiHeader.biPlanes = 1;
    dst_info.bmiHeader.biBitCount = 24;
    dst_info.bmiHeader.biCompression = BI_RGB;
    dst = ::CreateDIBSection(dst_dc, &dst_info, DIB_RGB_COLORS, &dst_bits,
                             nullptr, 0);
    if (dst == nullptr || dst_bits == nullptr) {
      *error = "创建目标位图失败";
      break;
    }
    old_dst = ::SelectObject(dst_dc, dst);
    if (old_dst == nullptr || old_dst == HGDI_ERROR) {
      old_dst = nullptr;
      *error = "选入目标位图失败";
      break;
    }
    // HALFTONE 缩放要配 SetBrushOrgEx，否则半调网点会按 (0,0) 起算出现条纹。
    ::SetStretchBltMode(dst_dc, HALFTONE);
    ::SetBrushOrgEx(dst_dc, 0, 0, nullptr);
    if (::StretchBlt(dst_dc, 0, 0, out_w, out_h, src_dc, 0, 0, width, height,
                     SRCCOPY) == 0) {
      *error = "缩放窗口画面失败";
      break;
    }
    // GDI 是异步批处理的：不 Flush 就读 dst_bits，可能读到还没画的像素。
    ::GdiFlush();

    BITMAPFILEHEADER header = {};
    const BITMAPINFOHEADER info = dst_info.bmiHeader;
    header.bfType = 0x4D42;  // "BM"
    header.bfOffBits = sizeof(BITMAPFILEHEADER) + sizeof(BITMAPINFOHEADER);
    header.bfSize = header.bfOffBits + static_cast<DWORD>(stride) * out_h;
    std::ofstream out(std::filesystem::path(path), std::ios::binary);
    if (!out) {
      *error = "写 BMP 失败";
      break;
    }
    out.write(reinterpret_cast<const char*>(&header), sizeof(header));
    out.write(reinterpret_cast<const char*>(&info), sizeof(info));
    out.write(reinterpret_cast<const char*>(dst_bits),
              static_cast<std::streamsize>(stride) * out_h);
    if (!out.good()) {
      *error = "写 BMP 失败";
      break;
    }
    ok = true;
  } while (false);

  // 单一清理出口：先还原选中的旧对象，再删位图 / DC / 屏幕 DC。
  if (dst_dc != nullptr && old_dst != nullptr) {
    ::SelectObject(dst_dc, old_dst);
  }
  if (src_dc != nullptr && old_src != nullptr) {
    ::SelectObject(src_dc, old_src);
  }
  if (dst != nullptr) {
    ::DeleteObject(dst);
  }
  if (src != nullptr) {
    ::DeleteObject(src);
  }
  if (dst_dc != nullptr) {
    ::DeleteDC(dst_dc);
  }
  if (src_dc != nullptr) {
    ::DeleteDC(src_dc);
  }
  if (screen != nullptr) {
    ::ReleaseDC(nullptr, screen);
  }

  if (!ok) {
    return false;
  }
  *out_width = out_w;
  *out_height = out_h;
  return true;
}

}  // namespace

PluginWindow::PluginWindow(std::string id,
                           std::string title,
                           int width,
                           int height,
                           int min_width,
                           int min_height,
                           HWND main_window,
                           HWND anchor)
    : id_(std::move(id)),
      title_(std::move(title)),
      width_(width),
      height_(height),
      min_width_(min_width),
      min_height_(min_height),
      main_window_(main_window),
      anchor_(anchor) {}

bool PluginWindow::CreateHostWindow() {
  if (GetHandle() != nullptr) {
    ++show_epoch_;
    ::ShowWindow(GetHandle(), SW_SHOWNORMAL);
    visible_ = true;
    // 依附窗口不抢焦点：它只是 AI 窗口旁边的一块面板。
    if (anchor_ == nullptr) {
      ::SetForegroundWindow(GetHandle());
    }
    return true;
  }
  notified_ = false;
  ++show_epoch_;
  Win32Window::Point origin(0, 0);
  Win32Window::Size size(static_cast<unsigned int>(width_),
                         static_cast<unsigned int>(height_));
  if (!Create(WideFromUtf8(title_), origin, size)) {
    return false;
  }
  SetQuitOnClose(false);
  visible_ = true;
  ApplyBorderlessAndPlace();
  if (id_ == "sandbox") {
    // 预览窗：背景透明，面板自己画底色 ⇒ 展开动画能「从粘合线拉开」。
    MakeWindowTransparent(GetHandle());
  }
  return true;
}

void PluginWindow::ApplyBorderlessAndPlace() {
  HWND hwnd = GetHandle();
  if (hwnd == nullptr) {
    return;
  }
  // Borderless like v1's plugin windows (the panel draws its own header).
  LONG_PTR style = ::GetWindowLongPtr(hwnd, GWL_STYLE);
  style &= ~(WS_CAPTION | WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX |
             WS_MAXIMIZEBOX);
  style |= WS_POPUP | WS_CLIPCHILDREN;
  ::SetWindowLongPtr(hwnd, GWL_STYLE, style);

  const bool attached = anchor_ != nullptr;
  LONG_PTR ex_style = ::GetWindowLongPtr(hwnd, GWL_EXSTYLE);
  ex_style &= ~WS_EX_TOPMOST;
  if (attached) {
    // 依附窗口（AI 预览）：不占任务栏、不进 Alt+Tab —— 它属于 AI 窗口的一部分。
    ex_style = (ex_style | WS_EX_TOOLWINDOW) & ~WS_EX_APPWINDOW;
  } else {
    // WS_EX_APPWINDOW: an unowned WS_POPUP window is otherwise absent from the
    // taskbar, which would make a default-size plugin window hard to get back.
    ex_style = (ex_style & ~WS_EX_TOOLWINDOW) | WS_EX_APPWINDOW;
  }
  ::SetWindowLongPtr(hwnd, GWL_EXSTYLE, ex_style);

  // CMD-101：给所有插件窗套上 Windows 11 的自然圆角（Win10 直接忽略返回值）。
  // 只作用于窗口外缘；预览 / 对话之间的竖向粘合线由 Flutter 画，保持直角。
  ::DwmSetWindowAttribute(hwnd, kDwmWindowCornerPreference,
                          &kDwmWindowCornerRound, sizeof(kDwmWindowCornerRound));

  // CMD-056：只清 `WS_EX_TOPMOST` 位不够 —— 窗口已经处于 topmost 带里时，
  // 改扩展样式不会把它踢出那个 z 带。必须用 `HWND_NOTOPMOST` 真正取消置顶，
  // 否则池化复用的窗口会一直压在所有普通窗口上面。
  ::SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0,
                 SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);

  if (attached) {
    PlaceBesideAnchor();
    return;
  }

  // Place: centred on the main window's monitor.
  RECT work = {0, 0, 1280, 720};
  if (main_window_ != nullptr) {
    HMONITOR monitor = ::MonitorFromWindow(main_window_, MONITOR_DEFAULTTONEAREST);
    MONITORINFO info = {};
    info.cbSize = sizeof(MONITORINFO);
    if (::GetMonitorInfo(monitor, &info)) {
      work = info.rcWork;
    }
  }
  // 2026-11-26（CMD-024 / P1-9）：`width_` / `height_` 是**逻辑**像素（Dart 侧
  // 的规格），SetWindowPos 收的是物理像素。以前直接把逻辑值当物理值传，在
  // 150% / 200% 缩放下窗口只有该有尺寸的 1/2 ~ 1/3。
  const double scale = DpiScaleOf(hwnd);
  const int work_left = static_cast<int>(work.left);
  const int work_top = static_cast<int>(work.top);
  const int work_width = static_cast<int>(work.right - work.left);
  const int work_height = static_cast<int>(work.bottom - work.top);
  // Clamp to 92% of the work area (respecting min size) so a huge spec still
  // yields a window that never clips on smaller screens.
  int w = ClampDimension(LogicalToPhysical(width_, scale), work_width,
                         min_width_, scale);
  int h = ClampDimension(LogicalToPhysical(height_, scale), work_height,
                         min_height_, scale);
  if (id_ == "chat") {
    // CMD-101：AI 窗不照 Dart 侧的固定规格开，而是取工作区的 78% × 80%
    // （2560×1440 -> ~2000×1140），再夹进 minWidth..minHeight 与 92% 工作区上限。
    const WindowSize adaptive = AdaptiveChatSize(
        work_width, work_height, min_width_, min_height_, scale);
    w = adaptive.width;
    h = adaptive.height;
  }
  int x = work_left + (work_width - w) / 2;
  int y = work_top + (work_height - h) / 2;
  x = std::max(x, work_left);
  y = std::max(y, work_top);
  if (x + w > work_left + work_width) {
    x = std::max(work_left, work_left + work_width - w);
  }
  if (y + h > work_top + work_height) {
    y = std::max(work_top, work_top + work_height - h);
  }
  ::SetWindowPos(hwnd, HWND_TOP, x, y, w, h,
                 SWP_FRAMECHANGED | SWP_NOOWNERZORDER);
}

// 依附态：贴在 anchor（AI 对话框）的**左侧**，跟着它移动 / 缩放 / 显隐。
// 左边放不下时退回右侧，保证永远和 AI 窗相邻，而不是飘到屏幕中间。
void PluginWindow::PlaceBesideAnchor() {
  HWND hwnd = GetHandle();
  if (hwnd == nullptr) {
    return;
  }
  HWND anchor = anchor_;
  if (anchor == nullptr || ::IsWindow(anchor) == 0 ||
      ::IsWindowVisible(anchor) == 0 || ::IsIconic(anchor) != 0) {
    ::ShowWindow(hwnd, SW_HIDE);
    return;
  }

  RECT self;
  ::GetWindowRect(hwnd, &self);
  // 与 AI 窗同高同顶边的窗口；宽度按逻辑规格 × 目标显示器 DPI 换算（P1-9）。
  const double scale = DpiScaleOf(anchor);
  int w = static_cast<int>(self.right - self.left);
  if (w <= 0) {
    w = LogicalToPhysical(width_, scale);
  }

  RECT anchor_rect;
  ::GetWindowRect(anchor, &anchor_rect);
  // 严密贴合：与 AI 窗口**同高、同顶边**，像附件抽屉一样连成一整块。
  int h = static_cast<int>(anchor_rect.bottom - anchor_rect.top);
  if (h <= 0) {
    h = LogicalToPhysical(height_, scale);
  }
  RECT work = {0, 0, 1280, 720};
  HMONITOR monitor = ::MonitorFromWindow(anchor, MONITOR_DEFAULTTONEAREST);
  MONITORINFO info = {};
  info.cbSize = sizeof(MONITORINFO);
  if (::GetMonitorInfo(monitor, &info)) {
    work = info.rcWork;
  }
  // 与 AI 窗同高同顶边，但仍受 92% 工作区与最小尺寸约束（小屏不裁切）。
  const int work_width = static_cast<int>(work.right - work.left);
  const int work_height = static_cast<int>(work.bottom - work.top);
  w = ClampDimension(w, work_width, min_width_, scale);
  h = ClampDimension(h, work_height, min_height_, scale);
  const int work_left = static_cast<int>(work.left);
  const int work_top = static_cast<int>(work.top);
  const int work_right = static_cast<int>(work.right);
  const int work_bottom = static_cast<int>(work.bottom);

  int x = static_cast<int>(anchor_rect.left) - kAnchorGap - w;
  if (x < work_left) {
    x = static_cast<int>(anchor_rect.right) + kAnchorGap;
  }
  int y = static_cast<int>(anchor_rect.top);
  x = std::max(x, work_left);
  y = std::max(y, work_top);
  if (x + w > work_right) {
    x = std::max(work_left, work_right - w);
  }
  if (y + h > work_bottom) {
    h = std::max(1, work_bottom - y);
  }
  // 第一帧之前不要显示（会闪白底）；之后才允许在锚点重新出现时把它带回来。
  // 池子里的窗口（visible_ == false）绝不能因为锚点动一下又被顶出来。
  ::SetWindowPos(hwnd, HWND_TOP, x, y, w, h,
                 SWP_NOACTIVATE | (revealed_ && visible_ ? SWP_SHOWWINDOW : 0));
}

void PluginWindow::SyncToAnchor() {
  if (anchor_ != nullptr) {
    PlaceBesideAnchor();
  }
}

void PluginWindow::SetBoundsPhysical(int x, int y, int width, int height) {
  HWND hwnd = GetHandle();
  if (hwnd == nullptr) {
    return;
  }
  ::SetWindowPos(hwnd, nullptr, x, y, width, height,
                 SWP_NOZORDER | SWP_NOACTIVATE);
}

void PluginWindow::SetMiniMode(bool mini) {
  HWND hwnd = GetHandle();
  if (hwnd == nullptr || mini == mini_) {
    return;
  }
  const UINT dpi = ::GetDpiForWindow(hwnd);
  if (mini) {
    ::GetWindowRect(hwnd, &mini_restore_);
    mini_saved_min_width_ = min_width_;
    mini_saved_min_height_ = min_height_;
    // 允许窗口缩到比常规面板更小；退出小窗时恢复（见下面的 else 分支）。
    min_width_ = 320;
    min_height_ = 120;
    mini_ = true;
    const int w = ::MulDiv(360, static_cast<int>(dpi), 96);
    const int h = ::MulDiv(148, static_cast<int>(dpi), 96);
    // 以右下角为锚：播放条在窗口底部，缩小时视觉上「收进右下角」。
    int x = mini_restore_.right - w;
    int y = mini_restore_.bottom - h;
    // 夹进工作区，避免缩到屏幕外。
    HMONITOR monitor = ::MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
    MONITORINFO info = {};
    info.cbSize = sizeof(MONITORINFO);
    if (::GetMonitorInfo(monitor, &info)) {
      x = std::max(static_cast<int>(info.rcWork.left),
                   std::min(x, static_cast<int>(info.rcWork.right) - w));
      y = std::max(static_cast<int>(info.rcWork.top),
                   std::min(y, static_cast<int>(info.rcWork.bottom) - h));
    }
    SetBoundsPhysical(x, y, w, h);
    return;
  }
  mini_ = false;
  min_width_ = mini_saved_min_width_;
  min_height_ = mini_saved_min_height_;
  SetBoundsPhysical(mini_restore_.left, mini_restore_.top,
                    mini_restore_.right - mini_restore_.left,
                    mini_restore_.bottom - mini_restore_.top);
}

// ── Route A：向左扩 / 缩（内嵌预览）───────────────────────────────
//
// 预览区在聊天侧**左边**：窗口右缘固定，宽度向左长。所以不能只 SetWindowPos
// 改大小（那会以左上角为锚向右长）。这里按工作区夹取，屏幕边沿处宁可少扩也
// 不把窗口挪到聊天右侧；实际扩出的物理像素留给 CollapseLeft 原路缩回。
void PluginWindow::ExpandLeft(int delta_logical) {
  HWND hwnd = GetHandle();
  if (hwnd == nullptr || delta_logical <= 0) {
    return;
  }
  const UINT dpi = ::GetDpiForWindow(hwnd);
  int delta = ::MulDiv(delta_logical, static_cast<int>(dpi), 96);
  if (delta <= 0) {
    return;
  }
  RECT rect = {0, 0, 0, 0};
  if (::GetWindowRect(hwnd, &rect) == 0) {
    return;
  }
  const RECT work = WorkAreaOf(hwnd);
  const int work_w = static_cast<int>(work.right - work.left);
  const int work_h = static_cast<int>(work.bottom - work.top);
  if (work_w <= 0 || work_h <= 0) {
    return;
  }
  const int width = static_cast<int>(rect.right - rect.left);
  // 先按「不超出工作区总宽」夹；再按左缘夹（贴左屏边时少扩，而不是跳右）。
  const int max_by_width = work_w - width;
  if (max_by_width <= 0) {
    return;
  }
  if (delta > max_by_width) {
    delta = max_by_width;
  }
  int new_left = static_cast<int>(rect.left) - delta;
  if (new_left < static_cast<int>(work.left)) {
    delta -= static_cast<int>(work.left) - new_left;
    new_left = static_cast<int>(work.left);
  }
  if (delta <= 0) {
    return;
  }
  const int new_w = width + delta;
  ::SetWindowPos(hwnd, nullptr, new_left, static_cast<int>(rect.top), new_w,
                 static_cast<int>(rect.bottom - rect.top),
                 SWP_NOZORDER | SWP_NOACTIVATE);
  expanded_left_px_ += delta;
}

void PluginWindow::CollapseLeft(int delta_logical) {
  HWND hwnd = GetHandle();
  if (hwnd == nullptr || expanded_left_px_ <= 0) {
    return;
  }
  const UINT dpi = ::GetDpiForWindow(hwnd);
  int delta = delta_logical > 0
                  ? ::MulDiv(delta_logical, static_cast<int>(dpi), 96)
                  : expanded_left_px_;
  if (delta <= 0 || delta > expanded_left_px_) {
    delta = expanded_left_px_;
  }
  RECT rect = {0, 0, 0, 0};
  if (::GetWindowRect(hwnd, &rect) == 0) {
    return;
  }
  const int width = static_cast<int>(rect.right - rect.left);
  const int min_w = ::MulDiv(min_width_, static_cast<int>(dpi), 96);
  int shrink = delta;
  if (width - shrink < min_w) {
    shrink = width - min_w;
  }
  if (shrink <= 0) {
    expanded_left_px_ = 0;
    return;
  }
  const int new_left = static_cast<int>(rect.left) + shrink;
  const int new_w = width - shrink;
  ::SetWindowPos(hwnd, nullptr, new_left, static_cast<int>(rect.top), new_w,
                 static_cast<int>(rect.bottom - rect.top),
                 SWP_NOZORDER | SWP_NOACTIVATE);
  expanded_left_px_ -= shrink;
  if (expanded_left_px_ < 0) {
    expanded_left_px_ = 0;
  }
}

// ── 手动缩放 ─────────────────────────────────────────────────────
//
// 无边框插件窗没有 WS_THICKFRAME，系统的 sizing loop 不会启动（用户实测：
// 拖边缘没有反应、也没有光标）。而 Flutter 的 view 子窗铺满整个客户区，
// 鼠标永远落在子窗上，父窗收不到 WM_NCHITTEST —— 所以真正的入口在 Dart：
// 面板自己在四条边 / 四个角放 6px 的手势条（同时给出缩放光标），按下后
// 依次调 "resizeStart" / "resizeUpdate" / "resizeEnd"，这里只按全局光标
// 位置改窗口矩形。

void PluginWindow::BeginResize(int hit, bool capture) {
  HWND hwnd = GetHandle();
  if (hwnd == nullptr) {
    return;
  }
  resizing_ = true;
  resize_hit_ = hit;
  ::GetCursorPos(&resize_start_cursor_);
  ::GetWindowRect(hwnd, &resize_start_rect_);
  if (capture) {
    ::SetCapture(hwnd);
  }
}

void PluginWindow::UpdateResize() {
  if (!resizing_) {
    return;
  }
  HWND hwnd = GetHandle();
  if (hwnd == nullptr) {
    return;
  }
  POINT cursor;
  ::GetCursorPos(&cursor);
  const int dx = cursor.x - resize_start_cursor_.x;
  const int dy = cursor.y - resize_start_cursor_.y;
  RECT rect = resize_start_rect_;
  const UINT dpi = ::GetDpiForWindow(hwnd);
  const int min_w = ::MulDiv(min_width_, static_cast<int>(dpi), 96);
  const int min_h = ::MulDiv(min_height_, static_cast<int>(dpi), 96);

  switch (resize_hit_) {
    case HTLEFT:
      rect.left = std::min(rect.left + dx, rect.right - min_w);
      break;
    case HTRIGHT:
      rect.right = std::max(rect.right + dx, rect.left + min_w);
      break;
    case HTTOP:
      rect.top = std::min(rect.top + dy, rect.bottom - min_h);
      break;
    case HTBOTTOM:
      rect.bottom = std::max(rect.bottom + dy, rect.top + min_h);
      break;
    case HTTOPLEFT:
      rect.left = std::min(rect.left + dx, rect.right - min_w);
      rect.top = std::min(rect.top + dy, rect.bottom - min_h);
      break;
    case HTTOPRIGHT:
      rect.right = std::max(rect.right + dx, rect.left + min_w);
      rect.top = std::min(rect.top + dy, rect.bottom - min_h);
      break;
    case HTBOTTOMLEFT:
      rect.left = std::min(rect.left + dx, rect.right - min_w);
      rect.bottom = std::max(rect.bottom + dy, rect.top + min_h);
      break;
    case HTBOTTOMRIGHT:
      rect.right = std::max(rect.right + dx, rect.left + min_w);
      rect.bottom = std::max(rect.bottom + dy, rect.top + min_h);
      break;
    default:
      return;
  }
  ::SetWindowPos(hwnd, nullptr, rect.left, rect.top,
                 rect.right - rect.left, rect.bottom - rect.top,
                 SWP_NOZORDER | SWP_NOACTIVATE);
}

void PluginWindow::EndResize() {
  if (!resizing_) {
    return;
  }
  // Flutter 的 GestureDetector 在原生 SetCapture 之后可能收到一次 cancel，
  // 会对这里发 resizeEnd；此时鼠标其实还按着，提前结束就会回到「只能放大
  // 一点点」的旧问题。以真实按键状态为准：交换了主副键时左键功能在 VK_RBUTTON。
  const int button = ::GetSystemMetrics(SM_SWAPBUTTON) != 0 ? VK_RBUTTON
                                                            : VK_LBUTTON;
  if ((::GetAsyncKeyState(button) & 0x8000) != 0) {
    return;
  }
  resizing_ = false;
  resize_hit_ = 0;
  if (::GetCapture() == GetHandle()) {
    ::ReleaseCapture();
  }
}

bool PluginWindow::OnCreate() {
  if (!Win32Window::OnCreate()) {
    return false;
  }

  RECT frame = GetClientArea();
  flutter::DartProject project(L"data");
  // Third entrypoint (main window / attachment drawer are the other two):
  // lib/plugin_window_main.dart.
  project.set_dart_entrypoint("pluginWindowMain");
  // CMD-131A：副窗引擎也必须显式关 Impeller。release 构建里环境变量开关
  // （`FLUTTER_ENGINE_SWITCH_n`）整段被编译掉，只有程序化开关有效；
  // `flutter_windows.dll+0x1e220` 每次都崩在副窗 teardown 的 Impeller 路径上。
  project.set_impeller_switch(flutter::ImpellerSwitch::Disabled);

  controller_ = std::make_unique<flutter::FlutterViewController>(
      frame.right - frame.left, frame.bottom - frame.top, project);
  if (!controller_->engine() || !controller_->view()) {
    return false;
  }
  SetChildContent(controller_->view()->GetNativeWindow());

  channel_ = std::make_unique<flutter::MethodChannel<flutter::EncodableValue>>(
      controller_->engine()->messenger(), "lunac/plugin-window",
      &flutter::StandardMethodCodec::GetInstance());
  // 捕获 `alive` 的**值**（不是 this）：引擎被销毁后迟到的通道调用会看到
  // `*alive == false` 就退出，不会摸到已释放的窗口对象。
  std::shared_ptr<bool> alive = alive_;
  channel_->SetMethodCallHandler(
      [this, alive](const flutter::MethodCall<flutter::EncodableValue>& call,
                    std::unique_ptr<flutter::MethodResult<flutter::EncodableValue>>
                        result) {
        if (!*alive) {
          result->Success();
          return;
        }
        const std::string& method = call.method_name();
        if (method == "ready") {
          SendInit();
          result->Success();
          return;
        }
        if (method == "close") {
          // 先回 Dart（它正在等这个 Future），再收窗 —— 顺序反了会把回复写进
          // 已经藏起来的引擎 messenger 里。
          result->Success();
          close_confirmed_ = true;
          HideToPool();
          return;
        }
        if (method == "miniOn") {
          SetMiniMode(true);
          result->Success();
          return;
        }
        if (method == "miniOff") {
          SetMiniMode(false);
          result->Success();
          return;
        }
        if (method == "expandLeft" || method == "collapseLeft") {
          // Route A：Dart 传逻辑像素（编码成 double），这里按窗口 DPI 换算。
          int logical = 0;
          const flutter::EncodableValue* value = call.arguments();
          if (value != nullptr) {
            if (const auto* as_double = std::get_if<double>(value)) {
              logical = static_cast<int>(std::lround(*as_double));
            } else if (const auto* as_int = std::get_if<int32_t>(value)) {
              logical = static_cast<int>(*as_int);
            } else if (const auto* as_long = std::get_if<int64_t>(value)) {
              logical = static_cast<int>(*as_long);
            }
          }
          if (method == "expandLeft") {
            ExpandLeft(logical);
          } else {
            CollapseLeft(logical);
          }
          result->Success();
          return;
        }
        if (method == "drag") {
          // Started by the panel header. ReleaseCapture is required, otherwise
          // the mouse is still captured by the Flutter child window and the
          // modal move loop never sees WM_MOUSEMOVE.
          HWND hwnd = GetHandle();
          if (hwnd != nullptr) {
            ::ReleaseCapture();
            ::SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION, 0);
          }
          result->Success();
          return;
        }
        if (method == "resizeStart") {
          // 边缘手势条（Dart 侧）报告自己抓的是哪条边 / 哪个角。
          const auto* hit_name = std::get_if<std::string>(call.arguments());
          const std::string name = hit_name == nullptr ? std::string() : *hit_name;
          int hit = 0;
          if (name == "left") {
            hit = HTLEFT;
          } else if (name == "right") {
            hit = HTRIGHT;
          } else if (name == "top") {
            hit = HTTOP;
          } else if (name == "bottom") {
            hit = HTBOTTOM;
          } else if (name == "topLeft") {
            hit = HTTOPLEFT;
          } else if (name == "topRight") {
            hit = HTTOPRIGHT;
          } else if (name == "bottomLeft") {
            hit = HTBOTTOMLEFT;
          } else if (name == "bottomRight") {
            hit = HTBOTTOMRIGHT;
          }
          if (hit != 0) {
            // Dart 只负责「按下」这一下；窗口放大时鼠标会跑到窗口外，
            // 必须由原生捕获后续 move / up，否则表现为「只能放大一点点」。
            BeginResize(hit, /*capture=*/true);
          }
          result->Success(flutter::EncodableValue(hit != 0));
          return;
        }
        if (method == "resizeUpdate") {
          UpdateResize();
          result->Success();
          return;
        }
        if (method == "resizeEnd") {
          EndResize();
          result->Success();
          return;
        }
        if (method == "appCapture") {
          // 一档：抓一帧真实窗口画面（只读）。返回落盘的 BMP 路径。
          const auto* target = std::get_if<std::string>(call.arguments());
          const std::string name = target == nullptr ? std::string() : *target;
          const std::wstring exe = ExeBaseNameLower(name);
          HWND found = FindWindowByExe(exe);
          flutter::EncodableMap reply;
          if (found == nullptr) {
            reply[flutter::EncodableValue("ok")] = flutter::EncodableValue(false);
            reply[flutter::EncodableValue("error")] =
                flutter::EncodableValue("没有找到正在运行的应用窗口");
            result->Success(flutter::EncodableValue(reply));
            return;
          }
          const std::filesystem::path dir(AppPreviewDir());
          std::error_code create_error;
          std::filesystem::create_directories(dir, create_error);
          std::wstring base = exe.empty() ? std::wstring(L"app") : exe;
          const std::filesystem::path file = dir / (base + L".bmp");
          int width = 0;
          int height = 0;
          std::string error;
          const bool ok =
              CaptureWindowToBmp(found, file.wstring(), &width, &height, &error);
          wchar_t title[256] = {0};
          ::GetWindowTextW(found, title, static_cast<int>(std::size(title)));
          reply[flutter::EncodableValue("ok")] = flutter::EncodableValue(ok);
          reply[flutter::EncodableValue("path")] =
              flutter::EncodableValue(Utf8FromWide(file.wstring()));
          reply[flutter::EncodableValue("title")] =
              flutter::EncodableValue(Utf8FromWide(std::wstring(title)));
          reply[flutter::EncodableValue("width")] = flutter::EncodableValue(width);
          reply[flutter::EncodableValue("height")] =
              flutter::EncodableValue(height);
          reply[flutter::EncodableValue("error")] = flutter::EncodableValue(error);
          result->Success(flutter::EncodableValue(reply));
          return;
        }
        if (method == "appDock") {
          // 二档：把真实窗口挪到面板区域（不重父化）。参数 = [exe, x, y, w, h]。
          const auto* args = std::get_if<flutter::EncodableList>(call.arguments());
          const auto* target =
              args != nullptr && !args->empty() ? std::get_if<std::string>(&(*args)[0])
                                                : nullptr;
          flutter::EncodableMap reply;
          if (args == nullptr || args->size() < 5 || target == nullptr) {
            reply[flutter::EncodableValue("ok")] = flutter::EncodableValue(false);
            reply[flutter::EncodableValue("error")] =
                flutter::EncodableValue("参数不完整");
            result->Success(flutter::EncodableValue(reply));
            return;
          }
          auto pixel = [&args](size_t index) {
            const flutter::EncodableValue& value = (*args)[index];
            if (const auto* number = std::get_if<double>(&value)) {
              return static_cast<int>(std::lround(*number));
            }
            if (const auto* number = std::get_if<int32_t>(&value)) {
              return static_cast<int>(*number);
            }
            if (const auto* number = std::get_if<int64_t>(&value)) {
              return static_cast<int>(*number);
            }
            return 0;
          };
          RECT rect = {pixel(1), pixel(2), 0, 0};
          rect.right = rect.left + pixel(3);
          rect.bottom = rect.top + pixel(4);
          std::string error;
          const bool ok = PluginWindowManager::GetInstance()->DockApp(
              GetHandle(), *target, rect, &error);
          reply[flutter::EncodableValue("ok")] = flutter::EncodableValue(ok);
          reply[flutter::EncodableValue("error")] = flutter::EncodableValue(error);
          result->Success(flutter::EncodableValue(reply));
          return;
        }
        if (method == "appUndock") {
          PluginWindowManager::GetInstance()->UndockApp(GetHandle());
          result->Success(flutter::EncodableValue(true));
          return;
        }
        if (method == "sandboxOpen") {
          // 只在 AI 窗里用：给它一个「预览窗还在不在」的探针。
          result->Success(flutter::EncodableValue(
              PluginWindowManager::GetInstance()->IsOpen("sandbox")));
          return;
        }
        if (method == "restoreChat") {
          // 预览窗关闭后的兜底「回弹」：不依赖销毁回调是否走通。
          PluginWindowManager::GetInstance()->RestoreAnchorWidth(GetHandle());
          result->Success(flutter::EncodableValue(true));
          return;
        }
        if (method == "minimize") {
          HWND hwnd = GetHandle();
          if (hwnd != nullptr) {
            ::ShowWindow(hwnd, SW_MINIMIZE);
          }
          result->Success();
          return;
        }
        if (method == "pin") {
          // v1 plugin titlebar: the pin button toggles always-on-top.
          bool pinned = true;
          if (const bool* value = std::get_if<bool>(call.arguments())) {
            pinned = *value;
          }
          HWND hwnd = GetHandle();
          if (hwnd != nullptr) {
            ::SetWindowPos(hwnd, pinned ? HWND_TOPMOST : HWND_NOTOPMOST, 0, 0,
                           0, 0,
                           SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
          }
          result->Success(flutter::EncodableValue(pinned));
          return;
        }
        result->NotImplemented();
      });

  // "lunac/sandbox-host": any panel running in this engine (the AI chat panel)
  // can open the sandbox preview window; it opens beside this window.
  sandbox_channel_ =
      std::make_unique<flutter::MethodChannel<flutter::EncodableValue>>(
          controller_->engine()->messenger(), "lunac/sandbox-host",
          &flutter::StandardMethodCodec::GetInstance());
  sandbox_channel_->SetMethodCallHandler(
      [this, alive](const flutter::MethodCall<flutter::EncodableValue>& call,
                    std::unique_ptr<flutter::MethodResult<flutter::EncodableValue>>
                        result) {
        if (!*alive) {
          result->Success();
          return;
        }
        if (call.method_name() == "open") {
          PluginWindowManager* manager = PluginWindowManager::GetInstance();
          const bool ok = manager->Open(
              "sandbox", "Sandbox", kPreviewLogicalWidth, kDockedLogicalHeight,
              560, 380, std::vector<std::string>(), std::string(),
              GetHandle());
          if (ok) {
            // 双窗布局：AI 窗收窄到 720×1140，预览 1440×1140 贴在它左侧。
            manager->LayoutForPreview(GetHandle());
          }
          result->Success(flutter::EncodableValue(ok));
          return;
        }
        if (call.method_name() == "close") {
          PluginWindowManager::GetInstance()->Close("sandbox");
          result->Success();
          return;
        }
        if (call.method_name() == "isOpen") {
          result->Success(flutter::EncodableValue(
              PluginWindowManager::GetInstance()->IsOpen("sandbox")));
          return;
        }
        result->NotImplemented();
      });

  // 文件拖放（2026-11-20 用户口径）：插件窗里的对话输入框也要能拖文件进来。
  // 主窗早就有 DragAcceptFiles + WM_DROPFILES；插件窗是独立 engine，之前没接，
  // 所以拖到 AI 对话窗上没有任何反应。这里补齐同名通道（lib/platform/drop.dart）。
  ::DragAcceptFiles(GetHandle(), TRUE);
  drop_channel_ =
      std::make_unique<flutter::MethodChannel<flutter::EncodableValue>>(
          controller_->engine()->messenger(), "lunac/drop",
          &flutter::StandardMethodCodec::GetInstance());

  // 剪贴板文件：资源管理器里 Ctrl+C 复制文件后 Ctrl+V 粘进对话输入框。
  clipboard_channel_ =
      std::make_unique<flutter::MethodChannel<flutter::EncodableValue>>(
          controller_->engine()->messenger(), "lunac/clipboard",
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

  controller_->engine()->SetNextFrameCallback([this, alive, epoch = show_epoch_]() {
    // CMD-130D：`tearing_down_` 也要看 —— `GetHandle()` 在 `WM_NCDESTROY` 之后才
    // 变空，而 controller 在那之前就已经 reset 了；这一帧回调此刻再去 Show() 就是
    // 在一个已析构的 controller 上重绘（副窗关闭闪退的另一条来路）。
    if (!*alive || tearing_down_ || GetHandle() == nullptr) {
      return;
    }
    // 帧是异步的：发起这一帧之后用户可能已经点 X（HideToPool → visible_ = false）
    // 或者已经被新的 Reopen 接手（show_epoch_ 变了）。两种情况下都不能再 Show 出来。
    if (!visible_ || epoch != show_epoch_) {
      return;
    }
    Show();
    visible_ = true;
    revealed_ = true;
    // 依附窗口不抢焦点（用户可能正在 AI 输入框里打字）。
    if (anchor_ == nullptr) {
      ::SetForegroundWindow(GetHandle());
    }
  });
  controller_->ForceRedraw();
  return true;
}

void PluginWindow::SendInit() {
  if (channel_ == nullptr) {
    return;
  }
  flutter::EncodableList args;
  args.emplace_back(flutter::EncodableValue(id_));
  args.emplace_back(flutter::EncodableValue(title_));
  flutter::EncodableList files;
  for (const auto& path : attachments_) {
    files.emplace_back(flutter::EncodableValue(path));
  }
  args.emplace_back(flutter::EncodableValue(files));
  // 4th element: the query the user searched for (chat prefill).
  args.emplace_back(flutter::EncodableValue(query_));
  channel_->InvokeMethod("init",
                         std::make_unique<flutter::EncodableValue>(args));
}

// Bug 5：窗口已经开着，Dart 带着**新的** query 又来了一次 Open（典型场景：
// 「运行时」面板从插件 A 切到插件 B）。引擎和 HWND 都不重建，只把新 payload
// 推过去；Dart 收到 `updateQuery` 后换 ValueKey 重建面板树。
void PluginWindow::UpdateQuery(std::string query) {
  if (query_ == query) {
    return;
  }
  query_ = std::move(query);
  if (channel_ == nullptr) {
    return;
  }
  flutter::EncodableList args;
  args.emplace_back(flutter::EncodableValue(id_));
  args.emplace_back(flutter::EncodableValue(query_));
  channel_->InvokeMethod("updateQuery",
                         std::make_unique<flutter::EncodableValue>(args));
}

void PluginWindow::CloseFromHost() {
  HWND hwnd = GetHandle();
  if (hwnd != nullptr) {
    ::PostMessage(hwnd, WM_CLOSE, 0, 0);
  }
}

// 池化收窗：一切都收（定时器 / 缩放捕获 / 收尾标志 / 小窗档），窗口只是藏起来，
// 引擎继续活着 ⇒ 下次开同一个插件不用再建一个 engine（那正是 release 里
// `0xC000041D` 的来源：多引擎反复关/开时 flutter_windows.dll 在已拆的 messenger
// 上派发消息）。
void PluginWindow::HideToPool() {
  HWND hwnd = GetHandle();
  if (hwnd != nullptr) {
    ::KillTimer(hwnd, kCloseFallbackTimer);
  }
  // 作废所有还没跑完的帧回调（见 show_epoch_）。
  ++show_epoch_;
  if (resizing_) {
    resizing_ = false;
    resize_hit_ = 0;
    if (::GetCapture() == hwnd) {
      ::ReleaseCapture();
    }
  }
  close_requested_ = false;
  close_confirmed_ = false;
  mini_ = false;
  expanded_left_px_ = 0;
  visible_ = false;
  // 停靠的应用窗先还回：宿主藏起来后再还回，那些窗口会留在面板位置。
  PluginWindowManager::GetInstance()->UndockApp(hwnd);
  if (hwnd != nullptr) {
    // CMD-056：池化复用的窗口必须真的退出 topmost 带（用户点过图钉、主窗留了
    // `WS_EX_TOPMOST`，光清样式位不够，`HWND_NOTOPMOST` 才生效）。
    ::SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0,
                   SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    ::ShowWindow(hwnd, SW_HIDE);
  }
  // 台账在这里收：包含「依附在本窗口上的预览窗要一起收」这件事
  // （池化之后没有 OnDestroy，这条链路必须显式走一遍）。
  PluginWindowManager::GetInstance()->OnWindowHidden(id_, hwnd);
}

bool PluginWindow::Reopen(std::string id,
                          std::string title,
                          int width,
                          int height,
                          int min_width,
                          int min_height,
                          HWND anchor,
                          std::vector<std::string> attachments,
                          std::string query) {
  HWND hwnd = GetHandle();
  // CMD-130D：收尾中的窗口不允许被池化复用（controller 正在拆）。
  if (hwnd == nullptr || destroyed_ || tearing_down_) {
    return false;
  }
  id_ = std::move(id);
  title_ = std::move(title);
  width_ = width;
  height_ = height;
  min_width_ = min_width;
  min_height_ = min_height;
  anchor_ = anchor;
  attachments_ = std::move(attachments);
  query_ = std::move(query);
  // 新一次「上线」：作废旧帧回调，同时把等待中的关窗请求撤掉。
  ++show_epoch_;
  close_requested_ = false;
  close_confirmed_ = false;
  HWND timer_hwnd = GetHandle();
  if (timer_hwnd != nullptr) {
    ::KillTimer(timer_hwnd, kCloseFallbackTimer);
  }
  // 池子里的引擎早就渲染过第一帧：直接允许贴边显示，不再等一次 frame 回调。
  revealed_ = true;
  visible_ = true;
  // 新规格 ⇒ 重新摆位置（依附预览按新 anchor 贴边，普通窗居中）。
  ::SetWindowTextW(hwnd, WideFromUtf8(title_).c_str());
  ApplyBorderlessAndPlace();
  ::ShowWindow(hwnd, SW_SHOWNORMAL);
  if (anchor_ == nullptr) {
    ::SetForegroundWindow(hwnd);
  }
  // 复用同一个面板 State 会带着上一次的文件 / 查询词；Dart 侧靠 `_sessionEpoch`
  // 换 Key 重新挂载（见 plugin_window_main.dart）。
  SendInit();
  return true;
}

bool PluginWindow::CancelPendingClose() {
  if (!close_requested_) {
    return false;
  }
  HWND hwnd = GetHandle();
  if (hwnd != nullptr) {
    ::KillTimer(hwnd, kCloseFallbackTimer);
  }
  close_requested_ = false;
  close_confirmed_ = false;
  ++show_epoch_;
  // Dart 已经收到 closeRequested 并在卸载面板树：让它按新会话重新挂载
  // （`_sessionEpoch` 换 Key），否则用户看到的是一个被清空的面板。
  if (channel_ != nullptr) {
    SendInit();
  }
  return true;
}

void PluginWindow::ForceDestroyForShutdown() {
  HWND hwnd = GetHandle();
  if (hwnd != nullptr) {
    ::KillTimer(hwnd, kCloseFallbackTimer);
  }
  visible_ = false;
  close_confirmed_ = true;
  Destroy();
}

void PluginWindow::RequestClose() {
  HWND hwnd = GetHandle();
  if (hwnd == nullptr) {
    return;
  }
  if (close_confirmed_ || channel_ == nullptr) {
    // 引擎没跑起来 / 已经确认过了：没有任何 Dart 侧要收尾的东西，直接进池子，
    // 否则这条窗口只能等 12 秒兜底定时器（用户点了 X 却毫无反应）。
    HideToPool();
    return;
  }
  if (close_requested_) {
    return;  // 已经在等 Dart 收尾，重复点 X 不叠加。
  }
  close_requested_ = true;
  // Dart 侧：卸载面板树 → dispose（停 Timer / 停播放 / await isolate）
  // → 再回调 "close"。这条路径与面板标题栏的 X 完全一致。
  channel_->InvokeMethod("closeRequested", nullptr);
  ::SetTimer(hwnd, kCloseFallbackTimer, kCloseFallbackMs, nullptr);
}

void PluginWindow::OnDestroy() {
  // 池化之后唯一真正拆引擎的地方（应用退出 / 对象析构）。重入保护在
  // Win32Window::Destroy() 里，这里再兜一层：Dart 的 dispose 只跑一次。
  if (destroyed_) {
    return;
  }
  // `Win32Window::Create()` 一上来会调 `Destroy()`（清掉旧 HWND）。那个时刻还没有
  // 引擎、也没有窗口，整个收尾都不该跑 —— 否则会在开窗之前就给 Dart 发一条假的
  // "closed"。真正销毁时至少还有一个 handle 或 controller 在。
  if (GetHandle() == nullptr && controller_ == nullptr) {
    return;
  }
  // CMD-130D：从这一行起不再把任何 Win32 消息转给 controller。`DestroyWindow`
  // 之后系统仍会派发 `WM_NCDESTROY` / `WM_ACTIVATE` / `WM_SIZE`，在正在析构的
  // `FlutterViewController` 上处理它们就是 `flutter_windows.dll` 里那次
  // 0xC0000005 / 0xC000041D（Impeller 路径下副窗关闭闪退）。
  tearing_down_ = true;
  destroyed_ = true;
  *alive_ = false;
  HWND hwnd = GetHandle();
  if (hwnd != nullptr) {
    ::KillTimer(hwnd, kCloseFallbackTimer);
  }
  visible_ = false;
  if (!notified_) {
    notified_ = true;
    // 停靠的应用窗：宿主没了就还回原矩形 / 原样式（否则会把别人的窗口留在面板位置）。
    PluginWindowManager::GetInstance()->UndockApp(hwnd);
    PluginWindowManager::GetInstance()->OnWindowDestroyed(id_);
    // The sandbox preview is attached to the window it was opened from: when
    // that window goes away, the preview goes with it.
    PluginWindowManager::GetInstance()->OnAnchorDestroyed(hwnd);
  }
  // 先把通道的回调摘掉，再 reset：否则引擎销毁后仍可能派发到已经释放的 lambda。
  if (channel_) {
    channel_->SetMethodCallHandler(nullptr);
  }
  if (sandbox_channel_) {
    sandbox_channel_->SetMethodCallHandler(nullptr);
  }
  if (clipboard_channel_) {
    clipboard_channel_->SetMethodCallHandler(nullptr);
  }
  sandbox_channel_.reset();
  drop_channel_.reset();
  clipboard_channel_.reset();
  channel_.reset();
  // 子窗（Flutter view）先脱钩再拆 controller：controller 析构会销毁 view，
  // 留着指针只会让后续 WM_SIZE / WM_ACTIVATE 摸到死 handle。
  ClearChildContent();
  controller_.reset();
  Win32Window::OnDestroy();
}

LRESULT PluginWindow::MessageHandler(HWND hwnd,
                                     UINT const message,
                                     WPARAM const wparam,
                                     LPARAM const lparam) noexcept {
  // CMD-130D：收尾开始后，任何消息都不许再摸 controller ——
  // 也不许走下面的 `WM_MOVE` / `WM_SHOWWINDOW` 分支去调 `PluginWindowManager::Sync*`
  // （那些路径会解引用 `hwnd` 对应的窗口对象，而它此刻正在拆）。
  // `WM_DESTROY` / `WM_NCDESTROY` 必须继续往下走，`Win32Window` 靠它们收尾。
  if (tearing_down_ && message != WM_DESTROY && message != WM_NCDESTROY) {
    return DefWindowProc(hwnd, message, wparam, lparam);
  }
  switch (message) {
    // 文件拖放：把真实路径数组交给本窗口的 Dart 侧（对话输入框插附件胶囊）。
    case WM_DROPFILES: {
      flutter::EncodableList files;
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
    // 依附预览：AI 窗口一动 / 一缩放 / 一显隐，预览始终贴在它左侧。
    case WM_MOVE:
    case WM_SIZE:
    case WM_SHOWWINDOW: {
      // 最小化也会发 SW_HIDE：不能把 visible_ 折成 false（那会让「开着但最小化」
      // 的窗被当成关掉，配额和 list 都会算错）。池化状态只由 HideToPool /
      // Reopen / OnDestroy 改。
      if (message == WM_SHOWWINDOW && wparam == FALSE) {
        // 本窗口刚藏起来：依附在自己身上的预览窗必须同步收（否则它会留在原地
        // 陪着一个看不见的宿主）。P1-12 要求这条路径显式走一次 SyncSandbox。
        PluginWindowManager::GetInstance()->SyncSandbox(hwnd);
        PluginWindowManager::GetInstance()->SyncDock(hwnd);
        break;
      }
      if (anchor_ == nullptr) {
        PluginWindowManager::GetInstance()->SyncSandbox(hwnd);
      }
      // 停靠的应用窗跟着预览窗一起移动 / 缩放。
      PluginWindowManager::GetInstance()->SyncDock(hwnd);
      break;
    }
    case WM_NCLBUTTONDOWN: {
      // 无边框窗口不会替我们启动系统 sizing loop ⇒ 自己接管（见 BeginResize）。
      const int hit = static_cast<int>(wparam);
      if (hit == HTLEFT || hit == HTRIGHT || hit == HTTOP || hit == HTBOTTOM ||
          hit == HTTOPLEFT || hit == HTTOPRIGHT || hit == HTBOTTOMLEFT ||
          hit == HTBOTTOMRIGHT) {
        BeginResize(hit);
        return 0;
      }
      break;
    }
    case WM_MOUSEMOVE: {
      if (resizing_) {
        UpdateResize();
        return 0;
      }
      break;
    }
    case WM_LBUTTONUP: {
      if (resizing_) {
        EndResize();
        return 0;
      }
      break;
    }
    case WM_CAPTURECHANGED: {
      if (resizing_) {
        resizing_ = false;
        resize_hit_ = 0;
      }
      break;
    }
    case WM_NCHITTEST: {
      POINT pt = {GET_X_LPARAM(lparam), GET_Y_LPARAM(lparam)};
      RECT rect;
      ::GetWindowRect(hwnd, &rect);
      const UINT dpi = ::GetDpiForWindow(hwnd);
      const int border = ::MulDiv(kResizeBorder, static_cast<int>(dpi), 96);
      const bool left = pt.x < rect.left + border;
      const bool right = pt.x >= rect.right - border;
      const bool top = pt.y < rect.top + border;
      const bool bottom = pt.y >= rect.bottom - border;
      if (top && left) return HTTOPLEFT;
      if (top && right) return HTTOPRIGHT;
      if (bottom && left) return HTBOTTOMLEFT;
      if (bottom && right) return HTBOTTOMRIGHT;
      if (left) return HTLEFT;
      if (right) return HTRIGHT;
      if (top) return HTTOP;
      if (bottom) return HTBOTTOM;
      // The rest of the window is ordinary content: dragging is started from
      // the Flutter header ("drag"), so buttons there stay clickable.
      return HTCLIENT;
    }
    case WM_GETMINMAXINFO: {
      auto* info = reinterpret_cast<MINMAXINFO*>(lparam);
      UINT dpi = ::GetDpiForWindow(hwnd);
      info->ptMinTrackSize.x =
          ::MulDiv(min_width_, static_cast<int>(dpi), 96);
      info->ptMinTrackSize.y =
          ::MulDiv(min_height_, static_cast<int>(dpi), 96);
      return 0;
    }
    case WM_CLOSE:
      // 不再直接 Destroy：先让 Dart 卸载面板（见 RequestClose）。Alt+F4 /
      // 任务栏关闭以前绕过 Dart，引擎带着活跃定时器被拆 ⇒ 闪退。
      RequestClose();
      return 0;
    case WM_TIMER:
      if (wparam == kCloseFallbackTimer) {
        ::KillTimer(hwnd, kCloseFallbackTimer);
        close_confirmed_ = true;
        // 兜底同样只是收进池子：Dart 没回话（引擎卡住）也不该把引擎拆掉 ——
        // 拆掉才是多引擎反复关 / 开时那次原生崩溃的源头。
        HideToPool();
        return 0;
      }
      break;
    default:
      break;
  }
  // Give Flutter (and its plugins) a chance to handle window messages, exactly
  // like FlutterWindow::MessageHandler does. Without this the plugin windows
  // never see keyboard / IME / drag-drop plumbing that the embedder expects to
  // receive through the top-level proc.
  //
  // CMD-130D：`WM_NCDESTROY` 一并排除。它在初始化时也会来（`Win32Window` 把
  // `hwnd` 清空的正是这一条），此时 controller 可能已经 reset，转发只会摸空指针。
  if (controller_ != nullptr && !tearing_down_ && message != WM_DESTROY &&
      message != WM_NCDESTROY) {
    std::optional<LRESULT> handled =
        controller_->HandleTopLevelWindowProc(hwnd, message, wparam, lparam);
    if (handled.has_value()) {
      return *handled;
    }
  }
  return Win32Window::MessageHandler(hwnd, message, wparam, lparam);
}

PluginWindowManager* PluginWindowManager::GetInstance() {
  static PluginWindowManager* instance = new PluginWindowManager();
  return instance;
}

void PluginWindowManager::SetHostChannel(
    flutter::MethodChannel<flutter::EncodableValue>* channel) {
  host_channel_ = channel;
}

void PluginWindowManager::SetMainWindow(HWND main_window) {
  main_window_ = main_window;
}

bool PluginWindowManager::Open(const std::string& id,
                               const std::string& title,
                               int width,
                               int height,
                               int min_width,
                               int min_height,
                               std::vector<std::string> attachments,
                               std::string query,
                               HWND anchor) {
  auto it = windows_.find(id);
  if (it != windows_.end() && it->second->GetHandle() != nullptr) {
    PluginWindow* existing = it->second.get();
    if (existing->IsClosing()) {
      // 用户刚点 X、Dart 正在卸载面板的当口又点了同一个插件：撤销那次关闭，
      // 把窗口原样还回来（否则这次 Open 会落在一个正在消失的窗口上）。
      existing->CancelPendingClose();
      return true;
    }
    if (existing->IsVisibleOpen()) {
      ::ShowWindow(existing->GetHandle(), SW_SHOWNORMAL);
      // 依附的预览窗不抢焦点：用户可能正在 AI 输入框里打字。
      if (anchor == nullptr) {
        ::SetForegroundWindow(existing->GetHandle());
      }
      // Bug 5：窗口已经开着，但这次的 payload 可能换了（多插件控制台从
      // 插件 A 切到插件 B）。不转发就等于「点了 B，看到 A」。
      existing->UpdateQuery(std::move(query));
      return true;
    }
    // 池子里藏着同一个插件的引擎：按**本次**请求的规格重新上线，不重建 engine。
    // 配额先查：隐藏窗口不占名额，但重新上线要占。
    const bool is_sandbox_hidden = id == "sandbox";
    if (!is_sandbox_hidden && PluginOpenCount() >= kMaxPluginWindows) {
      return false;
    }
    if (!existing->Reopen(id, title, width, height, min_width, min_height,
                          anchor, std::move(attachments), std::move(query))) {
      return false;
    }
    if (is_sandbox_hidden) {
      sandbox_anchor_ = anchor;
    }
    if (std::find(open_order_.begin(), open_order_.end(), id) ==
        open_order_.end()) {
      open_order_.push_back(id);
    }
    return true;
  }
  // The sandbox preview does not consume the "at most two plugin windows" quota.
  const bool is_sandbox = id == "sandbox";
  if (!is_sandbox && PluginOpenCount() >= kMaxPluginWindows) {
    return false;
  }

  // ── 2+1 引擎池上限（2026-11-26 / CMD-024 P1-8）────────────────────
  // 以前每个插件 id 都留着自己的池化引擎，7 个插件 = 7 个常驻 FlutterEngine
  // （每个都带一个 Dart isolate + GPU surface），内存和消息队列都跟着涨。
  // 现在先找**已经藏在池子里**的非沙箱引擎，改派给本次请求的 id：worst case
  // 就是「2 个普通插件槽 + 1 个沙箱槽」三台引擎，与配额上限一致。
  if (!is_sandbox) {
    for (auto& entry : windows_) {
      if (entry.first == "sandbox" || entry.first == id) {
        continue;
      }
      PluginWindow* pooled = entry.second.get();
      if (pooled == nullptr || !pooled->IsPooledReusable()) {
        continue;
      }
      // 台账先按旧 id 清账（会顺带收掉依附在它身上的预览），再改身份。
      const std::string previous_id = entry.first;
      OnWindowHidden(previous_id, pooled->GetHandle());
      std::unique_ptr<PluginWindow> taken = std::move(entry.second);
      windows_.erase(previous_id);
      if (!taken->Reopen(id, title, width, height, min_width, min_height, anchor,
                         std::move(attachments), std::move(query))) {
        // 改派失败：引擎还在自己手里，放回旧 id 的槽位，冷启动兜底。
        windows_[previous_id] = std::move(taken);
        break;
      }
      windows_[id] = std::move(taken);
      if (std::find(open_order_.begin(), open_order_.end(), id) ==
          open_order_.end()) {
        open_order_.push_back(id);
      }
      return true;
    }
  }

  // Always build a fresh object: the previous one (if any) already tore its
  // engine down, and reusing it would keep stale specs.
  windows_[id] = std::make_unique<PluginWindow>(id, title, width, height,
                                                min_width, min_height,
                                                main_window_, anchor);
  PluginWindow* window = windows_[id].get();
  window->SetAttachments(std::move(attachments));
  window->SetQuery(std::move(query));
  if (!window->CreateHostWindow()) {
    windows_.erase(id);
    return false;
  }
  if (is_sandbox) {
    sandbox_anchor_ = anchor;
  }
  open_order_.push_back(id);
  return true;
}

void PluginWindowManager::Close(const std::string& id) {
  auto it = windows_.find(id);
  if (it == windows_.end()) {
    return;
  }
  // 池子里的窗口对 UI 已经是关闭状态：再走一遍关闭流程只会重复给 Dart 发
  // closeRequested / "closed"。
  if (!it->second->IsVisibleOpen()) {
    return;
  }
  it->second->CloseFromHost();
}

bool PluginWindowManager::IsOpen(const std::string& id) const {
  auto it = windows_.find(id);
  if (it == windows_.end()) {
    return false;
  }
  // 池子里的窗口“开着引擎但没开窗”，对 UI 一律算关闭。
  return it->second->IsVisibleOpen();
}

std::vector<std::string> PluginWindowManager::OpenIds() const {
  std::vector<std::string> ids;
  // Oldest first, so Dart can conveniently use front() as "the oldest one".
  for (const auto& id : open_order_) {
    auto it = windows_.find(id);
    if (it != windows_.end() && it->second->IsVisibleOpen()) {
      ids.push_back(id);
    }
  }
  // Guards against an id that exists but was never recorded in open_order_.
  if (ids.size() != windows_.size()) {
    for (const auto& entry : windows_) {
      if (!entry.second->IsVisibleOpen()) {
        continue;
      }
      if (std::find(ids.begin(), ids.end(), entry.first) == ids.end()) {
        ids.push_back(entry.first);
      }
    }
  }
  return ids;
}

int PluginWindowManager::OpenCount() const {
  int count = 0;
  for (const auto& entry : windows_) {
    if (entry.second->IsVisibleOpen()) {
      ++count;
    }
  }
  return count;
}

int PluginWindowManager::PluginOpenCount() const {
  int count = 0;
  for (const auto& entry : windows_) {
    if (entry.first == "sandbox") {
      continue;
    }
    if (entry.second->IsVisibleOpen()) {
      ++count;
    }
  }
  return count;
}

std::string PluginWindowManager::OldestOpenId() const {
  for (const auto& id : open_order_) {
    if (id == "sandbox") {
      continue;
    }
    auto it = windows_.find(id);
    if (it != windows_.end() && it->second->IsVisibleOpen()) {
      return id;
    }
  }
  return std::string();
}

void PluginWindowManager::CloseAll() {
  // 应用退出：这里才真正拆引擎。先清 open_order_，避免每个窗口的销毁回调
  // 反复改同一个 vector。
  //
  // 2026-11-26（CMD-024 P1-12）：主窗正在收尾，host channel 可能已经被摘成
  // nullptr，池化窗口也根本不是「用户看得见的窗口」：这两种情况都不该再往
  // Dart 回一条 "closed"（那是往正在拆的引擎 messenger 里写）。最后必须把
  // windows_ 清空，否则下次 Open 会拿到一个已经被拆掉的旧对象。
  std::vector<std::string> ids;
  std::vector<std::string> notify;
  ids.reserve(windows_.size());
  for (const auto& entry : windows_) {
    ids.push_back(entry.first);
    if (entry.second != nullptr && entry.second->IsVisibleOpen()) {
      notify.push_back(entry.first);
    }
  }
  open_order_.clear();
  for (const auto& id : ids) {
    auto it = windows_.find(id);
    if (it != windows_.end() && it->second != nullptr) {
      it->second->ForceDestroyForShutdown();
    }
  }
  windows_.clear();
  if (host_channel_ != nullptr) {
    for (const auto& id : notify) {
      host_channel_->InvokeMethod(
          "closed", std::make_unique<flutter::EncodableValue>(id));
    }
  }
}

void PluginWindowManager::OnWindowDestroyed(const std::string& id) {
  open_order_.erase(std::remove(open_order_.begin(), open_order_.end(), id),
                    open_order_.end());
  if (id == "sandbox") {
    // 预览关掉后 AI 窗恢复规格宽度（左缘不动），否则会一直停在 720 的窄档。
    HWND anchor = sandbox_anchor_;
    sandbox_anchor_ = nullptr;
    RestoreAnchorWidth(anchor);
  }
  if (id == "chat") {
    // AI 窗自己没了：清掉「回弹」用的旧矩形，避免下次开窗弹到旧位置。
    chat_restore_valid_ = false;
  }
}

void PluginWindowManager::OnWindowHidden(const std::string& id, HWND hwnd) {
  open_order_.erase(std::remove(open_order_.begin(), open_order_.end(), id),
                    open_order_.end());
  if (id == "sandbox") {
    // 预览窗藏起来 = 用户关掉了预览：AI 窗要回弹到打开预览前的宽度。
    // 锚点只认自己的 id 对得上的那个窗口（`sandbox_anchor_` 已经被别人接手时
    // 不能拿它去回弹）。
    HWND anchor = sandbox_anchor_;
    sandbox_anchor_ = nullptr;
    RestoreAnchorWidth(anchor);
  } else if (sandbox_anchor_ == hwnd) {
    // 藏着的是某个 AI 窗，而预览正依附在它身上：预览属于它的一部分，一起收。
    Close("sandbox");
  }
  if (id == "chat") {
    chat_restore_valid_ = false;
  }
  if (host_channel_ != nullptr) {
    host_channel_->InvokeMethod(
        "closed", std::make_unique<flutter::EncodableValue>(id));
  }
}

void PluginWindowManager::OnAnchorDestroyed(HWND anchor) {
  if (anchor == nullptr || sandbox_anchor_ == nullptr) {
    return;
  }
  if (sandbox_anchor_ == anchor && IsOpen("sandbox")) {
    Close("sandbox");
  }
}

void PluginWindowManager::SyncSandbox(HWND anchor) {
  if (anchor == nullptr || sandbox_anchor_ == nullptr) {
    return;
  }
  if (sandbox_anchor_ != anchor) {
    return;
  }
  auto it = windows_.find("sandbox");
  if (it == windows_.end() || it->second->GetHandle() == nullptr) {
    return;
  }
  it->second->SyncToAnchor();
}

std::string PluginWindowManager::IdOfHandle(HWND handle) const {
  if (handle == nullptr) {
    return std::string();
  }
  for (const auto& entry : windows_) {
    if (entry.second->GetHandle() == handle) {
      return entry.first;
    }
  }
  return std::string();
}

// 打开预览时的双窗布局：AI 窗收窄到 720×860（左缘不动 = 粘合线），预览窗
// 1440×860 贴在左侧；整块（预览 + AI）夹进工作区（最多占 92%），屏幕装不下时先砍预览宽度。
void PluginWindowManager::LayoutForPreview(HWND anchor) {
  if (anchor == nullptr || sandbox_anchor_ != anchor) {
    return;
  }
  // 只对 AI 助手窗做这个布局；主搜索窗 / 其它插件窗保持原样。
  if (IdOfHandle(anchor) != "chat") {
    return;
  }
  auto chat_it = windows_.find("chat");
  auto sandbox_it = windows_.find("sandbox");
  if (chat_it == windows_.end() || sandbox_it == windows_.end()) {
    return;
  }
  if (chat_it->second->GetHandle() == nullptr ||
      sandbox_it->second->GetHandle() == nullptr) {
    return;
  }

  const double scale = DpiScaleOf(anchor);
  const RECT work = WorkAreaOf(anchor);
  RECT self;
  ::GetWindowRect(anchor, &self);
  const int work_w = static_cast<int>(work.right - work.left);
  const int work_h = static_cast<int>(work.bottom - work.top);

  const int chat_w = ClampDimension(LogicalToPhysical(kChatDockedLogicalWidth, scale),
                                    work_w, kChatDockedLogicalWidth, scale);
  const int chat_h = ClampDimension(LogicalToPhysical(kDockedLogicalHeight, scale),
                                    work_h, 0, scale);
  // 整块（预览 + AI）同样不超过工作区的 92%。
  const int block_cap = std::min(
      std::max(static_cast<int>(std::lround(work_w * kWorkAreaFraction)), chat_w),
      work_w);
  int preview_w = std::min(LogicalToPhysical(kPreviewLogicalWidth, scale),
                           block_cap - chat_w);
  if (preview_w < 0) {
    preview_w = 0;
  }

  int top = static_cast<int>(self.top);
  top = std::max(top, static_cast<int>(work.top));
  if (top + chat_h > work.bottom) {
    top = std::max(static_cast<int>(work.top),
                   static_cast<int>(work.bottom) - chat_h);
  }

  int left = static_cast<int>(self.left) - preview_w;
  const int block = preview_w + chat_w;
  if (left < work.left) {
    left = static_cast<int>(work.left);
  }
  if (left + block > work.right) {
    left = std::max(static_cast<int>(work.left),
                    static_cast<int>(work.right) - block);
  }
  const int axis = left + preview_w;

  // 记下 AI 窗原来的矩形：预览关掉时「回弹」回这里（大小 + 位置都复原）。
  if (!chat_restore_valid_) {
    chat_restore_rect_ = self;
    chat_restore_valid_ = true;
  }

  // 先收 AI 窗（会触发 WM_SIZE → SyncSandbox 把预览贴到新位置），再钉一次。
  chat_it->second->SetBoundsPhysical(axis, top, chat_w, chat_h);
  sandbox_it->second->SetBoundsPhysical(left, top, preview_w, chat_h);
}

void PluginWindowManager::RestoreAnchorWidth(HWND anchor) {
  if (anchor == nullptr || ::IsWindow(anchor) == 0) {
    return;
  }
  if (IdOfHandle(anchor) != "chat") {
    return;
  }
  auto chat_it = windows_.find("chat");
  if (chat_it == windows_.end() || chat_it->second->GetHandle() == nullptr) {
    return;
  }

  const RECT work = WorkAreaOf(anchor);
  const int work_w = static_cast<int>(work.right - work.left);
  const int work_h = static_cast<int>(work.bottom - work.top);
  RECT self;
  ::GetWindowRect(anchor, &self);

  RECT target = self;
  if (chat_restore_valid_) {
    // 打开预览前的矩形：位置和宽度一起回去（这才是用户说的「回弹」）。
    target = chat_restore_rect_;
    chat_restore_valid_ = false;
  } else {
    const double scale = DpiScaleOf(anchor);
    target.right = target.left + LogicalToPhysical(kChatSpecLogicalWidth, scale);
  }

  const double scale = DpiScaleOf(anchor);
  int width = ClampDimension(static_cast<int>(target.right - target.left),
                             work_w, 0, scale);
  int height = ClampDimension(static_cast<int>(target.bottom - target.top),
                              work_h, 0, scale);
  if (width <= 0) {
    width = work_w;
  }
  if (height <= 0) {
    height = static_cast<int>(self.bottom - self.top);
  }
  int left = static_cast<int>(target.left);
  int top = static_cast<int>(target.top);
  left = std::max(left, static_cast<int>(work.left));
  if (left + width > work.right) {
    left = std::max(static_cast<int>(work.left),
                    static_cast<int>(work.right) - width);
  }
  top = std::max(top, static_cast<int>(work.top));
  if (top + height > work.bottom) {
    top = std::max(static_cast<int>(work.top),
                   static_cast<int>(work.bottom) - height);
  }
  chat_it->second->SetBoundsPhysical(left, top, width, height);
}

// ── 应用预览（二档）：停靠 / 还回 ─────────────────────────────────

bool PluginWindowManager::DockApp(HWND host, const std::string& target,
                                  const RECT& screen_rect, std::string* error) {
  if (error != nullptr) {
    error->clear();
  }
  if (host == nullptr || ::IsWindow(host) == 0) {
    if (error != nullptr) {
      *error = "预览窗不可用";
    }
    return false;
  }
  HWND hwnd = FindWindowByExe(ExeBaseNameLower(target));
  if (hwnd == nullptr) {
    if (error != nullptr) {
      *error = "没有找到正在运行的应用窗口";
    }
    return false;
  }
  if (dock_.hwnd == hwnd && dock_.host == host) {
    SyncDock(host);
    return true;
  }
  UndockApp();

  dock_.hwnd = hwnd;
  dock_.host = host;
  dock_.target = target;
  ::GetWindowRect(hwnd, &dock_.original_rect);
  dock_.original_ex_style = ::GetWindowLongPtr(hwnd, GWL_EXSTYLE);
  dock_.original_owner = ::GetWindowLongPtr(hwnd, GWLP_HWNDPARENT);
  dock_.original_placement.length = sizeof(WINDOWPLACEMENT);
  dock_.placement_valid = ::GetWindowPlacement(hwnd, &dock_.original_placement) != 0;

  POINT origin = {0, 0};
  ::ClientToScreen(host, &origin);
  dock_.rel_rect.left = screen_rect.left - origin.x;
  dock_.rel_rect.top = screen_rect.top - origin.y;
  dock_.rel_rect.right = screen_rect.right - origin.x;
  dock_.rel_rect.bottom = screen_rect.bottom - origin.y;
  const int width = screen_rect.right - screen_rect.left;
  const int height = screen_rect.bottom - screen_rect.top;

  // 2026-11-26（CMD-024 / P1-13）：最小化的窗口不能被 SetWindowPos 直接搬
  // （它还在 minimized placement 里，搬到哪都看不见），先恢复再放。
  WINDOWPLACEMENT placement = {};
  placement.length = sizeof(WINDOWPLACEMENT);
  if (::GetWindowPlacement(hwnd, &placement) != 0 &&
      placement.showCmd == SW_SHOWMINIMIZED) {
    ::ShowWindow(hwnd, SW_RESTORE);
  }

  LONG_PTR style = dock_.original_ex_style;
  style = (style | WS_EX_TOOLWINDOW) & ~WS_EX_APPWINDOW;
  ::SetWindowLongPtr(hwnd, GWL_EXSTYLE, style);
  // owner = 预览窗：应用压在预览窗之上，预览窗最小化 / 关闭时一起走。
  ::SetWindowLongPtr(hwnd, GWLP_HWNDPARENT,
                     reinterpret_cast<LONG_PTR>(host));
  const BOOL placed =
      ::SetWindowPos(hwnd, HWND_TOP, screen_rect.left, screen_rect.top, width,
                     height,
                     SWP_SHOWWINDOW | SWP_FRAMECHANGED | SWP_NOACTIVATE);
  if (placed == FALSE) {
    // UIPI：对方进程以更高完整性级别运行时，我们连挪它的窗口都被拒绝。
    // 别把 mutation 留在半路，直接整体还回。
    const DWORD last_error = ::GetLastError();
    std::string message = "无法移动目标应用窗口";
    if (last_error == ERROR_ACCESS_DENIED) {
      message += "（权限不足：目标应用以管理员身份运行？）";
    }
    if (error != nullptr) {
      *error = message;
    }
    UndockApp();
    return false;
  }
  return true;
}

void PluginWindowManager::UndockApp(HWND host) {
  if (dock_.hwnd == nullptr) {
    return;
  }
  if (host != nullptr && dock_.host != host) {
    return;
  }
  HWND hwnd = dock_.hwnd;
  if (::IsWindow(hwnd) != 0) {
    ::SetWindowLongPtr(hwnd, GWL_EXSTYLE, dock_.original_ex_style);
    ::SetWindowLongPtr(hwnd, GWLP_HWNDPARENT, dock_.original_owner);
    BOOL restored = FALSE;
    if (dock_.placement_valid && dock_.original_rect.right > dock_.original_rect.left &&
        dock_.original_rect.bottom > dock_.original_rect.top) {
      // 还回原矩形；原状态是最大化 / 最小化时连摆放状态一起还回去。
      restored = ::SetWindowPos(
          hwnd, nullptr, dock_.original_rect.left, dock_.original_rect.top,
          dock_.original_rect.right - dock_.original_rect.left,
          dock_.original_rect.bottom - dock_.original_rect.top,
          SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
      if (restored == FALSE) {
        ::SetWindowPlacement(hwnd, &dock_.original_placement);
      }
    }
  }
  dock_ = DockedApp();
}

void PluginWindowManager::SyncDock(HWND host) {
  if (dock_.hwnd == nullptr || dock_.host == nullptr || dock_.host != host) {
    return;
  }
  if (::IsWindow(dock_.hwnd) == 0 || ::IsWindow(dock_.host) == 0) {
    dock_ = DockedApp();
    return;
  }
  if (::IsWindowVisible(dock_.host) == 0) {
    ::ShowWindow(dock_.hwnd, SW_HIDE);
    return;
  }
  POINT origin = {0, 0};
  ::ClientToScreen(dock_.host, &origin);
  const int width = dock_.rel_rect.right - dock_.rel_rect.left;
  const int height = dock_.rel_rect.bottom - dock_.rel_rect.top;
  if (width <= 0 || height <= 0) {
    return;
  }
  ::SetWindowPos(dock_.hwnd, HWND_TOP, origin.x + dock_.rel_rect.left,
                 origin.y + dock_.rel_rect.top, width, height,
                 SWP_NOACTIVATE | SWP_SHOWWINDOW);
}
