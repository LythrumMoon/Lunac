//! 内置命令目录（`CATALOG`）与目录检索 + 拼音匹配。

/// ABI 版本：Dart 侧启动时校验，避免 DLL 与 Dart 代码错配时静默读错内存。
pub const ABI_VERSION: u32 = 2;

/// 单次搜索最多返回的条数（界面最多显示 5 行，其余在列表里滚动）。
pub const MAX_RESULTS: usize = 12;

/// 简要搜索里应用占的上限（空查询只取最近打开的 5 个，v1 `search_apps` 同口径）。
pub const MAX_APP_HITS: usize = 6;

/// 简要搜索里已安装插件占的上限（与 v1 的插件段同口径）。
pub const MAX_PLUGIN_HITS: usize = 6;

/// 简要搜索里应用候选的取数上限（CMD-056）：先取这么多条，按最近打开时间重排，
/// 再截到 [`MAX_APP_HITS`] —— 否则最近打开的应用在相关性排到第 7 位就被丢掉了。
pub const APP_RECENCY_CANDIDATES: usize = 24;

/// 一条内置命令 / 目录动作。
pub struct Entry {
    pub(super) id: &'static str,
    pub(super) title: &'static str,
    pub(super) subtitle: &'static str,
    pub(super) kind: &'static str,
    /// 额外可匹配的关键词（空格分隔），让中英文都能搜到同一条目。
    keywords: &'static str,
}

pub const CATALOG: &[Entry] = &[
    Entry {
        id: "web-home",
        title: "Web 搜索",
        subtitle: "在浏览器中打开搜索首页",
        kind: "web",
        keywords: "web google bing baidu search 搜索 网页 浏览器",
    },
    Entry {
        id: "ai",
        title: "AI 对话",
        subtitle: "与 Lunac 助手对话",
        kind: "command",
        keywords: "ai chat 对话 助手 assistant",
    },
    Entry {
        id: "settings",
        title: "设置",
        subtitle: "打开 Lunac 设置（M3 接入）",
        kind: "command",
        keywords: "settings 设置 配置 config",
    },
    Entry {
        id: "clipboard-history",
        title: "剪贴板历史",
        subtitle: "最近复制过的文本与文件",
        kind: "command",
        keywords: "clipboard history paste 剪贴板 剪切板 历史 粘贴 复制",
    },
    Entry {
        id: "memo",
        title: "备忘录",
        subtitle: "本地快速记录（可设检索标识）",
        kind: "command",
        keywords: "memo note notes 备忘 备忘录 笔记 记录",
    },
    Entry {
        id: "quick-launch",
        title: "快捷启动",
        subtitle: "打开自定义文件与程序",
        kind: "command",
        keywords: "launch open run start custom app file path 启动 打开 运行 自定义 快捷 启动器 快速启动 程序 文件 路径",
    },
    Entry {
        id: "translate",
        title: "翻译",
        subtitle: "翻译与查词",
        kind: "command",
        // 与 v1 `app/src/plugins/builtin/translate.ts:64-67` 的关键词一致。
        keywords: "translate translation dict dictionary meaning word 翻译 词典 字典 查词 释义 译文 中英",
    },
    Entry {
        id: "convert",
        title: "文件转换",
        subtitle: "图片 / 音频 / 视频 / PDF 格式转换",
        kind: "command",
        // 与 v1 `app/src/plugins/builtin/convert.ts:470` 的关键词一致。
        keywords: "convert conversion format transcode ffmpeg libreoffice pdf 转换 格式 转码 提取音频 图片转换 视频转换 音频转换",
    },
    Entry {
        id: "ocr",
        title: "OCR 文字识别",
        subtitle: "图片文字识别（PaddleOCR · 离线高精度）",
        kind: "command",
        // 与 v1 `app/src/plugins/builtin/ocr.ts:172-177` 的关键词一致。
        keywords: "ocr 识别 文字识别 图像识别 图片转文字 截图识别 图识字 文字提取",
    },
    Entry {
        id: "music",
        // 标题与 v1 插件清单 `app/plugin-dist/music/lunac-plugin.json` 的 `name` 一致。
        title: "音乐",
        // v1 的 Spotify 在线库在 v2 未接入；歌词已接在线（LRCLIB → 网易云兜底）。
        subtitle: "本地媒体库 · 在线歌词（LRCLIB / 网易云）",
        kind: "command",
        keywords: "music 音乐 歌词 lyrics lrc 本地 媒体库 歌曲 播放 spotify lrclib",
    },
    Entry {
        id: "tool-editor",
        title: "工具编辑器",
        subtitle: "管理 AI Agent 自定义工具（MCP 桥）",
        kind: "command",
        // 与 v1 `app/src/plugins/builtin/tool-editor.ts:264` 的关键词一致。
        keywords: "tool tools 工具 mcp agent skill 插件 扩展 工具编辑器 自定义工具",
    },
    Entry {
        id: "proxy",
        title: "代理",
        subtitle: "Windows 系统代理开关（本地服务 / 内核未接入）",
        kind: "command",
        // 与 v1 `app/src/plugins/builtin/proxy.ts:1000` 的关键词一致。
        keywords: "proxy 代理 系统代理 梯子 vpn socks5 http proxy 订阅 节点",
    },
    Entry {
        id: "pet",
        title: "桌宠",
        subtitle: "独立透明置顶的桌面形象窗（图片或 Live2D 模型）",
        kind: "command",
        // 与 v1 `<Modules>\pet\lunac-plugin.json` 的 keywords 一致。
        keywords: "pet 桌宠 宠物 桌面宠物 live2d 看板娘 吉祥物 desktop pet",
    },
    Entry {
        id: "open-exe-dir",
        title: "打开应用目录",
        subtitle: "Lunac 可执行文件所在目录",
        kind: "folder",
        keywords: "open folder exe dir 目录 应用 位置",
    },
    Entry {
        id: "open-downloads",
        title: "打开下载文件夹",
        subtitle: "用户下载目录",
        kind: "folder",
        keywords: "downloads 下载 目录 folder",
    },
    Entry {
        id: "quit",
        title: "退出 Lunac",
        subtitle: "关闭应用",
        kind: "command",
        keywords: "quit exit 退出 关闭 close",
    },
];

