// 零空闲增量帧差分哨兵（Phase 8 · Wave P8-1 系统 A）。
//
// 这一层只做三件事，全部是**纯整数、零堆分配**的：
//
//   1. `downsample_luma_64x36`  把整屏 RGBA 压成 64×36 = 2304 字节（~2.3 KB）灰度指纹；
//   2. `diff_luma_frames`       两帧指纹相减 ⇒ 变化占比 + 脏区包围盒（ROI）；
//   3. `PerceptionGate`         事件驱动的抓帧门控：空闲 / 隐私窗口 / 无新事件 ⇒ 一帧都不抓。
//
// 为什么必须极省：这条链跑在「可能全天开着」的常驻路径上。空闲态 0% CPU / 0 帧抓取不是
// 优化项而是硬要求（docs/forbidden.md §禁用 4 的精神：不许常驻轮询空转）。所以门控放在
// **抓屏之前**：`ShouldCapture::Skip` 意味着连截屏 API 都不调用，更不会编码 PNG/JPEG，
// 更不会把图像发给模型。
//
// 隐私黑名单是**同一份判据的 Rust 侧实现**（Electron 侧有一份同口径的过滤）。改一处必须
// 回头改另一处（禁 62）。

/// 灰度指纹宽度（格数）。
pub const LUMA_WIDTH: usize = 64;
/// 灰度指纹高度（格数）。
pub const LUMA_HEIGHT: usize = 36;
/// 指纹总格数 = 2304（即 `&[u8; 2304]`）。
pub const LUMA_CELLS: usize = LUMA_WIDTH * LUMA_HEIGHT;

/// 默认空闲阈值：键鼠静默超过它就认定「屏幕不会变」，休眠不抓帧。
pub const DEFAULT_IDLE_THRESHOLD_MS: u64 = 8_000;
/// 默认最小抓帧间隔：两次抓帧之间的硬下限（限频，不做忙轮询）。
pub const DEFAULT_MIN_INTERVAL_MS: u64 = 250;

/// 归一化矩形（`0.0..=1.0`，左上角为原点）。
///
/// 架构解耦切片 D1：结构体本体搬到了 `lunac-pet`（桌宠主动事件也要用它，
/// 而桌宠 crate 不许反向依赖宿主），这里改成纯再导出。字段 / derive 逐字未变，
/// 所以 `lunac_core::screen_diff::NormalizedRect` 这个路径对外完全不变。
pub use lunac_pet::NormalizedRect;

/// 两帧灰度的差分结果。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameDiff {
    /// 超过阈值的格数。
    pub changed_cells: usize,
    /// 变化格数占全部 2304 格的比例（`0.0..=1.0`）。
    pub changed_ratio: f32,
    /// 脏区包围盒；`None` = 一格里都没变。
    pub dirty_roi: Option<NormalizedRect>,
    /// 全画面最大的单格灰度差（0..=255）。
    pub max_delta: u8,
}

impl FrameDiff {
    /// 画面是否达到「值得编码 + 值得发给模型」的变化量。
    ///
    /// 一格里都没变时**永远**是 `false`（哪怕阈值写成 0）：调用方据此直接返回，
    /// 后续不解码、不编码 PNG/JPEG、不入队、不上模型。
    pub fn exceeds(&self, ratio_threshold: f32) -> bool {
        self.changed_cells > 0 && self.changed_ratio > ratio_threshold
    }

    /// 脏区面积占比（`0.0..=1.0`）；无变化时为 0。给调用方算裁剪框面积用。
    pub fn dirty_area_ratio(&self) -> f32 {
        match self.dirty_roi {
            Some(roi) => roi.width * roi.height,
            None => 0.0,
        }
    }
}

