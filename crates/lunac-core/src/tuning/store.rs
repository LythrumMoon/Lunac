use super::*;

// ── 路径 ──────────────────────────────────────────────────────────────

pub(super) fn config_path(root: &Path) -> PathBuf {
    crate::paths::config_write_path(root, "tuning", "tuning.json")
}

pub(super) fn presets_dir(root: &Path) -> PathBuf {
    crate::paths::config_tuning_dir(root).join("presets")
}

pub(super) fn ab_slot_path(root: &Path, slot: &str) -> Option<PathBuf> {
    let s = slot.trim().to_ascii_lowercase();
    if s != "a" && s != "b" {
        return None;
    }
    Some(
        root.join("config")
            .join("tuning")
            .join(format!("ab-{s}.json")),
    )
}

// ── 共享状态（版本号 / 最近采样率 / 声道数）─────────────────────────

/// 播放源与命令之间唯一的共享点（v1 `TuningShared` 同形）。
pub struct TuningShared {
    /// 配置版本号：播放源每个样本原子读一次，变了才重建链（音频线程不许拿锁）。
    pub version: AtomicU64,
    pub(super) cfg: Mutex<TuningConfig>,
    /// 最近一次建链的采样率（Hz，0 = 还没放过东西）。
    pub last_rate: AtomicU32,
    /// 最近一次建链那条流的声道数（0 = 还不知道）。
    pub last_channels: AtomicU32,
    /// 最近一次刷新的电平快照（播放源每 `METER_FRAME_INTERVAL` 帧写一次）。
    meter: Mutex<tuning_engine::chain::MeterSnapshot>,
}

pub(super) static SHARED: OnceLock<(PathBuf, Arc<TuningShared>)> = OnceLock::new();

impl TuningShared {
    /// 当前配置的快照（拿锁 → clone → 立刻放开；不要在临界区里做别的事）。
    pub fn snapshot(&self) -> TuningConfig {
        match self.cfg.lock() {
            Ok(guard) => guard.clone(),
            Err(_) => TuningConfig::default(),
        }
    }

    /// 记下「这条流的采样率 / 声道数」（播放源在换链那一刻调）。
    pub fn note_stream(&self, rate_hz: u32, channels: u32) {
        self.last_rate.store(rate_hz, Ordering::Relaxed);
        self.last_channels.store(channels, Ordering::Relaxed);
    }

    /// 记下音频线程刚量到的电平（音频线程这里会短暂拿一次锁，但只在每 N 帧一次）。
    pub fn update_meter(&self, snap: tuning_engine::chain::MeterSnapshot) {
        if let Ok(mut guard) = self.meter.lock() {
            *guard = snap;
        }
    }

    /// 当前电平快照（还没放过东西时是全零）。
    pub fn meter_snapshot(&self) -> tuning_engine::chain::MeterSnapshot {
        match self.meter.lock() {
            Ok(guard) => *guard,
            Err(_) => tuning_engine::chain::MeterSnapshot::default(),
        }
    }
}

/// 裁掉**超出这条流的声道数**的通道段与声道复制（v1 `TuningConfig::for_channels`）。
///
/// 越界的段在运行期会被 `ChainRuntime::new` 报错 ⇒ 整条链（含全局 EQ）一起作废，
/// 听起来是「调音突然全没了」。这里按当前流裁一刀，配置本身不动。
pub fn for_channels(cfg: &TuningConfig, channels: usize) -> TuningConfig {
    let bad_cond: Vec<usize> = cfg
        .if_else
        .iter()
        .filter(|block| block.channel >= channels)
        .map(|block| block.channel)
        .collect();
    let bad_copy: Vec<(usize, usize)> = cfg
        .channel_copy
        .iter()
        .filter(|copy| copy.from >= channels || copy.to >= channels)
        .map(|copy| (copy.from, copy.to))
        .collect();
    if bad_cond.is_empty() && bad_copy.is_empty() {
        return cfg.clone();
    }
    eprintln!(
        "[lunac-tuning] 通道段 {bad_cond:?} / 声道复制 {bad_copy:?} 超出这条流的 {channels} 声道，本次渲染跳过它们"
    );
    let mut trimmed = cfg.clone();
    trimmed.if_else.retain(|block| block.channel < channels);
    trimmed
        .channel_copy
        .retain(|copy| copy.from < channels && copy.to < channels);
    trimmed
}

/// 播放源取进程内那份调音状态（含版本号 / 最近采样率）。
pub(crate) fn shared_handle(root: &Path) -> Arc<TuningShared> {
    shared(root)
}

/// 取进程内唯一的那份调音状态（首次访问读盘）。`root` 只在第一次生效。
pub(super) fn shared(root: &Path) -> Arc<TuningShared> {
    SHARED
        .get_or_init(|| {
            let cfg = load_config(root);
            // 启动首次加载调音配置即同步发布到原生 sAPO 共享内存。
            apo_shm::publish_to_apo_shm(root, &cfg);
            (
                root.to_path_buf(),
                Arc::new(TuningShared {
                    version: AtomicU64::new(1),
                    cfg: Mutex::new(cfg),
                    last_rate: AtomicU32::new(0),
                    last_channels: AtomicU32::new(0),
                    meter: Mutex::new(tuning_engine::chain::MeterSnapshot::default()),
                }),
            )
        })
        .1
        .clone()
}

/// 共享状态初始化时用的根目录（预设 / A-B 槽按它算路径）。
pub(super) fn shared_root(root: &Path) -> PathBuf {
    let _ = shared(root);
    SHARED.get().map(|(path, _)| path.clone()).unwrap_or_else(|| root.to_path_buf())
}

pub(super) fn load_config(root: &Path) -> TuningConfig {
    let Some(text) = crate::hot_config_cache::read_cached_string(&config_path(root)) else {
        return default_tuning_config();
    };
    let cfg: TuningConfig = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .unwrap_or_else(|_| default_tuning_config());
    migrate_tuning(cfg)
}

pub(super) fn save_config(root: &Path, cfg: &TuningConfig) -> Result<(), String> {
    let path = config_path(root);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("建 config 目录失败：{e}"))?;
    }
    let text = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    crate::hot_config_cache::write_cached_string(&path, &text)
        .map_err(|e| format!("写 {} 失败：{e}", path.display()))
}

pub(super) fn current(root: &Path) -> Result<TuningConfig, String> {
    let shared = shared(root);
    let cfg = shared.cfg.lock().map_err(|e| e.to_string())?.clone();
    Ok(cfg)
}

/// 「先校验、再落盘、最后改内存与版本号」的唯一落点（v1 `apply_tuning_config`）。
pub(super) fn apply(root: &Path, cfg: TuningConfig) -> Result<serde_json::Value, String> {
    save_config(root, &cfg)?;
    apo_shm::publish_to_apo_shm(root, &cfg);
    let shared = shared(root);
    {
        let mut guard = shared.cfg.lock().map_err(|e| e.to_string())?;
        *guard = cfg;
    }
    shared.version.fetch_add(1, Ordering::SeqCst);
    Ok(dto(root))
}