/// `app:` / `file:` 前缀里取出绝对路径；不是这两类结果时返回 None。
pub fn action_path(action: &str) -> Option<&str> {
    action
        .strip_prefix("app:")
        .or_else(|| action.strip_prefix("file:"))
}

/// 内置命令过滤：直接命中（标题 / 副标题 / 关键词）在前，拼音（全拼 / 首字母）
/// 命中排在其后；两组内部都保持 CATALOG 的原顺序。
///
/// 排序口径对齐 v1 `app/src/plugins/registry.ts` 的意图（`matchTarget` 里直接命中
/// 优先、拼音 token 是补充命中），但 v1 的插件表是逐插件算分排序，这里按用户要求
/// 「拼音命中不得打乱既有相关性顺序」收敛成两档，不引入新的相关性顺序。
pub fn search_entries(query: &str) -> Vec<&'static Entry> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return CATALOG.iter().collect();
    }
    let mut direct: Vec<&'static Entry> = Vec::new();
    let mut via_pinyin: Vec<&'static Entry> = Vec::new();
    for entry in CATALOG {
        if entry_direct_match(entry, &needle) {
            direct.push(entry);
        } else if entry_pinyin_match(entry, &needle) {
            via_pinyin.push(entry);
        }
    }
    direct.extend(via_pinyin);
    direct
}

pub fn entry_direct_match(entry: &Entry, needle: &str) -> bool {
    let haystacks = [
        entry.title.to_lowercase(),
        entry.subtitle.to_lowercase(),
        entry.keywords.to_lowercase(),
    ];
    if haystacks.iter().any(|text| text.contains(needle)) {
        return true;
    }
    // 英文模糊（用户 2026-11-22：所有插件 / 应用都要支持英文模糊）：
    // 按键序列命中，如 `stg` → Settings、`qdcx` 对 `quick...`。
    // 只对长度 ≥ 2 的 ASCII 查询启用，避免单字母把所有条目都捞出来。
    is_fuzzy_query(needle) && haystacks.iter().any(|text| subsequence_match(text, needle))
}

/// 英文子序列匹配：查询词的每个字符按顺序出现即可（不要求连续）。
pub fn subsequence_match(text: &str, needle: &str) -> bool {
    let mut chars = needle.chars().peekable();
    for ch in text.chars() {
        if chars.peek() == Some(&ch) {
            chars.next();
            if chars.peek().is_none() {
                return true;
            }
        }
    }
    chars.peek().is_none()
}

/// 是否值得走英文子序列匹配（太短的查询会把整张表捞出来）。
pub fn is_fuzzy_query(query: &str) -> bool {
    query.chars().count() >= 2 && query.chars().all(|ch| ch.is_ascii_alphanumeric())
}

/// 拼音 / 首字母命中：与 v1 `app/src/plugins/registry.ts` 的 `_pinyinTokens` 同口径
/// （对插件名 + 关键词生成全拼与首字母），这里对应标题 + 关键词；副标题是描述性文案，
/// 不参与拼音匹配（v1 对 description 只做包含 / 模糊，不做拼音）。
pub fn entry_pinyin_match(entry: &Entry, needle: &str) -> bool {
    pinyin_match(entry.title, needle) || pinyin_match(entry.keywords, needle)
}

/// 拼音命中：整串包含（全拼 / 首字母）+ **模糊**（逐音节前缀、允许跳音节）。
///
/// 模糊口径在共享 `lunac_indexer::pinyin::fuzzy_match`（2026-11-13 用户要求
/// 「拼音模糊搜索」）：`kjd` 也能命中「快捷启动」，`wxt` 命中「微信截图」。
pub fn pinyin_match(text: &str, needle: &str) -> bool {
    lunac_indexer::pinyin::tokens(text)
        .iter()
        .any(|token| token.contains(needle))
        || lunac_indexer::pinyin::fuzzy_match(text, needle)
}