/// 极速灰度下采样：整屏 RGBA → 64×36 灰度指纹。
///
/// 纯整数 BT.601 近似 `(77*r + 150*g + 29*b) >> 8`，每个格子取源区块的整数均值
/// （盒式滤波，不是抽点：抽点会漏掉细线告警弹窗）。零堆分配，输出全在调用方栈上。
///
/// 退化输入（`width`/`height` 为 0，或 `rgba` 不够 `width*height*4` 字节）返回全 0，
/// 绝不 panic —— 这个函数会被截屏失败后的路径调用。
pub fn downsample_luma_64x36(rgba: &[u8], width: u32, height: u32) -> [u8; LUMA_CELLS] {
    let mut out = [0u8; LUMA_CELLS];
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 {
        return out;
    }
    let Some(needed) = w.checked_mul(h).and_then(|n| n.checked_mul(4)) else {
        return out;
    };
    if rgba.len() < needed {
        return out;
    }
    for cy in 0..LUMA_HEIGHT {
        let y0 = cy * h / LUMA_HEIGHT;
        let y1 = (((cy + 1) * h / LUMA_HEIGHT).max(y0 + 1)).min(h);
        for cx in 0..LUMA_WIDTH {
            let x0 = cx * w / LUMA_WIDTH;
            let x1 = (((cx + 1) * w / LUMA_WIDTH).max(x0 + 1)).min(w);
            let mut sum: u32 = 0;
            let mut count: u32 = 0;
            for y in y0..y1 {
                let row = y * w * 4;
                for x in x0..x1 {
                    let p = row + x * 4;
                    let r = rgba[p] as u32;
                    let g = rgba[p + 1] as u32;
                    let b = rgba[p + 2] as u32;
                    sum += (77 * r + 150 * g + 29 * b) >> 8;
                    count += 1;
                }
            }
            if count > 0 {
                out[cy * LUMA_WIDTH + cx] = (sum / count) as u8;
            }
        }
    }
    out
}

/// 增量差分：两帧指纹逐格相减，产出变化占比与脏区包围盒。
///
/// `pixel_threshold` 是「单格灰度差超过多少才算变了」的硬阈值（取**严格大于**：
/// 传 0 表示任何差异都算变化）。它吸收编码噪声 / 抖动的亚像素抖动。
pub fn diff_luma_frames(
    prev: &[u8; LUMA_CELLS],
    next: &[u8; LUMA_CELLS],
    pixel_threshold: u8,
) -> FrameDiff {
    let mut changed_cells = 0usize;
    let mut max_delta = 0u8;
    let mut min_x = LUMA_WIDTH;
    let mut min_y = LUMA_HEIGHT;
    let mut max_x = 0usize;
    let mut max_y = 0usize;
    let threshold = pixel_threshold as i32;

    for cy in 0..LUMA_HEIGHT {
        for cx in 0..LUMA_WIDTH {
            let idx = cy * LUMA_WIDTH + cx;
            let delta = (prev[idx] as i32 - next[idx] as i32).abs();
            if delta > max_delta as i32 {
                max_delta = delta as u8;
            }
            if delta > threshold {
                changed_cells += 1;
                if cx < min_x {
                    min_x = cx;
                }
                if cy < min_y {
                    min_y = cy;
                }
                if cx > max_x {
                    max_x = cx;
                }
                if cy > max_y {
                    max_y = cy;
                }
            }
        }
    }

    let dirty_roi = if changed_cells == 0 {
        None
    } else {
        Some(NormalizedRect {
            x: min_x as f32 / LUMA_WIDTH as f32,
            y: min_y as f32 / LUMA_HEIGHT as f32,
            width: (max_x - min_x + 1) as f32 / LUMA_WIDTH as f32,
            height: (max_y - min_y + 1) as f32 / LUMA_HEIGHT as f32,
        })
    };

    FrameDiff {
        changed_cells,
        changed_ratio: changed_cells as f32 / LUMA_CELLS as f32,
        dirty_roi,
        max_delta,
    }
}

// ── 隐私窗口黑名单 ────────────────────────────────────────────────

/// 密码管理器关键词。
const PASSWORD_MANAGERS: [&str; 5] = ["1password", "keepass", "bitwarden", "enpass", "lastpass"];
/// 银行 / 支付关键词（中英各一组）。
const BANKING_KEYWORDS: [&str; 5] = ["alipay", "paypal", "网银", "支付", "付款"];
/// 密钥 / 凭据关键词。
const CREDENTIAL_KEYWORDS: [&str; 3] = ["id_rsa", "secret", "token"];

