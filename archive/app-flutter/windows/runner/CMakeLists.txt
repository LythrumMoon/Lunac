cmake_minimum_required(VERSION 3.14)
project(runner LANGUAGES CXX)

# Define the application target. To change its name, change BINARY_NAME in the
# top-level CMakeLists.txt, not the value here, or `flutter run` will no longer
# work.
#
# Any new source files that you add to the application should be added here.
add_executable(${BINARY_NAME} WIN32
  "attachment_window.cpp"
  "flutter_window.cpp"
  "main.cpp"
  "plugin_window.cpp"
  "utils.cpp"
  "win32_window.cpp"
  "${FLUTTER_MANAGED_DIR}/generated_plugin_registrant.cc"
  "Runner.rc"
  "runner.exe.manifest"
)

# Apply the standard set of build settings. This can be removed for applications
# that need different build settings.
apply_standard_settings(${BINARY_NAME})

# Add preprocessor definitions for the build version.
target_compile_definitions(${BINARY_NAME} PRIVATE "FLUTTER_VERSION=\"${FLUTTER_VERSION}\"")
target_compile_definitions(${BINARY_NAME} PRIVATE "FLUTTER_VERSION_MAJOR=${FLUTTER_VERSION_MAJOR}")
target_compile_definitions(${BINARY_NAME} PRIVATE "FLUTTER_VERSION_MINOR=${FLUTTER_VERSION_MINOR}")
target_compile_definitions(${BINARY_NAME} PRIVATE "FLUTTER_VERSION_PATCH=${FLUTTER_VERSION_PATCH}")
target_compile_definitions(${BINARY_NAME} PRIVATE "FLUTTER_VERSION_BUILD=${FLUTTER_VERSION_BUILD}")

# Disable Windows macros that collide with C++ standard library functions.
target_compile_definitions(${BINARY_NAME} PRIVATE "NOMINMAX")

# Add dependency libraries and include directories. Add any application-specific
# dependencies here.
target_link_libraries(${BINARY_NAME} PRIVATE flutter flutter_wrapper_app)
target_link_libraries(${BINARY_NAME} PRIVATE "dwmapi.lib")
target_include_directories(${BINARY_NAME} PRIVATE "${CMAKE_SOURCE_DIR}")

# Run the Flutter tool portions of the build. This must not be removed.
add_dependencies(${BINARY_NAME} flutter_assemble)

# ── Rust 侧薄层（M0）──────────────────────────────────────────────
# Debug 构建取 rust/target/debug，Release 构建取 rust/target/release（2026-11-19：
# 用户明确要求出 release 安装包，打包入口 scripts\build-release-v2.ps1）。
# 这里按 `$<CONFIG>` 传给 rust/build.ps1，避免「Release 的界面 + Debug 的 DLL」。
# rust/build.ps1 负责把仓库内的 mingw 工具链补进 PATH
# （rustc 的 dlltool 查找不走 .cargo/config.toml 的 [env]）。
set(LUNAC_RUST_DIR "${CMAKE_CURRENT_SOURCE_DIR}/../../rust")
set(LUNAC_CORE_DLL "$<IF:$<CONFIG:Debug>,${LUNAC_RUST_DIR}/target/debug/lunac_core.dll,${LUNAC_RUST_DIR}/target/release/lunac_core.dll>")
add_custom_target(lunac_core ALL
  COMMAND powershell -NoProfile -ExecutionPolicy Bypass -File "${LUNAC_RUST_DIR}/build.ps1" -Profile $<CONFIG>
  COMMENT "构建 lunac_core（Rust cdylib · $<CONFIG>）"
  VERBATIM)
add_dependencies(${BINARY_NAME} lunac_core)
add_custom_command(TARGET ${BINARY_NAME} POST_BUILD
  COMMAND ${CMAKE_COMMAND} -E copy_if_different
          "${LUNAC_CORE_DLL}" "$<TARGET_FILE_DIR:${BINARY_NAME}>/lunac_core.dll"
  COMMENT "拷贝 lunac_core.dll 到运行目录"
  VERBATIM)

# 桌宠引擎（CMD-052A）：**不再**随构建拷贝 Live2D 运行时。
#
# 以前这里把 `live2d-engine.js` + `live2dcubismcore.min.js` 拷进 `<exe>\plugins\pet\engine\`，
# 于是安装包里带了一份「谁都没装却已经存在」的桌宠引擎，市场里的 pet 包反而成了摆设。
# 现在引擎由市场包负责：`plugins/pet/engine/` 只在用户装完 pet 包之后才有文件，
# 没装就在桌宠面板上如实报「引擎文件缺失」。pet.rs 仍保留 `Modules\pet\engine\` 只读回退
# （v1 老装机残留），但构建期不再往任何位置写这两份文件。


# WebView2Loader.dll（2026-11-12 实机回归）：lunac_core.dll 对它有**硬导入**
# （webview2-com-sys 动态加载器）。缺这个文件时 Dart 侧 `DynamicLibrary.open` 会
# 以 ERROR_MOD_NOT_FOUND(126) 失败，界面只会显示 "rust bridge not loaded"。
# 源文件在 rust 的构建输出里（webview2-com-sys 的 out/x64），每次构建后拷到 exe 同级。
# 若日后移除 WebView2 桌宠，这段与 rust/Cargo.toml 的 webview2-com 一起删。
#
# 2026-11-26（P0-13 / P1-29）：
#   · cargo 的 build 目录跟着 profile 走 —— Debug 在 target/debug/build，Release（含
#     Flutter 的 Profile，rust/build.ps1 出的是 release）在 target/release/build。
#     写死 debug 会让 release 安装包悄悄缺 DLL。这里按 $<CONFIG> 选，与 :51 的
#     lunac_core.dll 同一条判据。
#   · 多个 webview2-com-sys-<hash> 目录可能同时存在（依赖版本变过），按 LastWriteTimeUtc
#     倒序取最新的那个，不靠名字撞运气。
#   · 找不到就 FATAL_ERROR：少这一份 DLL，Dart 侧 DynamicLibrary.open 会以 126 失败，
#     界面只剩 "rust bridge not loaded"，比构建期报错难查得多。
set(LUNAC_WEBVIEW2_BUILD_DIR "$<IF:$<CONFIG:Debug>,${LUNAC_RUST_DIR}/target/debug/build,${LUNAC_RUST_DIR}/target/release/build>")
add_custom_command(TARGET ${BINARY_NAME} POST_BUILD
  COMMAND powershell -NoProfile -ExecutionPolicy Bypass -Command
          "Get-ChildItem '${LUNAC_WEBVIEW2_BUILD_DIR}' -Directory -Filter 'webview2-com-sys-*' -ErrorAction SilentlyContinue | Sort-Object LastWriteTimeUtc -Descending | ForEach-Object { $p = Join-Path $_.FullName 'out/x64/WebView2Loader.dll'; if (Test-Path $p) { Copy-Item -LiteralPath $p -Destination '$<TARGET_FILE_DIR:${BINARY_NAME}>/WebView2Loader.dll' -Force; exit 0 } }; Write-Host 'WebView2Loader.dll not found under ${LUNAC_WEBVIEW2_BUILD_DIR}/webview2-com-sys-*'; exit 1"
  COMMENT "拷贝 WebView2Loader.dll（lunac_core 的硬依赖）"
  VERBATIM)
