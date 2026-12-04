// 运行时冒烟开关（**编译期**常量，release 构建里是 false、整段代码会被摇树掉）。
//
// 为什么需要它：有些缺陷（关插件时引擎被销毁 / 播放器收尾）只能在**真实原生窗口**
// 里复现，单测跑不到。构建时加：
//   flutter build windows --debug \
//     --dart-define=LUNAC_SMOKE=true \
//     --dart-define=LUNAC_SMOKE_MUSIC=C:/temp/silent.wav
// 启动后会自动打开音乐插件、播放这个文件、几秒后走正常关窗协议；
// 进程存活 + 没有 `crash-*.log` 就是通过。详见 `docs/crash-logs.md`。
//
// 用户构建永远不会带这两个 define，因此不影响正式包。
const bool kSmokeMode = bool.fromEnvironment('LUNAC_SMOKE');

/// 冒烟用的音频文件（绝对路径；建议静音 WAV，避免测试时突然出声）。
const String kSmokeMusicFile = String.fromEnvironment('LUNAC_SMOKE_MUSIC');

/// 小窗冒烟：进入小窗后等多久再退出（0 = 不测小窗）。
const int kSmokeMiniSeconds = int.fromEnvironment('LUNAC_SMOKE_MINI_SECONDS');

/// 冒烟自动关窗秒数（默认 6；测原生 Alt+F4 路径时设大一点，由外部发 WM_CLOSE）。
const int kSmokeCloseSeconds = int.fromEnvironment(
  'LUNAC_SMOKE_CLOSE_SECONDS',
  defaultValue: 6,
);

/// 桌宠冒烟：用这张图片当形象（绝对路径；空 = 不测桌宠）。
const String kSmokePetImage = String.fromEnvironment('LUNAC_SMOKE_PET_IMAGE');

/// 桌宠冒烟：用这个 Live2D 模型当形象（优先于图片；空 = 不用模型）。
const String kSmokePetModel = String.fromEnvironment('LUNAC_SMOKE_PET_MODEL');

/// 桌宠冒烟：显示后多少秒自动退出（0 = 不自动退出，留给外部强杀 WebView2）。
const int kSmokePetQuitAfter = int.fromEnvironment(
  'LUNAC_SMOKE_PET_QUIT_AFTER',
  defaultValue: 0,
);

/// 桌宠冒烟是否直接打开站内控制台（false = 只看形象窗）。
const bool kSmokePetConsole = bool.fromEnvironment(
  'LUNAC_SMOKE_PET_CONSOLE',
  defaultValue: true,
);