/// 命中隐私黑名单 ⇒ 返回拦截原因；`None` = 可以抓。
///
/// 判据看**进程名 + 窗口标题**，一处命中即整窗不抓 —— 抓了就是把这帧截图发给模型。
/// Electron 侧有同口径的一份实现，两份必须同时改。
///
/// 注意关键词都是小写：进程名与标题会先 `to_ascii_lowercase`，中文部分不受影响。
pub fn is_privacy_blocked_window(process_name: &str, title: &str) -> Option<&'static str> {
    let proc_lower = process_name.to_ascii_lowercase();
    let title_lower = title.to_ascii_lowercase();
    let haystacks: [&str; 2] = [proc_lower.as_str(), title_lower.as_str()];

    let matches_any = |keywords: &[&str]| -> bool {
        haystacks
            .iter()
            .any(|hay| keywords.iter().any(|kw| hay.contains(*kw)))
    };

    // 决策顺序固定（单测钉住了返回原因）：先密码管理器，再凭据文件，再银行/支付，再密钥。
    if matches_any(&PASSWORD_MANAGERS) {
        return Some("密码管理器");
    }
    if title_lower.contains(".env") {
        return Some("凭据文件（.env）");
    }
    if matches_any(&BANKING_KEYWORDS) {
        return Some("银行 / 支付");
    }
    if matches_any(&CREDENTIAL_KEYWORDS) {
        return Some("密钥 / 凭据");
    }
    None
}

// ── 事件驱动门控状态机 ────────────────────────────────────────────

/// 一次抓帧门控的结论。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShouldCapture {
    /// 允许抓这一帧（调用方抓完把灰度指纹喂给 `diff_luma_frames`）。
    Yes,
    /// 不许抓，附原因（不需要日志刷屏，调用方静默跳过）。
    Skip(&'static str),
}

/// 抓帧门控：把「要不要抓」的判据从「定时器到点了」改成「发生了事件」。
///
/// 状态只有四类输入：前台窗口、键鼠活动时间戳、活跃任务标志、隐私黑名单。
/// **空闲（键鼠静默超过阈值）时恒为 `Skip`**，因此空闲态 0 帧抓取、0% CPU ——
/// 没有任何定时器在跑，`should_capture` 只在被事件唤起时才被调用。
#[derive(Clone, Debug)]
pub struct PerceptionGate {
    /// 键鼠最后一次活动的时间戳（ms）。
    last_activity_ms: u64,
    /// 上一次真正抓帧的时间戳（ms）。
    last_capture_ms: u64,
    /// 是否已经抓过至少一帧（首帧必须在任务活跃时抓一次）。
    captured_once: bool,
    /// 自上次抓帧起是否有新事件（窗口切换 / 键鼠输入）。
    dirty: bool,
    /// 键鼠静默多久算空闲。
    idle_threshold_ms: u64,
    /// 两次抓帧的最小间隔。
    min_interval_ms: u64,
    /// 当前活跃任务是否要求画面感知。
    task_active: bool,
    /// 当前前台窗口的隐私拦截原因（`None` = 未被拦）。
    blocked: Option<&'static str>,
}

impl Default for PerceptionGate {
    fn default() -> Self {
        Self::new()
    }
}

impl PerceptionGate {
    /// 默认门控：空闲阈值 8s、最小间隔 250ms、任务未激活（不抓）。
    pub fn new() -> Self {
        Self {
            last_activity_ms: 0,
            last_capture_ms: 0,
            captured_once: false,
            dirty: false,
            idle_threshold_ms: DEFAULT_IDLE_THRESHOLD_MS,
            min_interval_ms: DEFAULT_MIN_INTERVAL_MS,
            task_active: false,
            blocked: None,
        }
    }

    /// 改空闲阈值（测试 / 设置项用）。
    pub fn set_idle_threshold_ms(&mut self, ms: u64) {
        self.idle_threshold_ms = ms;
    }

    /// 改最小抓帧间隔（测试 / 设置项用）。
    pub fn set_min_interval_ms(&mut self, ms: u64) {
        self.min_interval_ms = ms;
    }

    /// 键鼠有任何输入 ⇒ 刷新活动时间戳并标脏（屏幕大概率要变了）。
    pub fn on_input_activity(&mut self, now_ms: u64) {
        self.last_activity_ms = now_ms;
        self.dirty = true;
    }

    /// 前台窗口切换事件。命中隐私黑名单时**同时**清掉脏标记：
    /// 那个窗口里的任何变化都不该触发抓帧。
    pub fn on_foreground_window(&mut self, process_name: &str, title: &str, now_ms: u64) {
        self.blocked = is_privacy_blocked_window(process_name, title);
        if self.blocked.is_some() {
            self.dirty = false;
            return;
        }
        self.last_activity_ms = now_ms;
        self.dirty = true;
    }

    /// 活跃任务状态（agent 是否正在执行需要画面感知的任务）。
    pub fn set_task_active(&mut self, active: bool) {
        self.task_active = active;
        if active {
            // 任务刚起来：立刻值得抓一帧，哪怕键鼠一点没动。
            self.dirty = true;
        }
    }

    /// 当前是否被隐私黑名单拦着。
    pub fn blocked_reason(&self) -> Option<&'static str> {
        self.blocked
    }

    /// 门控决策。返回 `Yes` 会**就地记账**（记下这次抓帧时间、清脏标记），
    /// 调用方不需要自己维护这两个时间戳。
    pub fn should_capture(&mut self, now_ms: u64) -> ShouldCapture {
        if let Some(reason) = self.blocked {
            return ShouldCapture::Skip(reason);
        }
        if !self.task_active {
            return ShouldCapture::Skip("任务未活跃");
        }
        // 空闲：键鼠静默超过阈值 ⇒ 屏幕不会自己变，抓了也是白抓。
        if now_ms.saturating_sub(self.last_activity_ms) > self.idle_threshold_ms {
            return ShouldCapture::Skip("键鼠空闲");
        }
        if self.captured_once && !self.dirty {
            return ShouldCapture::Skip("无新事件");
        }
        if self.captured_once
            && now_ms.saturating_sub(self.last_capture_ms) < self.min_interval_ms
        {
            return ShouldCapture::Skip("限频");
        }
        self.last_capture_ms = now_ms;
        self.captured_once = true;
        self.dirty = false;
        ShouldCapture::Yes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_rgba(width: u32, height: u32, rgb: [u8; 3]) -> Vec<u8> {
        let mut buf = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..width * height {
            buf.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
        buf
    }

    #[test]
    fn downsample_of_a_solid_frame_is_flat_luma() {
        let white = downsample_luma_64x36(&solid_rgba(128, 72, [255, 255, 255]), 128, 72);
        assert!(white.iter().all(|&v| v == 255), "白帧应全为 255");
        let black = downsample_luma_64x36(&solid_rgba(128, 72, [0, 0, 0]), 128, 72);
        assert!(black.iter().all(|&v| v == 0), "黑帧应全为 0");

        // 同帧自比必须 0 变化。
        let diff = diff_luma_frames(&white, &white, 0);
        assert_eq!(diff.changed_cells, 0);
        assert_eq!(diff.changed_ratio, 0.0);
        assert!(diff.dirty_roi.is_none());
        assert_eq!(diff.max_delta, 0);
        assert!(!diff.exceeds(0.0), "一模一样的帧绝不能触发编码");
    }

    #[test]
    fn downsample_uses_bt601_integer_weights() {
        let red = downsample_luma_64x36(&solid_rgba(64, 36, [255, 0, 0]), 64, 36);
        let green = downsample_luma_64x36(&solid_rgba(64, 36, [0, 255, 0]), 64, 36);
        let blue = downsample_luma_64x36(&solid_rgba(64, 36, [0, 0, 255]), 64, 36);
        // 77 / 150 / 29 四舍五入到整数：三个通道亮度权重必须严格递增 G > R > B。
        assert_eq!(red[0], 76);
        assert_eq!(green[0], 149);
        assert_eq!(blue[0], 28);
        assert!(green[0] > red[0] && red[0] > blue[0]);
    }

    #[test]
    fn downsample_degrades_safely_on_broken_input() {
        // 0 尺寸 / 缓冲区不够：全 0，不许 panic（截屏失败后这条路径会被调到）。
        assert_eq!(downsample_luma_64x36(&[], 0, 0), [0u8; LUMA_CELLS]);
        assert_eq!(downsample_luma_64x36(&[1, 2, 3], 10, 10), [0u8; LUMA_CELLS]);
        // 比 64×36 还小的源图也要能算（每格至少取一个像素）。
        let tiny = downsample_luma_64x36(&solid_rgba(1, 1, [255, 255, 255]), 1, 1);
        assert!(tiny.iter().all(|&v| v == 255), "1×1 源图应铺满整格");
    }

    #[test]
    fn localized_change_reports_a_tight_dirty_roi() {
        let base = [40u8; LUMA_CELLS];
        let mut next = base;
        // 只改左上角 16×9 格（= 1/4 宽、1/4 高 ⇒ 9/144 = 6.25% 面积）。
        for cy in 0..9 {
            for cx in 0..16 {
                next[cy * LUMA_WIDTH + cx] = 200;
            }
        }
        let diff = diff_luma_frames(&base, &next, 8);
        assert_eq!(diff.changed_cells, 16 * 9);
        assert!((diff.changed_ratio - (144.0 / 2304.0)).abs() < 1e-6);
        let roi = diff.dirty_roi.expect("有变化就必须有脏区");
        assert_eq!(roi.x, 0.0);
        assert_eq!(roi.y, 0.0);
        assert!((roi.width - 0.25).abs() < 1e-6, "脏区宽度应恰为 1/4");
        assert!((roi.height - 0.25).abs() < 1e-6, "脏区高度应恰为 1/4");
        assert_eq!(diff.max_delta, 160);
        assert!(diff.exceeds(0.01), "6.25% 的变化应越过 1% 阈值");
        assert!(!diff.exceeds(0.1), "6.25% 的变化不该越过 10% 阈值");
    }

    #[test]
    fn pixel_threshold_absorbs_subpixel_noise() {
        let base = [100u8; LUMA_CELLS];
        let next = [103u8; LUMA_CELLS];
        assert_eq!(diff_luma_frames(&base, &next, 4).changed_cells, 0);
        assert_eq!(diff_luma_frames(&base, &next, 2).changed_cells, LUMA_CELLS);
        let noisy = diff_luma_frames(&base, &next, 4);
        assert!(noisy.dirty_roi.is_none());
        assert!(!noisy.exceeds(0.0), "噪声不该触发编码与上模型");
    }

    #[test]
    fn privacy_blocklist_catches_the_named_categories() {
        // 密码管理器（进程名 / 标题，大小写不敏感都算）。
        assert_eq!(
            is_privacy_blocked_window("1Password.exe", "Personal Vault"),
            Some("密码管理器")
        );
        assert_eq!(is_privacy_blocked_window("KeePassXC", ""), Some("密码管理器"));
        assert!(is_privacy_blocked_window("chrome.exe", "Bitwarden Web Vault").is_some());
        assert!(is_privacy_blocked_window("enpass.exe", "").is_some());
        assert!(is_privacy_blocked_window("firefox.exe", "LastPass - Vault").is_some());

        // 凭据文件。
        assert_eq!(
            is_privacy_blocked_window("notepad.exe", "config/.env — 记事本"),
            Some("凭据文件（.env）")
        );

        // 银行 / 支付。
        assert!(is_privacy_blocked_window("chrome.exe", "Alipay 账单").is_some());
        assert!(is_privacy_blocked_window("msedge.exe", "PayPal: 摘要").is_some());
        assert!(is_privacy_blocked_window("chrome.exe", "工商银行 网银登录").is_some());
        assert!(is_privacy_blocked_window("alipay.exe", "收银台").is_some());
        assert!(is_privacy_blocked_window("wechat.exe", "微信支付").is_some());

        // 密钥 / 凭据。
        assert!(is_privacy_blocked_window("vscode.exe", "id_rsa — 已打开").is_some());
        assert!(is_privacy_blocked_window("cmd.exe", "secret keys").is_some());
        assert!(is_privacy_blocked_window("code.exe", "TOKEN 生成").is_some());

        // 普通窗口必须放行：黑名单宁可窄，不许把整个桌面都拦掉。
        assert_eq!(is_privacy_blocked_window("chrome.exe", "Rust 文档"), None);
        assert_eq!(is_privacy_blocked_window("explorer.exe", "下载"), None);
        assert_eq!(is_privacy_blocked_window("", ""), None);
    }

    #[test]
    fn gate_starts_closed_until_a_task_is_active() {
        let mut gate = PerceptionGate::new();
        assert_eq!(gate.should_capture(1_000), ShouldCapture::Skip("任务未活跃"));
        gate.set_task_active(true);
        gate.on_input_activity(1_000);
        assert_eq!(gate.should_capture(1_000), ShouldCapture::Yes);
        // 刚抓过且没有任何新事件 ⇒ 不抓（事件驱动，不是定时器）。
        assert_eq!(gate.should_capture(2_000), ShouldCapture::Skip("无新事件"));
    }

    #[test]
    fn gate_sleeps_when_the_user_is_idle() {
        let mut gate = PerceptionGate::new();
        gate.set_idle_threshold_ms(5_000);
        gate.set_task_active(true);
        gate.on_input_activity(1_000);
        assert_eq!(gate.should_capture(1_000), ShouldCapture::Yes);

        // 键鼠静默 6 秒：连「有事件」都不看了，直接休眠 —— 0 帧抓取、0% CPU。
        gate.on_foreground_window("explorer.exe", "下载", 1_000);
        for tick in [0usize, 1_000, 2_000, 3_000] {
            let now = 7_000 + tick as u64;
            assert_eq!(gate.should_capture(now), ShouldCapture::Skip("键鼠空闲"), "tick {now}");
        }
        // 一有输入就立刻醒来。
        gate.on_input_activity(20_000);
        assert_eq!(gate.should_capture(20_000), ShouldCapture::Yes);
    }

    #[test]
    fn gate_rate_limits_and_wakes_on_foreground_change() {
        let mut gate = PerceptionGate::new();
        gate.set_min_interval_ms(250);
        gate.set_task_active(true);
        gate.on_input_activity(1_000);
        assert_eq!(gate.should_capture(1_000), ShouldCapture::Yes);

        // 连续输入：250ms 内的抓帧被限频挡住。
        gate.on_input_activity(1_100);
        assert_eq!(gate.should_capture(1_100), ShouldCapture::Skip("限频"));
        gate.on_input_activity(1_300);
        assert_eq!(gate.should_capture(1_300), ShouldCapture::Yes);

        // 窗口切换同样是一次新事件。
        gate.on_foreground_window("code.exe", "main.rs — Visual Studio Code", 1_600);
        assert_eq!(gate.should_capture(1_600), ShouldCapture::Yes);
    }

    #[test]
    fn gate_blocks_privacy_windows_before_any_capture() {
        let mut gate = PerceptionGate::new();
        gate.set_task_active(true);
        gate.on_input_activity(1_000);
        gate.on_foreground_window("KeePassXC.exe", "密码库", 1_000);
        assert_eq!(gate.blocked_reason(), Some("密码管理器"));
        assert_eq!(gate.should_capture(1_000), ShouldCapture::Skip("密码管理器"));
        // 键鼠再活跃也不放行：那一帧截图等于把密码库发给模型。
        gate.on_input_activity(1_500);
        assert_eq!(gate.should_capture(1_500), ShouldCapture::Skip("密码管理器"));

        // 切回普通窗口后恢复。
        gate.on_foreground_window("chrome.exe", "Rust 文档", 3_000);
        assert_eq!(gate.blocked_reason(), None);
        assert_eq!(gate.should_capture(3_000), ShouldCapture::Yes);
    }

    #[test]
    fn gate_drives_the_diff_only_when_a_capture_is_allowed() {
        // 端到端：门控放行 ⇒ 抓两帧 ⇒ 只有真变了才 exceeds。
        let mut gate = PerceptionGate::new();
        gate.set_task_active(true);
        gate.on_input_activity(0);
        assert_eq!(gate.should_capture(0), ShouldCapture::Yes);
        let frame_a = [10u8; LUMA_CELLS];
        let frame_b = [10u8; LUMA_CELLS];
        assert!(!diff_luma_frames(&frame_a, &frame_b, 8).exceeds(0.02));

        gate.on_input_activity(500);
        assert_eq!(gate.should_capture(500), ShouldCapture::Yes);
        let mut frame_c = frame_a;
        for cy in 0..LUMA_HEIGHT {
            for cx in 0..LUMA_WIDTH {
                frame_c[cy * LUMA_WIDTH + cx] = 250;
            }
        }
        let diff = diff_luma_frames(&frame_a, &frame_c, 8);
        assert!(diff.exceeds(0.02), "整屏翻转必须被差分抓住");
        assert_eq!(diff.changed_cells, LUMA_CELLS);
    }
}
