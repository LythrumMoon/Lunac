//! 对话历史（v2 自管）：`<exe 根>/state/chat.db`。
//!
//! 2026-11-21 起从「整份 JSON 重写」改为 SQLite：upsert 只写一条会话，历史列表不再
//! 每次保存都把 100 条会话完整序列化一遍。会话形状与 v1 `ChatSession` 同名同义
//! （`id / title / createdAt / updatedAt / messages[{role,content}]`），并原样透传
//! `steps`（过程快照：思考块 / 工具卡 / 已修改的文件，见 `ChatModel.stepsJson`）。
//!
//! 纪律：
//!   · 一次 upsert 一条会话（按 `id` 覆盖），按 `updatedAt` 降序，最多保留 100 条；
//!   · 单条消息截断到 20000 字、每会话最多 200 条（防无界增长）；
//!   · 压缩快照（`compaction` 对象 + `kind:"compaction"` 的 steps）**永不裁剪**（CMD-045）；
//!   · SQLite 开 WAL；旧 `chat-history.v2.json` 只在首次升级时导入一次。

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use rusqlite::{params, Connection, OptionalExtension};

/// 最多保留的会话数。
const MAX_SESSIONS: usize = 100;
/// 每个会话最多保留的消息数（超出丢最旧的）。
const MAX_MESSAGES_PER_SESSION: usize = 200;
/// 单条消息最多保留的字符数。
const MAX_MESSAGE_CHARS: usize = 20_000;

/// 一条 `kind:"compaction"` 的 step 最多保留的字符数（整份 JSON，含五段摘要 + 结论）。
///
/// 比普通消息宽得多：压缩卡片的正文就是「被丢掉那段的全部记忆」，截断它等于把摘要撕掉一半，
/// 恢复会话时卡片还在、内容变残 —— 那比没有卡片更误导。它本身有上限（一次摘要 ~1k token），
/// 这里只防一条恶意 / 异常的巨型 payload。
const MAX_COMPACTION_STEP_CHARS: usize = 200_000;

/// 每个会话最多保留的过程快照条数（超出按「保留压缩步骤 + 最近的普通步骤」裁剪）。
///
/// 原来是**无上限**的：长会话的 steps 会一路涨（每条思考 / 工具卡都进一条），
/// 数据库与恢复时的解析时间都跟着线性涨。2000 条足够覆盖几十轮的长会话。
const MAX_STEPS_PER_SESSION: usize = 2_000;

/// 历史数据库路径（CMD-091：`<exe 根>/state/chat.db`）。
pub fn db_path(root: &Path) -> PathBuf {
    crate::paths::ai_history_dir(root).join("chat.db")
}

/// 旧版 JSON 路径（只用于一次性迁移）。
pub fn history_path(root: &Path) -> PathBuf {
    crate::paths::ai_history_dir(root).join("chat-history.v2.json")
}

/// 串行化「读一份 payload → 原地改 → 写回」的整个循环。
///
/// 同一行有两个写入方：daemon（收到提问时追加 user 轮、随 agent 生命周期改 status）
/// 和渲染进程（一轮结束时 POST 整份 `turns` / `messages`）。两边都是 load→改→upsert，
/// 第二个写入者会拿**自己读到的旧快照**把第一个写入者的字段整份盖回去 ——
/// 用户看到的现象就是「重启后最新那条对话只剩提问，回答没了」。
/// 进程内互斥 + 库内写事务（`update`）两层，才能让后写者基于前者的结果继续改。
pub fn write_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn open(root: &Path) -> Result<Connection, String> {
    match open_once(root) {
        Ok(conn) => Ok(conn),
        Err(reason) => rebuild_corrupt(root, &reason),
    }
}

/// 按 `root` 缓存的常驻连接（Batch 2 · 需求 4）。
///
/// 旧实现每次 `upsert` / `touch_status` / `session_json` 都 `Connection::open` 一次：
/// 一轮对话里 daemon 与渲染进程各写好几遍，等于反复开关 SQLite 文件句柄（还要重跑
/// PRAGMA + 建表 + 迁移检查）。现在按数据根复用一条连接，锁内串行执行（SQLite 单写者，
/// 本来也要串行）。
///
/// 用 `HashMap<PathBuf, &'static Mutex<Connection>>` 而不是 `OnceLock` 单例：同一个进程里
/// 可能有两个数据根（测试、`--data-dir` 预览、迁移脚本），只按单例会把 A 根的写入落到 B 根。
/// 每个根只 leak 一个 `Mutex<Connection>`（进程内根数量是个位数，量级可忽略）。
type ConnectionPool = Mutex<std::collections::HashMap<PathBuf, &'static Mutex<Connection>>>;

fn connection_pool() -> &'static ConnectionPool {
    static POOL: OnceLock<ConnectionPool> = OnceLock::new();
    POOL.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// Batch P1：空闲时释放 SQLite 页缓存（`PRAGMA shrink_memory`）。
///
/// 对进程内已打开的每条常驻连接都执行一次；没有打开的连接时是空操作。
pub fn shrink_memory() -> usize {
    let slots: Vec<&'static Mutex<Connection>> = match connection_pool().lock() {
        Ok(guard) => guard.values().copied().collect(),
        Err(poisoned) => poisoned.into_inner().values().copied().collect(),
    };
    let mut shrunk = 0usize;
    for slot in slots {
        let conn = match slot.lock() {
            Ok(conn) => conn,
            Err(poisoned) => poisoned.into_inner(),
        };
        if conn.execute_batch("PRAGMA shrink_memory;").is_ok() {
            shrunk += 1;
        }
    }
    shrunk
}

fn pooled_connection(root: &Path) -> Result<std::sync::MutexGuard<'static, Connection>, String> {
    let pool = connection_pool();
    let slot = {
        let mut guard = pool.lock().map_err(|_| "历史连接池被中毒".to_string())?;
        match guard.get(root) {
            Some(slot) => *slot,
            None => {
                // `open` 内部会处理「库损坏 ⇒ 备份重建」。
                let conn = open(root)?;
                let leaked: &'static Mutex<Connection> = Box::leak(Box::new(Mutex::new(conn)));
                guard.insert(root.to_path_buf(), leaked);
                leaked
            }
        }
    };
    slot.lock().map_err(|_| "历史连接锁被中毒".to_string())
}

fn open_once(root: &Path) -> Result<Connection, String> {
    let path = db_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建历史目录失败（{}）: {e}", parent.display()))?;
    }
    let conn = Connection::open(&path).map_err(|e| format!("打开历史数据库失败: {e}"))?;
    // 2.3-A：两个并行 slot（chat0 / chat1）会同时对同一个 chat.db 收尾写状态。
    // 没有足够长的 busy_timeout 时，后写的一方会直接拿 SQLITE_BUSY 失败 ⇒ 状态停在
    // running，前端一刷新就报「请求未完成」。WAL（读写不互斥）+ 5s 等待给足重试窗口。
    //
    // Batch 2：`auto_vacuum = INCREMENTAL` 必须在**首次建库之前**就对每个连接声明，
    // 才能让删除会话后的 `PRAGMA incremental_vacuum(64)` 温和回收空间（而不是整库 VACUUM）。
    // 已有库上这个 PRAGMA 只在下一次 `VACUUM` 时才真正生效，不改行为。
    let _ = conn.execute_batch(
        "PRAGMA auto_vacuum=INCREMENTAL;
         PRAGMA journal_mode=WAL;
         PRAGMA synchronous=NORMAL;
         PRAGMA busy_timeout=5000;
         PRAGMA cache_size=-2000;",
    );
    let _ = conn.busy_timeout(std::time::Duration::from_millis(5000));
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS sessions (
            id             TEXT PRIMARY KEY,
            title          TEXT NOT NULL DEFAULT '',
            created_at     INTEGER NOT NULL DEFAULT 0,
            updated_at     INTEGER NOT NULL DEFAULT 0,
            payload        TEXT NOT NULL,
            message_count  INTEGER NOT NULL DEFAULT 0,
            workspace      TEXT NOT NULL DEFAULT '',
            status         TEXT NOT NULL DEFAULT 'idle',
            modified_files TEXT NOT NULL DEFAULT '[]'
        );
        CREATE INDEX IF NOT EXISTS sessions_updated ON sessions(updated_at DESC);
        CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
        "#,
    )
    .map_err(|e| format!("初始化历史数据库失败: {e}"))?;
    ensure_meta_columns(&conn)?;
    backfill_meta_columns_once(&conn)?;
    import_legacy_once(&conn, root)?;
    Ok(conn)
}

/// 老库升级：`sessions` 表补上 4 个独立元数据列（Batch 2 · 需求 4）。
///
/// `CREATE TABLE IF NOT EXISTS` 对**已存在**的表什么都不做，所以必须逐列
/// `ALTER TABLE ... ADD COLUMN`；列已存在时 SQLite 会报错，这里按列静默跳过。
fn ensure_meta_columns(conn: &Connection) -> Result<(), String> {
    let existing: std::collections::HashSet<String> = {
        let Ok(mut stmt) = conn.prepare("PRAGMA table_info(sessions)") else {
            return Ok(());
        };
        let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(1)) else {
            return Ok(());
        };
        rows.flatten().collect()
    };
    for (column, decl) in [
        ("message_count", "INTEGER NOT NULL DEFAULT 0"),
        ("workspace", "TEXT NOT NULL DEFAULT ''"),
        ("status", "TEXT NOT NULL DEFAULT 'idle'"),
        ("modified_files", "TEXT NOT NULL DEFAULT '[]'"),
    ] {
        if existing.contains(column) {
            continue;
        }
        let sql = format!("ALTER TABLE sessions ADD COLUMN {column} {decl}");
        if let Err(error) = conn.execute_batch(&sql) {
            // 并发两个进程同时升级时可能撞列已存在：只记日志，不挡启动。
            eprintln!("[lunac-history] 迁移列 {column} 跳过: {error}");
        }
    }
    Ok(())
}

/// 一次性回填：把老行里只存在于 `payload` 的 4 个字段搬进独立列。
///
/// 用 `meta` 表记标记（`meta_columns_backfilled`），只跑一次 —— 否则每次开库都要
/// 全表 `json_extract` 扫描，正好和本需求的优化目标相反。
fn backfill_meta_columns_once(conn: &Connection) -> Result<(), String> {
    let done: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM meta WHERE key = 'meta_columns_backfilled'",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);
    if done > 0 {
        return Ok(());
    }
    // 只回填「独立列还是默认值」的老行，避免把 `upsert` 刚写进去的准确值覆盖成旧 payload。
    // `json_valid(payload)` 守卫：单行脏 JSON 不能让 migration 整批失败（那会被误判为库损坏
    // 而触发备份重建）；脏行回落到默认值，列表照常可用。
    conn.execute_batch(
        r#"
        UPDATE sessions SET
            message_count = CASE
                WHEN json_valid(payload) THEN CASE
                    WHEN json_type(payload, '$.messages') = 'array'
                    THEN json_array_length(payload, '$.messages')
                    ELSE 0
                END
                ELSE 0
            END,
            workspace = CASE
                WHEN json_valid(payload) THEN CASE json_type(payload, '$.workspace')
                    WHEN 'text' THEN CAST(json_extract(payload, '$.workspace') AS TEXT)
                    WHEN 'integer' THEN CAST(json_extract(payload, '$.workspace') AS TEXT)
                    WHEN 'real' THEN CAST(json_extract(payload, '$.workspace') AS TEXT)
                    WHEN 'true' THEN 'true'
                    WHEN 'false' THEN 'false'
                    ELSE ''
                END
                ELSE ''
            END,
            status = CASE
                WHEN json_valid(payload) AND json_type(payload, '$.status') = 'text'
                     AND COALESCE(CAST(json_extract(payload, '$.status') AS TEXT), '') <> ''
                THEN CAST(json_extract(payload, '$.status') AS TEXT)
                ELSE 'idle'
            END,
            modified_files = CASE
                WHEN json_valid(payload) AND json_type(payload, '$.modifiedFiles') = 'array'
                THEN CAST(json_extract(payload, '$.modifiedFiles') AS TEXT)
                ELSE '[]'
            END
         WHERE message_count = 0 AND workspace = '' AND status = 'idle'
           AND modified_files = '[]';
        INSERT OR REPLACE INTO meta(key, value) VALUES ('meta_columns_backfilled', '1');
        "#,
    )
    .map_err(|e| format!("回填会话元数据列失败: {e}"))?;
    Ok(())
}

/// `payload` 里 4 个元数据字段的独立列取值（`upsert` / `update` 写入时用）。
///
/// 口径与旧的 `json_extract(...)` 读取对齐：`workspace` 的标量（数字 / 布尔）退化成
/// 它的字符串形式，`status` 非字符串 / 空串一律记 `idle`，`modifiedFiles` 不是数组
/// 就记 `[]`（脏 payload 不该让列表整行消失）。
fn meta_columns_of(session: &serde_json::Value) -> (i64, String, String, String) {
    let message_count = session
        .get("messages")
        .and_then(|value| value.as_array())
        .map(|messages| messages.len() as i64)
        .unwrap_or(0);
    let workspace = match session.get("workspace") {
        Some(serde_json::Value::String(text)) => text.clone(),
        Some(serde_json::Value::Number(number)) => number.to_string(),
        Some(serde_json::Value::Bool(flag)) => flag.to_string(),
        _ => String::new(),
    };
    let status = session
        .get("status")
        .and_then(|value| value.as_str())
        .filter(|value| !value.is_empty())
        .unwrap_or("idle")
        .to_string();
    let modified_files = session
        .get("modifiedFiles")
        .and_then(|value| value.as_array())
        .map(|files| serde_json::Value::Array(files.clone()).to_string())
        .unwrap_or_else(|| "[]".to_string());
    (message_count, workspace, status, modified_files)
}

/// 库文件损坏（断电 / 磁盘错误 / 手工改坏）时挪到一边重建（与 `library::rebuild_corrupt` 同口径）。
///
/// 历史正文没有第二份：宁可空库重来，也不能让「保存 / 读取历史」永久报错，
/// 用户还得手动删 `chat.db` 才能继续用。
fn rebuild_corrupt(root: &Path, reason: &str) -> Result<Connection, String> {
    let lower = reason.to_ascii_lowercase();
    // 只有「确实是坏库」才重建；权限 / 磁盘满等问题换个空库也没用，原样报错。
    let corrupt = lower.contains("not a database")
        || lower.contains("malformed")
        || lower.contains("file is encrypted")
        || lower.contains("database disk image");
    if !corrupt {
        return Err(reason.to_string());
    }
    let path = db_path(root);
    if !path.exists() {
        return Err(reason.to_string());
    }
    let stamp = crate::cron::now_ms();
    let backup = path.with_file_name(format!("chat.db.corrupt-{stamp}"));
    std::fs::rename(&path, &backup).map_err(|e| {
        format!(
            "历史库损坏且无法备份（{}）: {e}；原始错误: {reason}",
            path.display()
        )
    })?;
    // WAL / SHM 跟着主文件一起挪走，避免新库误读旧日志。
    for suffix in ["-wal", "-shm"] {
        let from = path.with_file_name(format!("chat.db{suffix}"));
        if from.exists() {
            let to = backup.with_file_name(format!("chat.db.corrupt-{stamp}{suffix}"));
            let _ = std::fs::rename(from, to);
        }
    }
    crate::log::warn(format!(
        "[lunac-history] 历史库损坏，已重建（备份：{}）：{reason}",
        backup.display()
    ));
    eprintln!(
        "[lunac-history] 历史库损坏，已重建（备份：{}）：{reason}",
        backup.display()
    );
    open_once(root)
}

/// 旧 JSON 只在首次升级时导入一次；之后空库就是空库，不会反复导回已删会话。
fn import_legacy_once(conn: &Connection, root: &Path) -> Result<(), String> {
    let imported: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM meta WHERE key = 'legacy_imported'",
            [],
            |row| row.get(0),
        )
        .map_err(|e| format!("读取历史迁移标记失败: {e}"))?;
    if imported > 0 {
        return Ok(());
    }
    let legacy = history_path(root);
    if let Ok(text) = std::fs::read_to_string(&legacy) {
        if let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(&text) {
            for item in items {
                if item.is_object() {
                    let _ = insert_session(conn, &item);
                }
            }
        }
    }
    conn.execute(
        "INSERT OR REPLACE INTO meta(key, value) VALUES ('legacy_imported', '1')",
        [],
    )
    .map_err(|e| format!("记录历史迁移标记失败: {e}"))?;
    Ok(())
}

fn insert_session(conn: &Connection, session: &serde_json::Value) -> Result<(), String> {
    let Some(id) = session.get("id").and_then(|v| v.as_str()).filter(|v| !v.is_empty()) else {
        return Err("会话缺少 id".to_string());
    };
    let title = session.get("title").and_then(|v| v.as_str()).unwrap_or("");
    let created = session.get("createdAt").and_then(|v| v.as_u64()).unwrap_or(0);
    let updated = session.get("updatedAt").and_then(|v| v.as_u64()).unwrap_or(created);
    let payload = serde_json::to_string(session).map_err(|e| format!("序列化会话失败: {e}"))?;
    // Batch 2 · 需求 4：4 个元数据字段同步写进独立列，`list_meta_json` 便能只读列、
    // 不再对几 MB 的 payload 做 `json_extract` 全表扫描。
    let (message_count, workspace, status, modified_files) = meta_columns_of(session);
    conn.execute(
        "INSERT INTO sessions
             (id, title, created_at, updated_at, payload,
              message_count, workspace, status, modified_files)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(id) DO UPDATE SET
             title = excluded.title,
             created_at = excluded.created_at,
             updated_at = excluded.updated_at,
             payload = excluded.payload,
             message_count = excluded.message_count,
             workspace = excluded.workspace,
             status = excluded.status,
             modified_files = excluded.modified_files",
        params![
            id,
            title,
            created as i64,
            updated as i64,
            payload,
            message_count,
            workspace,
            status,
            modified_files
        ],
    )
    .map_err(|e| format!("写会话失败: {e}"))?;
    Ok(())
}

/// 读全部会话（JSON 数组字符串；库不存在 / 读坏 = `[]`）。
///
/// 顺手把会话补进 `library.db` 的四层索引（日期 → 对话 → 任务 → 操作）：
/// 旧版本没有索引库时，第一次打开历史即可检索；同一 `updatedAt` 不会重复重建。
pub fn load_json(root: &Path) -> String {
    static MAINTENANCE: OnceLock<()> = OnceLock::new();
    let sessions = read_sessions(root);
    if let Err(reason) = crate::library::sync_sessions(root, &sessions) {
        eprintln!("[lunac-history] 同步检索索引失败: {reason}");
    }
    // 每次进程只做一次：清孤儿索引；库超过 32 MiB 才 VACUUM。
    if MAINTENANCE.set(()).is_ok() {
        match crate::library::maintain(root) {
            Ok(stats) => crate::log::info(format!(
                "library: entries={} sessions={} tasks={} db={} bytes",
                stats.entries, stats.sessions, stats.tasks, stats.db_bytes
            )),
            Err(reason) => eprintln!("[lunac-history] 检索库维护失败: {reason}"),
        }
    }
    serde_json::to_string(&serde_json::Value::Array(sessions))
        .unwrap_or_else(|_| "[]".to_string())
}

/// 写入 / 覆盖一条会话（按 `id`）。
pub fn upsert(root: &Path, session: &serde_json::Value) -> Result<(), String> {
    let Some(object) = session.as_object() else {
        return Err("会话必须是 JSON 对象".to_string());
    };
    // 只做校验：真正的 id 由 `insert_session` 自己从 payload 里取，这里不再单独用。
    let Some(_id) = object
        .get("id")
        .and_then(|value| value.as_str())
        .filter(|value| !value.is_empty())
    else {
        return Err("会话缺少 id".to_string());
    };
    let mut session = session.clone();
    trim_session(&mut session);
    // 与 `update` 共用同一把写锁：否则「渲染进程整份覆盖」可能插在
    // 「daemon 读 → 改 → 写」中间，把刚追加的字段吃掉。
    let _guard = write_lock().lock().map_err(|_| "历史写锁被中毒".to_string())?;
    let conn = pooled_connection(root)?;
    insert_session(&conn, &session)?;
    // 保留最近 100 条；按 updatedAt 降序，超过的直接删。
    conn.execute(
        "DELETE FROM sessions WHERE id NOT IN (
             SELECT id FROM sessions ORDER BY updated_at DESC LIMIT ?1
         )",
        params![MAX_SESSIONS as i64],
    )
    .map_err(|e| format!("裁剪历史会话失败: {e}"))?;
    // 索引与认知快照都是派生层，统一交给后台去抖线程（见 `schedule_derivations`）：
    // 一轮对话里这里会被调好几遍，逐次重建纯属重复劳动，而且会把写路径拖住。
    schedule_derivations(root, &session);
    Ok(())
}

/// 读一份 payload、原地改、写回 —— 全程持有写锁。
///
/// `mutate` 拿到的是**库里当前**的会话对象（行不存在则什么都不做），改完由本函数
/// 统一 `trim_session` + 写盘 + 重建派生索引。这样 daemon 的「追加 user 轮」
/// 永远不会把渲染进程刚写进去的 `turns` 覆盖掉（反之亦然）：两边改的都是同一份 payload。
///
/// 不要在 `mutate` 里再调 `upsert` / `update` / `delete`：锁不可重入。
pub fn update<F>(root: &Path, id: &str, mutate: F) -> Result<(), String>
where
    F: FnOnce(&mut serde_json::Value),
{
    let _guard = write_lock().lock().map_err(|_| "历史写锁被中毒".to_string())?;
    let conn = pooled_connection(root)?;
    let existing: Option<String> = conn
        .query_row(
            "SELECT payload FROM sessions WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| format!("读会话失败: {e}"))?;
    let Some(existing) = existing else {
        return Ok(());
    };
    let Ok(mut session) = serde_json::from_str::<serde_json::Value>(&existing) else {
        return Ok(());
    };
    if !session.is_object() {
        return Ok(());
    }
    mutate(&mut session);
    trim_session(&mut session);
    insert_session(&conn, &session)?;
    // 派生层（检索索引 + 认知快照）走尾随去抖：一轮对话里 daemon 改状态、渲染进程
    // 整份覆盖，会连写好几次，而它们每跑一次都要新开连接、扫 512 个节点算相似度。
    // 按 id 合并后一轮只做一次，失败只记日志 —— 派生层不能把「已经写成功」变成报错。
    schedule_derivations(root, &session);
    Ok(())
}

/// 派生层的去抖间隔：`upsert` / `update` 在这个窗口内的多次写入只重建一次索引。
const DERIVATION_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(500);

/// 一条待重建派生层的会话。
///
/// 队列按 `(root, id)` 去重而不是只按 `id`：同一个进程里可能有多个数据根
/// （测试、`--data-dir` 预览、迁移脚本），只按 id 会把 A 根的 payload 写到 B 根。
struct PendingDerivation {
    root: PathBuf,
    id: String,
    session: serde_json::Value,
}

/// 待重建派生层的会话（`(root, id) → 最新 payload`），队尾覆盖前一条同键写入。
static PENDING_DERIVATIONS: OnceLock<Mutex<Vec<PendingDerivation>>> = OnceLock::new();
static DERIVATION_WAKE: OnceLock<(Mutex<bool>, std::sync::Condvar)> = OnceLock::new();

fn pending_derivations() -> &'static Mutex<Vec<PendingDerivation>> {
    PENDING_DERIVATIONS.get_or_init(|| Mutex::new(Vec::new()))
}

/// 把「重建这条会话的派生层」排进后台，**不阻塞**调用方的写路径。
///
/// 后台只有一个工作线程：队列为空时它睡在 `Condvar` 上，不占 CPU。
/// 抖窗期间同一 `(root, id)` 反复入队只保留最后一份 payload（内容最新、与库一致）。
fn schedule_derivations(root: &Path, session: &serde_json::Value) {
    let Some(id) = session
        .get("id")
        .and_then(|value| value.as_str())
        .filter(|value| !value.is_empty())
        .map(str::to_string)
    else {
        return;
    };
    {
        let Ok(mut queue) = pending_derivations().lock() else {
            return;
        };
        let root = root.to_path_buf();
        if let Some(existing) = queue
            .iter_mut()
            .find(|item| item.id == id && item.root == root)
        {
            existing.session = session.clone();
        } else {
            queue.push(PendingDerivation {
                root,
                id,
                session: session.clone(),
            });
        }
    }
    ensure_derivation_worker();
    let (lock, condvar) = DERIVATION_WAKE.get_or_init(|| {
        (Mutex::new(false), std::sync::Condvar::new())
    });
    if let Ok(mut dirty) = lock.lock() {
        *dirty = true;
        condvar.notify_one();
    }
    // 测试断言的是「保存之后索引/认知图立刻可用」，而后台线程的抖窗让这件事
    // 变成异步的。测试构建里就地追平，生产构建不受影响。
    #[cfg(test)]
    flush_derivations(root);
}

fn ensure_derivation_worker() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let spawned = std::thread::Builder::new()
            .name("lunac-history-derive".to_string())
            .spawn(derivation_worker);
        if let Err(error) = spawned {
            eprintln!("[lunac-history] 派生层后台线程启动失败: {error}");
        }
    });
}

/// 后台派生线程：等到有点头信号后先睡一个抖窗，再取走队列里的全部会话各重建一次。
fn derivation_worker() {
    let (lock, condvar) = DERIVATION_WAKE.get_or_init(|| {
        (Mutex::new(false), std::sync::Condvar::new())
    });
    loop {
        {
            let Ok(mut dirty) = lock.lock() else {
                return;
            };
            while !*dirty {
                match condvar.wait(dirty) {
                    Ok(guard) => dirty = guard,
                    Err(_) => return,
                }
            }
            *dirty = false;
        }
        // 尾随去抖：这一窗里的连写会被合并成一次重建。
        std::thread::sleep(DERIVATION_DEBOUNCE);
        let batch = {
            let Ok(mut queue) = pending_derivations().lock() else {
                return;
            };
            std::mem::take(&mut *queue)
        };
        for PendingDerivation { root, id, session } in batch {
            run_derivations(&root, &id, &session);
        }
    }
}

fn run_derivations(root: &Path, id: &str, session: &serde_json::Value) {
    if let Err(reason) = crate::library::index_session(root, session) {
        eprintln!("[lunac-history] 重建会话索引失败（{id}）: {reason}");
    }
    // 「自举演进」开关（`AI 设置 -> 认知与演进`）：关着就不写待审建议。
    // 显式 API（`mind_graph::distill_recent_sessions` / 单测）不走这条自动路，
    // 所以开关关着也能手工提炼。
    if !crate::chat_settings::load(root).self_evolve {
        return;
    }
    if let Err(reason) = crate::mind_graph::consolidate_session_snapshot(root, session) {
        eprintln!("[lunac-history] 巩固会话认知快照失败（{id}）: {reason}");
    }
}

/// 同步把队列里的派生层全部重建一遍。
///
/// 生产路径不需要它（后台线程会自己追平），但两处必须同步：进程退出前要落盘、
/// 以及测试要断言「保存之后索引/认知图已经就绪」。调用它会把后台线程正在等的那份
/// 工作也抢过来做完，重复执行同样安全（重建是幂等的）。
pub fn flush_derivations(root: &Path) {
    let mine: Vec<PendingDerivation> = {
        let Ok(mut queue) = pending_derivations().lock() else {
            return;
        };
        let (mine, rest) = std::mem::take(&mut *queue)
            .into_iter()
            .partition(|item| item.root == root);
        *queue = rest;
        mine
    };
    for PendingDerivation { id, session, .. } in mine {
        run_derivations(root, &id, &session);
    }
}

/// 只改 `status` / `updatedAt`：**不重读整份 payload、不重建派生层**。
///
/// agent 的每个终止事件都会走到这里（`lunac-daemon` 的 `observe_agent_event`），
/// 而它要改的两个字段一次 `UPDATE` 就够 —— 原来的实现是「读整行 → 反序列化 →
/// 改两个字段 → trim → 写回 → 重建索引 → 扫 512 节点巩固认知快照」，一轮对话里
/// 要跑好几遍，正是 daemon CPU 峰值的主因。
pub fn touch_status(root: &Path, id: &str, status: &str) -> Result<(), String> {
    let _guard = write_lock().lock().map_err(|_| "历史写锁被中毒".to_string())?;
    let conn = pooled_connection(root)?;
    // `sessions` 表的状态既在 payload 里、也有独立 `status` 列（Batch 2 · 需求 4：
    // `list_meta_json` 只读列），这里两处一起改，别让列表和 payload 各说一套。
    let now = crate::cron::now_ms();
    conn.execute(
        "UPDATE sessions SET
             updated_at = ?3,
             status = ?2,
             payload = json_set(COALESCE(payload, '{}'), '$.status', ?2, '$.updatedAt', ?3)
         WHERE id = ?1",
        params![id, status, now as i64],
    )
    .map_err(|e| format!("更新会话状态失败: {e}"))?;
    Ok(())
}

/// 把所有仍停在活跃状态（`running` / `waiting_approval`）的会话一律收敛为
/// `interrupted`，返回被改的行数。
///
/// 2.7-A：进程退出 / 关软件 / 关 AI 插件时，进程内没有任何机会收到 `result` 帧。
/// 只靠 `turn_journal` 的 sweep 不够 —— 侧边栏读的是 `chat.db` 的 `payload.status`，
/// 残留的 `running` 会让重启后左侧一直挂着僵尸「运行中 N」。
pub fn interrupt_active_sessions(root: &Path) -> Result<u64, String> {
    let _guard = write_lock().lock().map_err(|_| "历史写锁被中毒".to_string())?;
    let conn = pooled_connection(root)?;
    let now = crate::cron::now_ms();
    let changed = conn
        .execute(
            "UPDATE sessions SET
                 updated_at = ?1,
                 status = 'interrupted',
                 payload = json_set(
                     COALESCE(payload, '{}'),
                     '$.status', 'interrupted',
                     '$.updatedAt', ?1
                 )
             WHERE json_extract(payload, '$.status') IN ('running', 'waiting_approval', 'waitingApproval')
                OR status IN ('running', 'waiting_approval', 'waitingApproval')",
            params![now as i64],
        )
        .map_err(|e| format!("收敛活跃会话状态失败: {e}"))?;
    Ok(changed as u64)
}

/// 删除一条会话；不存在也算成功。
pub fn delete(root: &Path, id: &str) -> Result<(), String> {
    let _guard = write_lock().lock().map_err(|_| "历史写锁被中毒".to_string())?;
    let conn = pooled_connection(root)?;
    let changed = conn
        .execute("DELETE FROM sessions WHERE id = ?1", params![id])
        .map_err(|e| format!("删除会话失败: {e}"))?;
    if changed > 0 {
        if let Err(reason) = crate::library::remove_session(root, id) {
            eprintln!("[lunac-history] 删除会话索引失败（{id}）: {reason}");
        }
        // Stage 3B（CMD-089）：删会话必须干净摘除 `ep:<id>` 及其全部边（0 悬空边）。
        if let Err(reason) = crate::mind_graph::detach_prefix(root, &format!("ep:{id}")) {
            eprintln!("[lunac-history] 摘除会话认知快照失败（{id}）: {reason}");
        }
    }
    // Batch 2 · 需求 3：附属残留（回合双快照 / 会话检查点文件 / tool-outputs /
    // turn-journal 行 / subagent 镜像），陈旧的那几份不一起清就会在下次历史列表 /
    // 恢复里诈尸。即使 DB 行已经不在了也照常清一次（幂等重试，清上次半途失败留下的残渣）。
    // 失败只打日志（见 `chat_cascade`），不阻断主删除 —— SQLite 那行已经删掉了。
    let (removed_paths, removed_journal_rows) = crate::chat_cascade::purge_session_artifacts(root, id);
    if removed_paths > 0 || removed_journal_rows > 0 {
        crate::log::info(format!(
            "[lunac-history] 删会话 {id}: 清理残留路径 {removed_paths} 处 / journal 行 {removed_journal_rows} 条"
        ));
    }
    // 删完温和回收：只归还已释放的页（`auto_vacuum=INCREMENTAL`），不整库重建，
    // 不会在大 chat.db 上卡主线程。
    if let Err(error) = conn.execute_batch("PRAGMA incremental_vacuum(64);") {
        eprintln!("[lunac-history] incremental_vacuum 失败（{id}）: {error}");
    }
    Ok(())
}

/// 历史列表用的轻量元数据（不含 `messages` / `steps`，避免首屏解析大 payload）。
///
/// Batch 2 · 需求 4：直接读 4 个独立列（`message_count` / `workspace` / `status` /
/// `modified_files`），不再对每行 payload 做 `json_extract`（几 MB JSON × 100 行）。
pub fn list_meta_json(root: &Path) -> String {
    let Ok(conn) = pooled_connection(root) else {
        return "[]".to_string();
    };
    let Ok(mut stmt) = conn.prepare(
        "SELECT id, title, created_at, updated_at,
                message_count, workspace, status, modified_files
           FROM sessions ORDER BY updated_at DESC",
    ) else {
        return "[]".to_string();
    };
    let Ok(rows) = stmt.query_map([], |row| {
        // `modifiedFiles` 是 JSON 字符串数组；老会话 / 脏数据一律退回空数组，
        // 别让一条坏 payload 把整行（乃至整个列表）吞掉。
        let modified_raw = row.get::<_, String>(7)?;
        let modified_files: Vec<String> =
            serde_json::from_str(&modified_raw).unwrap_or_default();
        Ok(serde_json::json!({
            "id": row.get::<_, String>(0)?,
            "title": row.get::<_, String>(1)?,
            "createdAt": row.get::<_, i64>(2)?,
            "updatedAt": row.get::<_, i64>(3)?,
            "messageCount": row.get::<_, i64>(4)?,
            "workspace": row.get::<_, String>(5)?,
            "status": row.get::<_, String>(6)?,
            "modifiedFiles": modified_files,
        }))
    }) else {
        return "[]".to_string();
    };
    serde_json::to_string(&rows.flatten().collect::<Vec<_>>())
        .unwrap_or_else(|_| "[]".to_string())
}

/// 按 id 仅查 `status` 索引列（O(1) 主键查），避免 `/api/agent/slots` 每次全表扫描 100 条会话。
pub fn session_status_by_id(root: &Path, id: &str) -> Option<String> {
    if id.trim().is_empty() {
        return None;
    }
    let conn = pooled_connection(root).ok()?;
    conn.query_row(
        "SELECT status FROM sessions WHERE id = ?1",
        params![id],
        |row| row.get::<_, String>(0),
    )
    .optional()
    .ok()
    .flatten()
}

/// 按 id 取一份完整会话（点开历史行时才读 payload）；不存在 = `null`。
pub fn session_json(root: &Path, id: &str) -> String {
    let Ok(conn) = pooled_connection(root) else {
        return "null".to_string();
    };
    conn.query_row(
        "SELECT payload FROM sessions WHERE id = ?1",
        params![id],
        |row| row.get::<_, String>(0),
    )
    .unwrap_or_else(|_| "null".to_string())
}

// ── M8：对话侧双快照回滚 / 分叉 ───────────────────────────────────────
//
// 轮次口径与前端一致：`messages` 里每一条 `role == "user"` 算一轮。回滚到
// turn N 时保留第 N 条 user 及其后面直到下一条 user 之前的全部 assistant /
// 工具消息（也就是不截断该轮的答复），再丢弃更晚的轮次。

/// 一份 chat 会话里的用户回合数。
pub fn turn_count(session: &serde_json::Value) -> u64 {
    session
        .get("messages")
        .and_then(|value| value.as_array())
        .map(|messages| {
            messages
                .iter()
                .filter(|message| {
                    message.get("role").and_then(|value| value.as_str()) == Some("user")
                })
                .count() as u64
        })
        .unwrap_or(0)
}

/// 保留到第 `turn` 个用户回合为止需要保留的 `messages` 条数。
fn messages_to_keep(session: &serde_json::Value, turn: u64) -> usize {
    let Some(messages) = session.get("messages").and_then(|value| value.as_array()) else {
        return 0;
    };
    let mut seen = 0u64;
    for (index, message) in messages.iter().enumerate() {
        if message.get("role").and_then(|value| value.as_str()) == Some("user") {
            if seen == turn {
                return index;
            }
            seen = seen.saturating_add(1);
        }
    }
    messages.len()
}

/// 原地截断到第 `turn` 个用户回合；返回被移除的 message 条数。
pub fn truncate_to_turn_in_place(session: &mut serde_json::Value, turn: u64) -> usize {
    let keep = messages_to_keep(session, turn);
    let mut removed = 0usize;
    if let Some(messages) = session
        .get_mut("messages")
        .and_then(|value| value.as_array_mut())
    {
        removed = messages.len().saturating_sub(keep);
        messages.truncate(keep);
    }
    if let Some(steps) = session.get_mut("steps").and_then(|value| value.as_array_mut()) {
        steps.retain(|step| {
            step.get("turn")
                .and_then(|value| value.as_u64())
                .map(|step_turn| step_turn <= turn)
                .unwrap_or(true)
        });
    }
    removed
}

/// 回滚预览：`(current_turns, target_turns, messages_removed)`。
pub fn preview_turn_rewind(root: &Path, id: &str, turn: u64) -> Result<(u64, u64, usize), String> {
    let raw = session_json(root, id);
    if raw.trim() == "null" {
        return Err(format!("会话 {id} 不存在"));
    }
    let session: serde_json::Value =
        serde_json::from_str(&raw).map_err(|error| format!("解析会话失败: {error}"))?;
    let current_turns = turn_count(&session);
    let current_messages = session
        .get("messages")
        .and_then(|value| value.as_array())
        .map(Vec::len)
        .unwrap_or(0);
    let keep = messages_to_keep(&session, turn);
    Ok((
        current_turns,
        turn.min(current_turns),
        current_messages.saturating_sub(keep),
    ))
}

/// 把已存会话回滚到第 `turn` 个用户回合（`chat_only` / `both` 的对话侧）。
pub fn rewind_to_turn(root: &Path, id: &str, turn: u64) -> Result<usize, String> {
    let mut removed = 0usize;
    update(root, id, |session| {
        removed = truncate_to_turn_in_place(session, turn);
        if let Some(object) = session.as_object_mut() {
            object.insert("updatedAt".to_string(), serde_json::json!(crate::cron::now_ms()));
            object.insert("status".to_string(), serde_json::json!("completed"));
        }
    })?;
    Ok(removed)
}

fn finish_fork(
    mut session: serde_json::Value,
    source_id: &str,
    new_id: &str,
    turn: u64,
) -> serde_json::Value {
    truncate_to_turn_in_place(&mut session, turn);
    let now = crate::cron::now_ms();
    if let Some(object) = session.as_object_mut() {
        let title = object
            .get("title")
            .and_then(|value| value.as_str())
            .unwrap_or("Forked session")
            .to_string();
        object.insert("id".to_string(), serde_json::json!(new_id));
        object.insert(
            "title".to_string(),
            serde_json::json!(format!("{title} (fork @ turn {turn})")),
        );
        object.insert("createdAt".to_string(), serde_json::json!(now));
        object.insert("updatedAt".to_string(), serde_json::json!(now));
        object.insert("status".to_string(), serde_json::json!("completed"));
        object.insert("forkedFrom".to_string(), serde_json::json!(source_id));
        object.insert("forkTurn".to_string(), serde_json::json!(turn));
    }
    session
}

/// 从源会话当前状态克隆到第 `turn` 个用户回合。
pub fn fork_to_turn(
    root: &Path,
    source_id: &str,
    turn: u64,
    new_id: &str,
) -> Result<serde_json::Value, String> {
    let raw = session_json(root, source_id);
    if raw.trim() == "null" {
        return Err(format!("会话 {source_id} 不存在"));
    }
    let session: serde_json::Value =
        serde_json::from_str(&raw).map_err(|error| format!("解析会话失败: {error}"))?;
    let forked = finish_fork(session, source_id, new_id, turn);
    upsert(root, &forked)?;
    Ok(forked)
}

/// 从一份快照里的 chat payload 克隆到第 `turn` 个用户回合（`fork` 路由用）。
pub fn fork_from_chat(
    root: &Path,
    source_id: &str,
    chat: &serde_json::Value,
    new_id: &str,
    turn: u64,
) -> Result<serde_json::Value, String> {
    let forked = finish_fork(chat.clone(), source_id, new_id, turn);
    upsert(root, &forked)?;
    Ok(forked)
}


/// 最近 `limit` 条会话的完整 payload（按 `updated_at` 降序）。
///
/// `mind_graph::distill_recent_sessions` 的输入：只取最近几条，不把历史全库
/// 拉进内存；`limit == 0` 返回空向量（缺省条数由调用方给）。
pub fn recent_sessions(root: &Path, limit: usize) -> Vec<serde_json::Value> {
    if limit == 0 {
        return Vec::new();
    }
    load_sessions(root, Some(limit as i64))
}

fn read_sessions(root: &Path) -> Vec<serde_json::Value> {
    load_sessions(root, None)
}

/// 全部（或最近 N 条）会话 payload，按 `updated_at` 降序；`None` = 不限条数
/// （SQLite 里 `LIMIT -1` 就是「不限」，一个查询路径管两种需求）。
fn load_sessions(root: &Path, limit: Option<i64>) -> Vec<serde_json::Value> {
    let Ok(conn) = pooled_connection(root) else {
        return Vec::new();
    };
    let Ok(mut stmt) = conn.prepare(
        "SELECT payload FROM sessions ORDER BY updated_at DESC LIMIT ?1",
    ) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map(params![limit.unwrap_or(-1)], |row| row.get::<_, String>(0)) else {
        return Vec::new();
    };
    rows.flatten()
        .filter_map(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .filter(|value| value.is_object())
        .collect()
}

/// 往期会话检索（`SessionSearch` 的后端）。
///
/// 2026-11-20 起不再逐条扫 JSON：改为查 `library.db` 的四层索引
/// （日期 → 对话 → 任务 → 操作），只返回命中的操作。模型可以按 `tags` / `date` /
/// `session` / `task` 收窄范围，不必把整段历史重新读进上下文。
#[cfg(test)]
pub fn search_text(root: &Path, query: &str, limit: usize) -> String {
    search_text_filtered(root, query, &[], None, None, None, limit)
}

/// `SessionSearch` 的检索范围：对话正文、情景检查点，或两者一起。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchScope {
    Chat,
    Checkpoint,
    All,
}

impl SearchScope {
    /// 解析可选的 `scope` 参数（缺省 / 空串 = `all`，兼容老调用方）。
    pub fn parse(raw: Option<&str>) -> Result<Self, String> {
        match raw
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| value.to_ascii_lowercase())
            .as_deref()
        {
            None | Some("all") => Ok(SearchScope::All),
            Some("chat") => Ok(SearchScope::Chat),
            Some("checkpoint") => Ok(SearchScope::Checkpoint),
            Some(other) => Err(format!(
                "scope 不合法（{other}）：需要 chat / checkpoint / all"
            )),
        }
    }

    fn scopes(self) -> &'static [&'static str] {
        match self {
            SearchScope::Chat => &[crate::library::CHAT_SCOPE],
            SearchScope::Checkpoint => &[crate::library::CHECKPOINT_SCOPE],
            SearchScope::All => &[
                crate::library::CHAT_SCOPE,
                crate::library::CHECKPOINT_SCOPE,
            ],
        }
    }
}

/// 带过滤条件的检索（字段与 `SessionSearch` 的可选参数一一对应）。
#[allow(clippy::too_many_arguments)]
pub fn search_text_filtered(
    root: &Path,
    query: &str,
    tags: &[String],
    date: Option<&str>,
    session: Option<&str>,
    task: Option<&str>,
    limit: usize,
) -> String {
    search_text_filtered_in(
        root,
        query,
        tags,
        date,
        session,
        task,
        limit,
        SearchScope::Chat,
    )
}

/// [`search_text_filtered`] 的 scope 可调版本（`SessionSearch` 的 `scope` 参数入口）。
#[allow(clippy::too_many_arguments)]
pub fn search_text_filtered_in(
    root: &Path,
    query: &str,
    tags: &[String],
    date: Option<&str>,
    session: Option<&str>,
    task: Option<&str>,
    limit: usize,
    scope: SearchScope,
) -> String {
    if query.trim().is_empty() && tags.is_empty() {
        return "No past message matched \"\".\n\
                (Searched this app's own chat history only — not files on disk.)"
            .to_string();
    }
    let limit = limit.clamp(1, 30);
    let request = crate::library::Query {
        text: query,
        tags,
        date,
        session,
        task,
        limit,
        scope: crate::library::CHAT_SCOPE,
    };
    let hits = match crate::library::search_scopes(root, &request, scope.scopes()) {
        Ok(hits) => hits,
        Err(reason) => {
            return format!(
                "Past-session search is unavailable: {reason}\n\
                 (Searched this app's own chat history only — not files on disk.)"
            );
        }
    };
    if hits.is_empty() {
        let scope = if date.is_some() || session.is_some() || task.is_some() {
            " with the given filters"
        } else {
            ""
        };
        return format!(
            "No past message matched \"{query}\"{scope}.\n\
             (Searched this app's own chat history only — not files on disk.)"
        );
    }
    render_hits(query, &hits)
}

/// 把命中按「日期 → 对话 → 任务」分组，操作只留命中点附近的片段。
fn render_hits(query: &str, hits: &[crate::library::Hit]) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let mut out = if query.trim().is_empty() {
        format!(
            "{} recent operation(s) from the local library (newest first).\n\
             Library index: date → conversation → task → operation. Only the listed \
             operations are returned; nothing else is added to context.",
            hits.len()
        )
    } else {
        format!(
            "{} matching operation(s) for \"{query}\" in past conversations (newest first).\n\
             Library index: date → conversation → task → operation. Only the listed \
             operations are returned; re-run with narrower tags / date / session / task \
             if you need more.",
            hits.len()
        )
    };
    let mut groups: Vec<(String, String, Vec<String>)> = Vec::new();
    for hit in hits {
        let key = format!(
            "{}\u{1f}{}\u{1f}{}",
            hit.date, hit.session_id, hit.task_id
        );
        let position = groups.iter().position(|(existing, _, _)| existing == &key);
        let index = match position {
            Some(index) => index,
            None => {
                let age = now.saturating_sub(hit.created_at) / 86_400_000;
                let age = match age {
                    0 => "today".to_string(),
                    1 => "1d ago".to_string(),
                    n => format!("{n}d ago"),
                };
                let session_title = if hit.session_title.trim().is_empty() {
                    "(untitled)"
                } else {
                    hit.session_title.trim()
                };
                let kind = if hit.scope == crate::library::CHECKPOINT_SCOPE {
                    " [checkpoint]"
                } else {
                    ""
                };
                groups.push((
                    key,
                    format!("## {} · {}  [{age}]{kind}", hit.date, session_title),
                    Vec::new(),
                ));
                groups.len() - 1
            }
        };
        let lines = &mut groups[index].2;
        if !lines.iter().any(|line| line.starts_with("### ")) {
            let tags = if hit.tags.is_empty() {
                String::new()
            } else {
                format!(
                    "  [tags: {}]",
                    hit.tags.iter().take(5).cloned().collect::<Vec<_>>().join(", ")
                )
            };
            lines.push(format!("### {}{tags}", hit.task_title));
        }
        let needle = query
            .split_whitespace()
            .next()
            .map(str::to_lowercase)
            .unwrap_or_default();
        let text = if needle.is_empty() {
            snippet(&hit.text, 0, 0)
        } else {
            let lower = hit.text.to_lowercase();
            match lower.find(&needle) {
                Some(byte_pos) => {
                    snippet(&hit.text, lower[..byte_pos].chars().count(), needle.chars().count())
                }
                None => snippet(&hit.text, 0, 0),
            }
        };
        lines.push(format!("- {}: {text}", hit.role));
    }
    for (_, header, lines) in groups {
        out.push_str("\n\n");
        out.push_str(&header);
        out.push('\n');
        for line in lines {
            out.push_str(&line);
            out.push('\n');
        }
    }
    out
}

/// 命中点附近的片段（按**字符**切，最多 200 字；前后各留一点上下文）。
fn snippet(content: &str, start_char: usize, needle_chars: usize) -> String {
    let chars: Vec<char> = content.chars().collect();
    let start = start_char.saturating_sub(60);
    let end = (start_char + needle_chars + 140).min(chars.len());
    let mut text: String = chars[start..end].iter().collect();
    text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() > 200 {
        text = text.chars().take(200).collect();
    }
    if start > 0 {
        text.insert(0, '…');
    }
    if end < chars.len() {
        text.push('…');
    }
    text
}

/// 会话裁剪：单条消息限长、会话限条数、过程快照限条数 —— **压缩快照除外**。
///
/// CMD-045 的核心修正是「压缩卡片的落盘不许被这三条上限撕坏」：
///   · `messages` 的 200 条上限原样适用（对话正文照旧裁剪）；
///   · `steps` 原来**没有条数上限**，现在给它一条（`MAX_STEPS_PER_SESSION`），
///     但**先挑出压缩步骤再裁** —— 压缩步骤是整段历史的替代物，按「最近 N 条」裁掉它，
///     界面上就只剩压缩后的对话、没有任何「这里被压缩过」的证据；
///   · `compaction` 顶层快照（活跃会话的恢复源）原样保留，只做上限保护。
fn trim_session(session: &mut serde_json::Value) {
    let Some(messages) = session
        .get_mut("messages")
        .and_then(|value| value.as_array_mut())
    else {
        return;
    };
    for message in messages.iter_mut() {
        let Some(content) = message.get("content").and_then(|value| value.as_str()) else {
            continue;
        };
        if content.chars().count() > MAX_MESSAGE_CHARS {
            let kept: String = content.chars().take(MAX_MESSAGE_CHARS).collect();
            message["content"] = serde_json::Value::String(format!("{kept}…"));
        }
    }
    let overflow = messages.len().saturating_sub(MAX_MESSAGES_PER_SESSION);
    if overflow > 0 {
        // 2026-11-20 用户报障：历史回写后「用户的问题会消失」。根因是长会话只留最后
        // 200 条，把**最早那条提问**一起 drain 掉了。提问是整段任务的锚点，不能丢：
        // 裁剪时单独把它留下（仍保持 200 条上限），其余按原顺序取最近的。
        let first_user = messages
            .iter()
            .position(|message| message.get("role").and_then(|v| v.as_str()) == Some("user"))
            .filter(|index| *index < overflow)
            .map(|index| messages[index].clone());
        messages.drain(0..overflow);
        if let Some(question) = first_user {
            // 插回开头后条数会多 1：丢掉紧接着的那条（最旧的保留项），
            // 保持 200 条上限，同时不牺牲最新的回复。
            messages.insert(0, question);
            messages.remove(1);
        }
    }
    trim_steps(session);
    trim_compaction(session);
}

/// `steps` 的条数 / 长度上限，但**压缩步骤优先保留**。
///
/// 顺序很重要：先把 `kind:"compaction"` 的挑出来、把其余按「最近 N 条」裁掉、
/// 再把压缩步骤按原序并回去。反过来做（先裁再挑）就只能在幸存者里找压缩步骤 ——
/// 而它恰恰是最可能被裁掉的那一类（它位于会话中段，不是最新）。
fn trim_steps(session: &mut serde_json::Value) {
    let Some(steps) = session.get_mut("steps").and_then(|v| v.as_array_mut()) else {
        return;
    };
    for step in steps.iter_mut() {
        // 专职子代理卡片（CMD-051）：`subagent` 是**结构化对象**，不能只按 `text` 截断
        // 就撒手 —— 它里面的专职提示词 / 报告各自有自己的上限，超了只裁字段、不丢对象。
        trim_subagent(step);
        let Some(text) = step.get("text").and_then(|v| v.as_str()) else {
            continue;
        };
        let limit = if is_compaction_step(step) {
            MAX_COMPACTION_STEP_CHARS
        } else {
            MAX_MESSAGE_CHARS
        };
        if text.chars().count() > limit {
            let kept: String = text.chars().take(limit).collect();
            step["text"] = serde_json::Value::String(format!("{kept}…"));
        }
    }
    let total = steps.len();
    if total <= MAX_STEPS_PER_SESSION {
        return;
    }
    let keep_regular = MAX_STEPS_PER_SESSION.saturating_sub(
        steps.iter().filter(|step| is_compaction_step(step)).count(),
    );
    let mut kept: Vec<serde_json::Value> = Vec::with_capacity(MAX_STEPS_PER_SESSION);
    let mut regular_seen = 0usize;
    let mut regular_total = 0usize;
    for step in steps.iter() {
        if !is_compaction_step(step) {
            regular_total += 1;
        }
    }
    let drop_regular = regular_total.saturating_sub(keep_regular);
    for step in steps.iter() {
        if is_compaction_step(step) {
            kept.push(step.clone());
            continue;
        }
        // 丢掉最旧的 `drop_regular` 条普通步骤，其余原序保留。
        if regular_seen < drop_regular {
            regular_seen += 1;
            continue;
        }
        regular_seen += 1;
        kept.push(step.clone());
    }
    *steps = kept;
}

/// 这一条 step 是不是压缩卡片（`{"kind":"compaction", ...}`）。
fn is_compaction_step(step: &serde_json::Value) -> bool {
    step.get("kind").and_then(serde_json::Value::as_str) == Some("compaction")
}

/// 专职子代理卡片字段上限（CMD-051，与前端 `SubagentRun` 同口径）。
const MAX_SUBAGENT_PROMPT_CHARS: usize = 4_000;
const MAX_SUBAGENT_REPORT_CHARS: usize = 8_000;
/// `subagent.steps` 最多留几条、每条多长（它是「第 N 步：Read」这种短句）。
const MAX_SUBAGENT_STEPS: usize = 60;
const MAX_SUBAGENT_STEP_CHARS: usize = 240;

/// 结构化 `subagent` 对象的收口（CMD-051）。
///
/// **只裁超限字段，绝不整段丢掉对象**：它是 `toolUse` 卡片还原专职名字 / 提示词 / 工具 /
/// 报告的唯一来源，丢了就等于「重开会话后这张卡片回到普通工具卡」。
/// 不是对象 ⇒ 直接摘掉（脏数据不该被当成卡片读回去）。
fn trim_subagent(step: &mut serde_json::Value) {
    let Some(subagent) = step.get("subagent") else {
        return;
    };
    if !subagent.is_object() {
        if let Some(obj) = step.as_object_mut() {
            obj.remove("subagent");
        }
        return;
    }
    let Some(obj) = step.get_mut("subagent").and_then(|v| v.as_object_mut()) else {
        return;
    };
    for (key, limit) in [
        ("customPrompt", MAX_SUBAGENT_PROMPT_CHARS),
        ("report", MAX_SUBAGENT_REPORT_CHARS),
        ("error", MAX_SUBAGENT_REPORT_CHARS),
    ] {
        let too_long = obj
            .get(key)
            .and_then(|v| v.as_str())
            .is_some_and(|s| s.chars().count() > limit);
        if too_long {
            let kept: String = obj[key]
                .as_str()
                .unwrap_or("")
                .chars()
                .take(limit)
                .collect();
            obj.insert(key.to_string(), serde_json::Value::String(format!("{kept}…")));
        }
    }
    if let Some(steps) = obj.get_mut("steps").and_then(|v| v.as_array_mut()) {
        for text in steps.iter_mut() {
            let too_long = text
                .as_str()
                .is_some_and(|s| s.chars().count() > MAX_SUBAGENT_STEP_CHARS);
            if too_long {
                let kept: String = text
                    .as_str()
                    .unwrap_or("")
                    .chars()
                    .take(MAX_SUBAGENT_STEP_CHARS)
                    .collect();
                *text = serde_json::Value::String(format!("{kept}…"));
            }
        }
        if steps.len() > MAX_SUBAGENT_STEPS {
            let drop = steps.len() - MAX_SUBAGENT_STEPS;
            steps.drain(0..drop);
        }
    }
}

/// 顶层 `compaction` 快照（活跃会话的最后一次压缩）保底处理。
///
/// 它由前端在 `_persist()` 时写入，恢复会话时读回来渲染卡片 / 回灌摘要。
/// 这里只做两件事：不是对象就删掉（脏数据不该被当成快照读回去）；
/// 超过上限就截断 —— **不删**，因为删掉等于「这次会话从没压缩过」。
fn trim_compaction(session: &mut serde_json::Value) {
    let Some(compaction) = session.get("compaction") else {
        return;
    };
    if !compaction.is_object() {
        session.as_object_mut().map(|object| object.remove("compaction"));
        return;
    }
    let original = compaction.to_string().chars().count();
    if original <= MAX_COMPACTION_STEP_CHARS {
        return;
    }
    // CMD-045R：以前是「按字符切掉尾巴再 `from_str` 解析」—— 截断后的 JSON 必然
    // 不合法，于是每次都走进「解析失败 ⇒ 删掉」的分支：上限一到，压缩快照就凭空消失
    // （卡片没了，恢复会话时也不再回灌摘要）。现在改为**在 JSON 内部裁字符串字段**，
    // 结构（对象 / 数组 / 数字字段）一个不动，序列化结果永远是合法对象。
    let mut value = compaction.clone();
    shrink_compaction_strings(&mut value, MAX_COMPACTION_STEP_CHARS);
    let kept = value.to_string().chars().count();
    crate::log::warn(format!(
        "[lunac-history] compaction 快照超过 {} 字，已裁短字符串字段（原本 {} 字，现 {} 字）",
        MAX_COMPACTION_STEP_CHARS, original, kept
    ));
    session["compaction"] = value;
}

/// 压缩快照里**可以裁**的字符串槽：`summary` / `focus` / `sections` 各段 / `conclusions` 各条。
///
/// 只碰这四类 —— 其余键（`elided` / `dropped` / `pointersCount` / `compactedAtMs` / `seq`）
/// 是数字，裁了会让前端统计错位，而它们本来就只有几个字符。
fn walk_compaction_strings(value: &mut serde_json::Value, f: &mut dyn FnMut(&mut String)) {
    let Some(object) = value.as_object_mut() else {
        return;
    };
    for (key, slot) in object.iter_mut() {
        match key.as_str() {
            "summary" | "focus" => {
                if let serde_json::Value::String(text) = slot {
                    f(text);
                }
            }
            "sections" => {
                if let serde_json::Value::Object(sections) = slot {
                    for text in sections.values_mut() {
                        if let serde_json::Value::String(text) = text {
                            f(text);
                        }
                    }
                }
            }
            "conclusions" => {
                if let serde_json::Value::Array(items) = slot {
                    for item in items.iter_mut() {
                        if let serde_json::Value::String(text) = item {
                            f(text);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// 把所有可裁字符串**等比例**压到合计 `budget` 字以内（每个非空槽至少留 1 字）。
fn truncate_compaction_strings(value: &mut serde_json::Value, budget: usize) {
    let mut lengths: Vec<usize> = Vec::new();
    walk_compaction_strings(value, &mut |text| {
        lengths.push(text.chars().count());
    });
    let total: usize = lengths.iter().sum();
    if total <= budget {
        return;
    }
    let mut index = 0usize;
    walk_compaction_strings(value, &mut |text| {
        let len = lengths.get(index).copied().unwrap_or(0);
        index += 1;
        if len == 0 {
            return;
        }
        let keep = if budget == 0 {
            0
        } else {
            (len.saturating_mul(budget) / total).max(1)
        };
        if keep < len {
            *text = text.chars().take(keep).collect();
        }
    });
}

/// 让压缩对象的序列化长度落到 `limit` 字以内，且**始终是合法 JSON 对象**。
///
/// 「结构开销」先量出来（字符串全清空后的编码长度 = 键名 + 数字 + 标点），剩下的预算
/// 按比例分给字符串。比例是估的（转义 / 取整都会让它略偏），所以外面套一层有界重试；
/// 真到结构自己就顶满上限的极端情况，最后把字符串清空 —— 快照变空但仍是一个对象，
/// 好过整条被删。
fn shrink_compaction_strings(value: &mut serde_json::Value, limit: usize) {
    let encoded = |v: &serde_json::Value| v.to_string().chars().count();
    if encoded(value) <= limit {
        return;
    }
    let mut probe = value.clone();
    walk_compaction_strings(&mut probe, &mut |text| text.clear());
    let mut budget = limit.saturating_sub(encoded(&probe));
    for _ in 0..8 {
        truncate_compaction_strings(value, budget);
        if encoded(value) <= limit {
            return;
        }
        budget /= 2;
    }
    walk_compaction_strings(value, &mut |text| text.clear());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lunac-history-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp root");
        dir
    }

    fn session(id: &str, updated: u64) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "title": format!("title-{id}"),
            "createdAt": 1,
            "updatedAt": updated,
            "messages": [
                {"role": "user", "content": "你好"},
                {"role": "assistant", "content": "你好呀"},
            ],
        })
    }

    #[test]
    fn upsert_load_and_delete_round_trip() {
        let root = temp_root("roundtrip");
        upsert(&root, &session("a", 10)).unwrap();
        upsert(&root, &session("b", 20)).unwrap();

        let loaded: serde_json::Value = serde_json::from_str(&load_json(&root)).unwrap();
        let items = loaded.as_array().unwrap();
        assert_eq!(items.len(), 2);
        // 按 updatedAt 降序：最近活动的 b 在前。
        assert_eq!(items[0]["id"], "b");
        assert_eq!(items[1]["id"], "a");

        // 覆盖同一 id 不会变成两条。
        let mut again = session("a", 30);
        again["title"] = serde_json::json!("updated");
        upsert(&root, &again).unwrap();
        let loaded: serde_json::Value = serde_json::from_str(&load_json(&root)).unwrap();
        let items = loaded.as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["id"], "a");
        assert_eq!(items[0]["title"], "updated");

        delete(&root, "a").unwrap();
        let loaded: serde_json::Value = serde_json::from_str(&load_json(&root)).unwrap();
        assert_eq!(loaded.as_array().unwrap().len(), 1);
        // 删除不存在的 id 是 no-op。
        delete(&root, "missing").unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 重启后「最新一条的回答丢了」的回归：两个写入方都是 load→改→upsert，
    /// 后写者若拿旧快照整份覆盖，先写者刚存的 `turns` 就会消失。
    /// `update` 必须在库里当前 payload 之上做增量修改。
    #[test]
    fn update_preserves_fields_written_after_the_snapshot_was_read() {
        let root = temp_root("update-races");
        upsert(&root, &session("s", 10)).unwrap();

        // 写入方 A（渲染进程）先读到快照，然后 B（daemon）追加了一个新轮次。
        let stale = serde_json::from_str::<serde_json::Value>(
            &session_json(&root, "s"),
        )
        .unwrap();
        update(&root, "s", |session| {
            session["turns"] = serde_json::json!([
                { "id": "turn-1", "user": "问题", "answer": "回答", "completed": true },
            ]);
        })
        .unwrap();

        // A 若用自己那份旧快照整份写回，答案就没了 —— 这正是线上现象。
        let mut overwritten = stale.clone();
        overwritten["turns"] = serde_json::json!([]);
        upsert(&root, &overwritten).unwrap();
        let after_overwrite: serde_json::Value =
            serde_json::from_str(&session_json(&root, "s")).unwrap();
        assert_eq!(
            after_overwrite["turns"].as_array().map(Vec::len),
            Some(0),
            "整份覆盖会抹掉 turns：这是被修复前的行为，仅用于说明检测有效"
        );

        // 再走一次 `update`：它读的是库里的当前值，因此不会把空 turns 当成事实。
        update(&root, "s", |session| {
            session["turns"] = serde_json::json!([
                { "id": "turn-1", "user": "问题", "answer": "回答", "completed": true },
            ]);
            session["status"] = serde_json::json!("completed");
        })
        .unwrap();
        let final_state: serde_json::Value =
            serde_json::from_str(&session_json(&root, "s")).unwrap();
        assert_eq!(
            final_state["turns"][0]["answer"], "回答",
            "update 必须在当前 payload 上改，而不是把旧快照写回去"
        );
        assert_eq!(final_state["status"], "completed");
        // 既有字段（messages）不能被 update 弄丢。
        assert_eq!(
            final_state["messages"].as_array().map(Vec::len),
            Some(2),
            "update 只改被点名的字段，其余原样保留"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 2.3-A：两个 slot 各自的收尾写状态必须严格按 session 隔离 —— chat0 收尾
    /// 不能把 chat1 的 `running` 覆盖掉，且交错写入（并发收尾）都必须成功。
    #[test]
    fn interleaved_slot_finalization_stays_isolated() {
        let root = temp_root("slot-isolation");
        let mut a = session("chat0-session", 10);
        a["status"] = serde_json::json!("running");
        let mut b = session("chat1-session", 10);
        b["status"] = serde_json::json!("running");
        upsert(&root, &a).unwrap();
        upsert(&root, &b).unwrap();

        // chat0 先结束收尾。
        touch_status(&root, "chat0-session", "completed").unwrap();
        let load = |id: &str| -> serde_json::Value {
            serde_json::from_str(&session_json(&root, id)).unwrap()
        };
        assert_eq!(load("chat0-session")["status"], "completed");
        assert_eq!(
            load("chat1-session")["status"],
            "running",
            "chat0 收尾不得清掉 chat1 的运行态"
        );

        // 两个 slot 并发收尾：busy_timeout 下都必须写成功，且互不串扰。
        let r1 = root.clone();
        let r2 = root.clone();
        let first = std::thread::spawn(move || touch_status(&r1, "chat0-session", "completed"));
        let second = std::thread::spawn(move || touch_status(&r2, "chat1-session", "completed"));
        first.join().unwrap().expect("chat0 finalize");
        second.join().unwrap().expect("chat1 finalize");
        assert_eq!(load("chat0-session")["status"], "completed");
        assert_eq!(load("chat1-session")["status"], "completed");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 2.7-A：启动 sweep / interrupt-active 必须把所有活跃态收敛为 interrupted，
    /// 已完成会话不动。
    #[test]
    fn interrupt_active_sessions_converges_live_rows_and_keeps_done_rows() {
        let root = temp_root("interrupt-active");
        for (id, status) in [
            ("s-running", "running"),
            ("s-waiting", "waiting_approval"),
            ("s-done", "completed"),
            ("s-idle", "idle"),
        ] {
            let mut item = session(id, 10);
            item["status"] = serde_json::json!(status);
            upsert(&root, &item).unwrap();
        }
        let flipped = interrupt_active_sessions(&root).unwrap();
        assert_eq!(flipped, 2, "running + waiting_approval 都要收口");
        let load = |id: &str| -> serde_json::Value {
            serde_json::from_str(&session_json(&root, id)).unwrap()
        };
        assert_eq!(load("s-running")["status"], "interrupted");
        assert_eq!(load("s-waiting")["status"], "interrupted");
        assert_eq!(load("s-done")["status"], "completed");
        assert_eq!(load("s-idle")["status"], "idle");
        // 幂等：第二次没有可收口的行。
        assert_eq!(interrupt_active_sessions(&root).unwrap(), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 坏库（断电 / 磁盘错误 / 手工改坏）不能变成「历史永久存不进去」：
    /// 旧文件挪成 `chat.db.corrupt-<stamp>`，新库照常读写。
    #[test]
    fn corrupt_chat_db_is_backed_up_and_rebuilt() {
        let root = temp_root("corrupt");
        let path = db_path(&root);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let garbage: &[u8] = b"GARBAGE-not-a-sqlite-file\x00\x01\x02";
        std::fs::write(&path, garbage).unwrap();

        // 保存一条会话：坏库应被自动重建，而不是报错退出。
        upsert(&root, &session("healed", 10)).expect("坏库必须被自动重建，而不是永久失败");

        let backups: Vec<PathBuf> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|candidate| {
                candidate
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(|name| name.starts_with("chat.db.corrupt-"))
                    .unwrap_or(false)
            })
            .collect();
        assert_eq!(backups.len(), 1, "应留下且只留下一份备份: {backups:?}");
        // 备份的是「坏掉的原始字节」，不是删掉就完事。
        assert_eq!(std::fs::read(&backups[0]).unwrap().as_slice(), garbage);

        // 新库干净可用：写入的会话能原样读回。
        let loaded: serde_json::Value = serde_json::from_str(&load_json(&root)).unwrap();
        let items = loaded.as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["id"], "healed");
        assert_eq!(items[0]["messages"][0]["content"], "你好");

        // 再写一次也不会重复备份（库已经健康）。
        upsert(&root, &session("healed", 20)).unwrap();
        let backups_after = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|candidate| {
                candidate
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(|name| name.starts_with("chat.db.corrupt-"))
                    .unwrap_or(false)
            })
            .count();
        assert_eq!(backups_after, 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn invalid_sessions_are_rejected_and_file_survives() {
        let root = temp_root("invalid");
        upsert(&root, &session("a", 10)).unwrap();
        assert!(upsert(&root, &serde_json::json!({"title": "no id"})).is_err());
        assert!(upsert(&root, &serde_json::json!([1, 2])).is_err());
        let loaded: serde_json::Value = serde_json::from_str(&load_json(&root)).unwrap();
        assert_eq!(loaded.as_array().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn list_meta_is_light_and_session_loads_one_payload() {
        let root = temp_root("meta");
        upsert(&root, &session("a", 10)).unwrap();
        upsert(&root, &session("b", 20)).unwrap();

        let meta: serde_json::Value = serde_json::from_str(&list_meta_json(&root)).unwrap();
        let rows = meta.as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["id"], "b");
        assert_eq!(rows[0]["title"], "title-b");
        assert_eq!(rows[0]["messageCount"], 2);
        // 列表只带元数据，不带 messages / steps。
        assert!(rows[0].get("messages").is_none());
        assert!(rows[0].get("steps").is_none());

        let one: serde_json::Value = serde_json::from_str(&session_json(&root, "a")).unwrap();
        assert_eq!(one["messages"].as_array().unwrap().len(), 2);
        assert_eq!(session_json(&root, "missing"), "null");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// CMD-097：历史列表元数据要带上工作区 / 状态 / 已改动文件，且老会话 / 脏数据有
    /// 安全默认值（Batch 2 起写入独立元数据列，列表只读列，不再扫 payload JSON）。
    #[test]
    fn list_meta_exposes_workspace_status_and_modified_files() {
        let root = temp_root("meta-extra");

        let mut new_session = session("new", 20);
        new_session["workspace"] = serde_json::json!(r"D:\cc\lunac-master");
        new_session["status"] = serde_json::json!("resumable");
        new_session["modifiedFiles"] = serde_json::json!([
            r"D:\cc\lunac-master\app-flutter\lib\search\chat_model.dart",
            r"D:\cc\lunac-master\docs\todo.md",
        ]);
        upsert(&root, &new_session).unwrap();

        // 老会话没有这三个键：必须给出安全默认值，而不是整行消失。
        upsert(&root, &session("legacy", 10)).unwrap();

        let meta: serde_json::Value = serde_json::from_str(&list_meta_json(&root)).unwrap();
        let rows = meta.as_array().unwrap();
        assert_eq!(rows.len(), 2);

        assert_eq!(rows[0]["id"], "new");
        assert_eq!(rows[0]["workspace"], r"D:\cc\lunac-master");
        assert_eq!(rows[0]["status"], "resumable");
        assert_eq!(
            rows[0]["modifiedFiles"],
            serde_json::json!([
                r"D:\cc\lunac-master\app-flutter\lib\search\chat_model.dart",
                r"D:\cc\lunac-master\docs\todo.md",
            ])
        );

        assert_eq!(rows[1]["id"], "legacy");
        assert_eq!(rows[1]["workspace"], "");
        assert_eq!(rows[1]["status"], "idle");
        assert_eq!(rows[1]["modifiedFiles"], serde_json::json!([]));

        // 脏数据：modifiedFiles 不是数组时退回 []，状态 / 工作区也不崩。
        let mut dirty = session("dirty", 30);
        dirty["workspace"] = serde_json::json!(123);
        dirty["status"] = serde_json::json!(null);
        dirty["modifiedFiles"] = serde_json::json!("not-an-array");
        upsert(&root, &dirty).unwrap();
        let meta: serde_json::Value = serde_json::from_str(&list_meta_json(&root)).unwrap();
        let first = &meta.as_array().unwrap()[0];
        assert_eq!(first["id"], "dirty");
        assert_eq!(first["workspace"], "123");
        assert_eq!(first["status"], "idle");
        assert_eq!(first["modifiedFiles"], serde_json::json!([]));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn legacy_json_is_imported_exactly_once() {
        let root = temp_root("legacy");
        let legacy = history_path(&root);
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        std::fs::write(
            &legacy,
            serde_json::to_string(&serde_json::json!([session("old", 5)])).unwrap(),
        )
        .unwrap();

        // 第一次读：旧 JSON 导进 SQLite。
        let loaded: serde_json::Value = serde_json::from_str(&load_json(&root)).unwrap();
        assert_eq!(loaded.as_array().unwrap().len(), 1);
        assert_eq!(loaded[0]["id"], "old");

        // 之后即使旧 JSON 还在，也不会把已删会话导回来（迁移只做一次）。
        delete(&root, "old").unwrap();
        let loaded: serde_json::Value = serde_json::from_str(&load_json(&root)).unwrap();
        assert!(loaded.as_array().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn process_steps_are_passed_through_untouched() {
        // 过程快照由前端生成，宿主不解析：upsert → load 必须逐字段不丢。
        let root = temp_root("steps");
        let mut value = session("a", 10);
        value["steps"] = serde_json::json!([
            {"kind": "thinking", "text": "先看文件"},
            {"kind": "toolUse", "name": "Edit", "id": "t1",
             "detail": r#"{"file_path":"D:\\cc\\a.dart"}"#},
            {"kind": "toolResult", "id": "t1", "text": "ok"},
        ]);
        upsert(&root, &value).unwrap();

        let loaded: serde_json::Value = serde_json::from_str(&load_json(&root)).unwrap();
        let steps = loaded[0]["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[1]["name"], "Edit");
        assert_eq!(steps[2]["text"], "ok");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// CMD-051：`toolUse` 步骤上的 `subagent` 对象必须**整段**活着穿过 `upsert` +
    /// `session_json`（重开会话后卡片靠它还原名字 / 提示词 / 工具 / 报告 / 步骤）。
    /// 同时钉住收口方向：超限字段只截断、对象不删。
    #[test]
    fn subagent_payload_on_tool_use_step_round_trips() {
        let root = temp_root("subagent-roundtrip");
        let mut value = session("s1", 10);
        let long_prompt: String = "指令".repeat(MAX_SUBAGENT_PROMPT_CHARS);
        let long_report: String = "结论".repeat(MAX_SUBAGENT_REPORT_CHARS);
        value["steps"] = serde_json::json!([
            {"kind": "toolUse", "name": "Agent", "id": "tu-7", "detail": "{\"name\":\"SQL 迁移审计\"}",
             "subagent": {
                 "taskId": "task-7",
                 "toolUseId": "tu-7",
                 "name": "SQL 迁移审计",
                 "role": "explore",
                 "description": "审计迁移脚本",
                 "customPrompt": long_prompt,
                 "allowedTools": ["Read", "Glob", "Grep"],
                 "reused": true,
                 "steps": ["第 1 步：Glob", "第 2 步：Read"],
                 "running": false,
                 "elapsedMs": 4200,
                 "partial": false,
                 "error": "",
                 "report": long_report,
                 "background": false,
             }},
            {"kind": "toolResult", "id": "tu-7", "text": "报告已并入"},
        ]);
        upsert(&root, &value).unwrap();

        let loaded: serde_json::Value = serde_json::from_str(&session_json(&root, "s1")).unwrap();
        let steps = loaded["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 2, "两条步骤都要在");
        let sub = &steps[0]["subagent"];
        assert!(sub.is_object(), "subagent 对象不能丢：{sub}");
        assert_eq!(sub["name"], "SQL 迁移审计");
        assert_eq!(sub["role"], "explore");
        assert_eq!(sub["taskId"], "task-7");
        assert_eq!(sub["toolUseId"], "tu-7");
        assert_eq!(sub["reused"], true);
        assert_eq!(sub["allowedTools"], serde_json::json!(["Read", "Glob", "Grep"]));
        assert_eq!(sub["steps"].as_array().unwrap().len(), 2);
        assert_eq!(sub["elapsedMs"], 4200);
        assert_eq!(sub["customPrompt"].as_str().unwrap().chars().count(), MAX_SUBAGENT_PROMPT_CHARS + 1,
            "超限只截断到上限（多出来的那个字符是省略号）");
        assert_eq!(sub["report"].as_str().unwrap().chars().count(), MAX_SUBAGENT_REPORT_CHARS + 1);
        assert_eq!(steps[1]["text"], "报告已并入");

        // 脏数据：`subagent` 不是对象 ⇒ 摘掉，不把非法形态读回前端。
        let mut dirty = session("s2", 10);
        dirty["steps"] = serde_json::json!([
            {"kind": "toolUse", "name": "Agent", "id": "tu-8", "subagent": "not-an-object"},
        ]);
        upsert(&root, &dirty).unwrap();
        let loaded: serde_json::Value = serde_json::from_str(&session_json(&root, "s2")).unwrap();
        assert!(
            loaded["steps"][0].get("subagent").is_none(),
            "非对象的 subagent 必须被摘掉"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// CMD-045：压缩卡片（`compaction` 快照 + `kind:"compaction"` 步骤）必须原样落盘。
    ///
    /// 三个断言对应三个真实的丢法：消息裁剪把整段等价历史换成一张卡片后卡片不见、
    /// steps 裁剪按「最近 N 条」把中段的卡片裁掉、单条消息限长把摘要掐断。
    #[test]
    fn compaction_snapshot_and_step_survive_trimming() {
        let root = temp_root("compaction-survives");
        let summary = "## Goal\n补 chat.db 的压缩快照\n## Instructions\n- 不许改 docs\n\
                       ## Discoveries\ntrim_session 会把未知字段整段丢了\n\
                       ## Accomplished\n已加保留逻辑\n## Relevant Files\n- chat_history.rs";
        let mut value = session("c1", 10);
        value["compaction"] = serde_json::json!({
            "summary": summary,
            "sections": { "goal": "补 chat.db 的压缩快照" },
            "conclusions": ["trim_session 丢字段"],
            "pointersCount": 3,
            "elided": 2,
            "dropped": 9,
            "compactedAtMs": 1_700_000_000_000u64,
            "seq": 42,
        });
        // 一张压缩卡片夹在很长的会话中段（远超 steps 上限），且它的正文长到
        // 普通消息上限（20k）都装不下。
        let long_summary = format!("{summary}\n{}", "尾注".repeat(20_000));
        let mut steps: Vec<serde_json::Value> = Vec::new();
        for i in 0..(MAX_STEPS_PER_SESSION / 2) {
            steps.push(serde_json::json!({"kind": "thinking", "text": format!("前{i}")}));
        }
        steps.push(serde_json::json!({
            "kind": "compaction",
            "text": long_summary,
            "summary": long_summary,
            "sections": {"goal": "补 chat.db 的压缩快照"},
            "conclusions": ["trim_session 丢字段"],
            "pointersCount": 3,
            "elided": 2,
            "dropped": 9,
            "compactedAtMs": 1_700_000_000_000u64,
        }));
        for i in 0..(MAX_STEPS_PER_SESSION / 2) {
            steps.push(serde_json::json!({"kind": "thinking", "text": format!("后{i}")}));
        }
        value["steps"] = serde_json::json!(steps);
        upsert(&root, &value).unwrap();

        let loaded: serde_json::Value = serde_json::from_str(&load_json(&root)).unwrap();
        let saved = &loaded[0];
        // ① 顶层快照逐字段不丢。
        let compaction = saved.get("compaction").expect("compaction 快照不能被裁掉");
        assert_eq!(compaction["seq"], 42);
        assert_eq!(compaction["pointersCount"], 3);
        assert_eq!(compaction["sections"]["goal"], "补 chat.db 的压缩快照");
        assert_eq!(compaction["conclusions"][0], "trim_session 丢字段");
        // ② 中段那张卡片仍在（没被「最近 N 条」裁掉），且正文没被 20k 截断。
        let saved_steps = saved["steps"].as_array().unwrap();
        let card = saved_steps
            .iter()
            .find(|step| step["kind"] == "compaction")
            .expect("压缩步骤必须活过 steps 裁剪");
        let card_text = card["text"].as_str().unwrap();
        assert_eq!(
            card_text.chars().count(),
            long_summary.chars().count(),
            "压缩正文不能被普通消息的 20k 上限截断"
        );
        assert!(card_text.contains("## Relevant Files"));
        // ③ steps 总量仍受上限约束（压缩步骤占 1 条，其余按最近取）。
        assert_eq!(saved_steps.len(), MAX_STEPS_PER_SESSION);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 脏快照：不是对象的 `compaction` 必须被丢掉（否则恢复时解析出一个假快照）。
    #[test]
    fn non_object_compaction_snapshot_is_dropped() {
        let root = temp_root("compaction-dirty");
        let mut value = session("c2", 10);
        value["compaction"] = serde_json::json!("这不是快照");
        upsert(&root, &value).unwrap();
        let loaded: serde_json::Value = serde_json::from_str(&load_json(&root)).unwrap();
        assert!(
            loaded[0].get("compaction").is_none(),
            "非对象快照不该被保存：{}",
            loaded[0]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// CMD-045R：超限的 `compaction` 必须**裁短字符串后留下**，而不是被删掉。
    ///
    /// 旧实现按字符切 JSON 尾巴再 `from_str`，必然解析失败 ⇒ 走「删掉」分支，
    /// 于是一到上限压缩卡片整条消失。这里直接验 trim_compaction 的产出：
    /// 仍是对象、数字字段原样、超长字符串变短、整份编码回落到上限内，且仍可解析。
    #[test]
    fn oversized_compaction_snapshot_is_shrunk_not_deleted() {
        let mut value = session("c3", 10);
        let big = "压".repeat(MAX_COMPACTION_STEP_CHARS / 2 + 1_000);
        value["compaction"] = serde_json::json!({
            "summary": big,
            "sections": {"goal": big, "discoveries": big},
            "conclusions": [big, big],
            "focus": big,
            "elided": 4,
            "dropped": 9,
            "pointersCount": 3,
            "compactedAtMs": 1_700_000_000_000i64,
            "seq": 42,
        });
        trim_compaction(&mut value);
        let compaction = value
            .get("compaction")
            .expect("超限快照必须保留，不能被删掉");
        assert!(compaction.is_object(), "保留下来的必须是 JSON 对象");
        assert_eq!(compaction["elided"], 4);
        assert_eq!(compaction["dropped"], 9);
        assert_eq!(compaction["pointersCount"], 3);
        assert_eq!(compaction["seq"], 42);
        assert_eq!(compaction["compactedAtMs"], 1_700_000_000_000i64);
        let encoded = compaction.to_string().chars().count();
        assert!(
            encoded <= MAX_COMPACTION_STEP_CHARS,
            "裁完必须回到上限内，实际 {encoded}"
        );
        assert!(
            serde_json::from_str::<serde_json::Value>(&compaction.to_string()).is_ok(),
            "裁完必须仍是合法 JSON"
        );
        let summary_len = compaction["summary"].as_str().unwrap_or("").chars().count();
        assert!(
            summary_len > 0 && summary_len < big.chars().count(),
            "summary 要变短但不能被清空，实际 {summary_len}"
        );
        let goal_len = compaction["sections"]["goal"]
            .as_str()
            .unwrap_or("")
            .chars()
            .count();
        assert!(
            goal_len > 0,
            "各段也要按比例留一部分，而不是整段清空"
        );
    }

    /// 没超限的快照必须逐字节不变（上限保护不得误伤正常数据）。
    #[test]
    fn small_compaction_snapshot_is_untouched() {
        let mut value = session("c4", 10);
        let before = serde_json::json!({
            "summary": "## Goal\n补快照",
            "sections": {"goal": "补快照"},
            "conclusions": ["结论一"],
            "elided": 1,
            "dropped": 2,
            "pointersCount": 1,
            "compactedAtMs": 1_700_000_000_000i64,
            "focus": "只补快照",
            "seq": 7,
        });
        value["compaction"] = before.clone();
        trim_compaction(&mut value);
        assert_eq!(value["compaction"], before, "正常尺寸的快照不该被动");
    }

    #[test]
    fn first_user_question_survives_message_trim() {        let root = temp_root("keep-first-question");
        let mut messages = vec![serde_json::json!({
            "role": "user",
            "content": "最早的问题：设置窗口拖不动",
        })];
        for index in 0..(MAX_MESSAGES_PER_SESSION + 4) {
            messages.push(serde_json::json!({
                "role": if index % 2 == 0 { "assistant" } else { "user" },
                "content": format!("第 {index} 条"),
            }));
        }
        let value = serde_json::json!({
            "id": "keep-first",
            "updatedAt": 1,
            "messages": messages,
        });
        upsert(&root, &value).unwrap();
        let loaded: serde_json::Value = serde_json::from_str(&load_json(&root)).unwrap();
        let messages = loaded[0]["messages"].as_array().unwrap();
        assert_eq!(messages.len(), MAX_MESSAGES_PER_SESSION);
        assert_eq!(messages[0]["content"], "最早的问题：设置窗口拖不动");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn search_uses_the_library_hierarchy_and_content_titles() {
        let root = temp_root("search-library");
        let value = serde_json::json!({
            "id": "s1",
            "title": "设置窗口拖动",
            "createdAt": 1_700_000_000_000u64,
            "updatedAt": 1_700_000_000_000u64,
            "messages": [
                {"role": "user", "content": "设置界面打开时标题栏拖不动"},
                {"role": "assistant", "content": "修好了"}
            ],
            "steps": [
                {"kind": "user", "text": "设置界面打开时标题栏拖不动"},
                {"kind": "thinking", "text": "先看搜索页的拖拽层"},
                {"kind": "toolUse", "name": "Edit", "id": "t1",
                 "detail": r#"{"file_path":"D:\\cc\\a.dart"}"#},
                {"kind": "toolResult", "id": "t1", "text": "ok"},
                {"kind": "assistant", "text": "修好了"}
            ],
        });
        upsert(&root, &value).unwrap();
        let text = search_text(&root, "拖不动", 10);
        assert!(text.contains("设置界面打开时标题栏拖不动"));
        assert!(text.contains("### "));
        assert!(!text.contains("任务 1"), "标题不得再用任务编号：{text}");
        // 标签过滤：同一套库、同一套四层路径。
        let tags = crate::library::extract_tags("设置界面打开时标题栏拖不动");
        let filtered = search_text_filtered(&root, "", &tags, None, None, None, 10);
        assert!(filtered.contains("设置界面打开时标题栏拖不动"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn search_scope_can_include_checkpoints_alongside_chat() {
        let root = temp_root("search-checkpoint-scope");
        let value = serde_json::json!({
            "id": "s1",
            "title": "长程迁移",
            "createdAt": 1_700_000_000_000u64,
            "updatedAt": 1_700_000_000_000u64,
            "messages": [{"role": "user", "content": "迁移时保留旧检查点"}],
        });
        upsert(&root, &value).unwrap();
        crate::library::archive_checkpoint(
            &root,
            "s1",
            "长程迁移",
            "压缩归档",
            "## Goal\n迁移时保留旧检查点",
            &[],
            None,
        )
        .unwrap();

        let chat_only = search_text_filtered_in(
            &root,
            "旧检查点",
            &[],
            None,
            None,
            None,
            10,
            SearchScope::Chat,
        );
        assert!(!chat_only.contains("[checkpoint]"), "{chat_only}");
        let all = search_text_filtered_in(
            &root,
            "旧检查点",
            &[],
            None,
            None,
            None,
            10,
            SearchScope::All,
        );
        assert!(all.contains("[checkpoint]"), "all 必须并列返回情景卡片：{all}");
        let explicit = search_text_filtered_in(
            &root,
            "旧检查点",
            &[],
            None,
            None,
            None,
            10,
            SearchScope::Checkpoint,
        );
        assert!(explicit.contains("[checkpoint]"), "{explicit}");
        assert!(SearchScope::parse(Some("bogus")).is_err());
        assert_eq!(SearchScope::parse(None).unwrap(), SearchScope::All);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn long_messages_and_sessions_are_trimmed() {
        let root = temp_root("trim");
        let messages: Vec<serde_json::Value> = (0..(MAX_MESSAGES_PER_SESSION + 5))
            .map(|index| {
                serde_json::json!({
                    "role": "user",
                    "content": format!("{index}-{}", "x".repeat(10)),
                })
            })
            .collect();
        let long: String = "y".repeat(MAX_MESSAGE_CHARS + 100);
        let mut value = serde_json::json!({
            "id": "long",
            "updatedAt": 1,
            "messages": messages,
        });
        value["messages"].as_array_mut().unwrap().push(serde_json::json!({
            "role": "assistant",
            "content": long,
        }));
        upsert(&root, &value).unwrap();

        let loaded: serde_json::Value = serde_json::from_str(&load_json(&root)).unwrap();
        let messages = loaded[0]["messages"].as_array().unwrap();
        assert_eq!(messages.len(), MAX_MESSAGES_PER_SESSION);
        let last = messages.last().unwrap()["content"].as_str().unwrap();
        assert!(last.ends_with('…'));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Stage 3B（CMD-089）：保存会话顺手巩固 `ep:<id>`；删除会话干净摘除，0 悬空边。
    #[test]
    fn session_save_and_delete_keep_mind_graph_in_sync() {
        let root = temp_root("mind-sync");
        // 自举演进开关打开，保存会话才会写认知快照。
        crate::chat_settings::save_patch(&root, &serde_json::json!({"selfEvolve": true}))
            .unwrap();
        let mut value = session("mind-1", 10);
        value["workspace"] = serde_json::json!("D:\\work\\proj");
        value["steps"] = serde_json::json!([
            {"kind": "user", "text": "修复构建"},
            {"kind": "toolUse", "name": "Read", "detail": "{}"},
            {"kind": "toolUse", "name": "Edit", "detail": "{}"},
            {"kind": "toolUse", "name": "Grep", "detail": "{}"},
            {"kind": "assistant", "text": "已完成"}
        ]);
        upsert(&root, &value).unwrap();

        let db = crate::library::db_path(&root);
        let conn = rusqlite::Connection::open(&db).unwrap();
        let episode: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM mind_nodes WHERE id = 'ep:mind-1' AND kind = 'episode'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(episode, 1, "保存会话必须巩固出 ep:<id>");
        let used: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM mind_edges WHERE src_id = 'ep:mind-1' AND kind = 'used_tool'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(used, 3);
        drop(conn);

        delete(&root, "mind-1").unwrap();
        let conn = rusqlite::Connection::open(&db).unwrap();
        let remaining: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM mind_nodes WHERE substr(id, 1, 3) = 'ep:'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 0, "删除会话必须摘除 episode 节点");
        let dangling: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM mind_edges
                  WHERE src_id NOT IN (SELECT id FROM mind_nodes)
                     OR dst_id NOT IN (SELECT id FROM mind_nodes)",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(dangling, 0, "删除后不得留下悬空边");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 「自举演进」开关真正生效：关着时保存会话不写待审建议，打开后才写。
    #[test]
    fn self_evolve_switch_gates_automatic_mind_consolidation() {
        let root = temp_root("self-evolve-gate");
        assert!(
            !crate::chat_settings::load(&root).self_evolve,
            "自举演进默认关闭"
        );

        let mut value = session("evolve-1", 10);
        value["workspace"] = serde_json::json!("D:\\work\\proj");
        value["steps"] = serde_json::json!([
            {"kind": "user", "text": "发布脚本失败了，重来一次"},
            {"kind": "toolUse", "name": "Read", "detail": "{}"},
            {"kind": "toolResult", "text": "error: not found"},
            {"kind": "toolUse", "name": "Edit", "detail": "{}"},
            {"kind": "toolResult", "text": "ok"},
            {"kind": "assistant", "text": "已修复发布脚本"}
        ]);
        upsert(&root, &value).unwrap();

        let db = crate::library::db_path(&root);
        let conn = rusqlite::Connection::open(&db).unwrap();
        // 开关关着时认知图**一次都没被打开过**（`run_derivations` 在 self_evolve 处
        // 早退），所以 `mind_proposals` 表干脆还不存在 —— 那是「0 条待审建议」的另一种
        // 形态，不是失败。表存在才真正数行。
        let count_if_exists = |conn: &rusqlite::Connection, table: &str, sql: &str| -> i64 {
            let exists: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                    params![table],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            if exists == 0 {
                return 0;
            }
            conn.query_row(sql, [], |row| row.get(0)).unwrap()
        };
        let pending = count_if_exists(
            &conn,
            "mind_proposals",
            "SELECT COUNT(*) FROM mind_proposals WHERE status = 'pending'",
        );
        assert_eq!(pending, 0, "开关关着时不得写待审建议");
        let episodes = count_if_exists(
            &conn,
            "mind_nodes",
            "SELECT COUNT(*) FROM mind_nodes WHERE substr(id, 1, 3) = 'ep:'",
        );
        assert_eq!(episodes, 0, "开关关着时不做认知巩固");

        crate::chat_settings::save_patch(&root, &serde_json::json!({"selfEvolve": true}))
            .unwrap();
        upsert(&root, &value).unwrap();
        let pending: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM mind_proposals WHERE status = 'pending'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(pending, 1, "开关打开后保存会话必须写出一条待审建议");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 一键提炼的输入：`recent_sessions` 只返回最近 N 条（按 `updatedAt` 降序）。
    #[test]
    fn recent_sessions_returns_the_newest_n_payloads() {
        let root = temp_root("recent-sessions");
        for (id, updated) in [("a", 10u64), ("b", 20), ("c", 30)] {
            upsert(&root, &session(id, updated)).unwrap();
        }
        let recent = recent_sessions(&root, 2);
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0]["id"], serde_json::json!("c"));
        assert_eq!(recent[1]["id"], serde_json::json!("b"));
        assert!(recent_sessions(&root, 0).is_empty(), "0 条即空");
        assert_eq!(recent_sessions(&root, 99).len(), 3, "少于上限时返回全部");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Batch 2 · 需求 4：老库（`sessions` 表只有旧 5 列）自动补独立元数据列并回填；
    /// `list_meta_json` 此后只读独立列，脏 payload 不会拖垮迁移或列表。
    #[test]
    fn chat_history_migrates_legacy_schema_and_backfills_meta_columns() {
        let root = temp_root("legacy-schema-migration");
        let path = db_path(&root);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                r#"
                CREATE TABLE sessions (
                    id         TEXT PRIMARY KEY,
                    title      TEXT NOT NULL DEFAULT '',
                    created_at INTEGER NOT NULL DEFAULT 0,
                    updated_at INTEGER NOT NULL DEFAULT 0,
                    payload    TEXT NOT NULL
                );
                CREATE INDEX sessions_updated ON sessions(updated_at DESC);
                CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                "#,
            )
            .unwrap();
            let payload = serde_json::json!({
                "id": "old",
                "title": "old",
                "createdAt": 1,
                "updatedAt": 10,
                "messages": [
                    {"role": "user", "content": "q1"},
                    {"role": "assistant", "content": "a1"},
                    {"role": "user", "content": "q2"}
                ],
                "workspace": "D:\\work\\proj",
                "status": "running",
                "modifiedFiles": ["D:\\work\\proj\\a.rs", "D:\\work\\proj\\b.rs"]
            })
            .to_string();
            conn.execute(
                "INSERT INTO sessions(id, title, created_at, updated_at, payload)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params!["old", "old", 1i64, 10i64, payload],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO sessions(id, title, created_at, updated_at, payload)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params!["corrupt", "corrupt", 1i64, 5i64, "{not valid json"],
            )
            .unwrap();
        }

        let meta: serde_json::Value = serde_json::from_str(&list_meta_json(&root)).unwrap();
        let rows = meta.as_array().unwrap();
        assert_eq!(rows.len(), 2, "迁移不能让整库消失: {meta}");
        let old = rows.iter().find(|row| row["id"] == "old").unwrap();
        assert_eq!(old["messageCount"], 3);
        assert_eq!(old["workspace"], "D:\\work\\proj");
        assert_eq!(old["status"], "running");
        assert_eq!(
            old["modifiedFiles"],
            serde_json::json!(["D:\\work\\proj\\a.rs", "D:\\work\\proj\\b.rs"])
        );
        let corrupt = rows.iter().find(|row| row["id"] == "corrupt").unwrap();
        assert_eq!(corrupt["messageCount"], 0);
        assert_eq!(corrupt["workspace"], "");
        assert_eq!(corrupt["status"], "idle");
        assert_eq!(corrupt["modifiedFiles"], serde_json::json!([]));

        // 独立列真的建出来了，且一次性回填标记已写入（下次开库不再全表扫描）。
        let conn = Connection::open(&path).unwrap();
        let mut stmt = conn.prepare("PRAGMA table_info(sessions)").unwrap();
        let columns: Vec<String> = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .flatten()
            .collect();
        for column in ["message_count", "workspace", "status", "modified_files"] {
            assert!(columns.contains(&column.to_string()), "缺少列 {column}: {columns:?}");
        }
        let marker: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM meta WHERE key = 'meta_columns_backfilled'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(marker, 1);

        // `list_meta_json` 直接读独立列：只改 payload 不改列，列表仍返回列里的值。
        conn.execute(
            "UPDATE sessions SET payload = json_set(payload, '$.workspace', 'CORRUPTED') WHERE id = 'old'",
            [],
        )
        .unwrap();
        let meta: serde_json::Value = serde_json::from_str(&list_meta_json(&root)).unwrap();
        let old = meta
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == "old")
            .unwrap();
        assert_eq!(old["workspace"], "D:\\work\\proj");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Batch 2 · 需求 4：新库开启 WAL + auto_vacuum=INCREMENTAL，并复用常驻连接。
    #[test]
    fn chat_history_uses_wal_incremental_vacuum_and_pooled_connection() {
        let root = temp_root("wal-auto-vacuum-pool");
        upsert(&root, &session("s", 10)).unwrap();
        let db = db_path(&root);
        let conn = Connection::open(&db).unwrap();
        let journal: String = conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .unwrap();
        assert_eq!(journal.to_ascii_lowercase(), "wal");
        let auto_vacuum: i64 = conn
            .query_row("PRAGMA auto_vacuum", [], |row| row.get(0))
            .unwrap();
        assert_eq!(auto_vacuum, 2, "auto_vacuum 必须是 INCREMENTAL(2)");
        drop(conn);

        let first = {
            let guard = pooled_connection(&root).unwrap();
            &*guard as *const Connection
        };
        let second = {
            let guard = pooled_connection(&root).unwrap();
            &*guard as *const Connection
        };
        assert_eq!(first, second, "同一数据根必须复用同一条常驻连接");

        delete(&root, "s").unwrap();
        let conn = Connection::open(&db).unwrap();
        let still_incremental: i64 = conn
            .query_row("PRAGMA auto_vacuum", [], |row| row.get(0))
            .unwrap();
        assert_eq!(still_incremental, 2);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Batch 2 · 需求 3：`delete` 级联清理双快照 / 检查点文件 / tool-outputs /
    /// subagent 镜像 / turn-journal 行，不误伤别的会话，并执行 incremental_vacuum。
    #[test]
    fn chat_history_delete_cascades_all_session_artifacts() {
        let root = temp_root("delete-cascade");
        let id = "sess_del";
        upsert(&root, &session(id, 10)).unwrap();
        upsert(&root, &session("sess_keep", 20)).unwrap();

        let artifact_files = vec![
            root.join("cache/checkpoints").join(id).join("snapshots/turn-1.json"),
            root.join("cache/tool-outputs").join(id).join("tool.log"),
            root.join("cache/tool-outputs/agent-main").join(id).join("tool.log"),
            root.join("cache/subagent-sessions").join(id).join("mirror.json"),
            root.join("plugin-data/ai/tasks/sessions").join(id).join("old.json"),
            root.join("state/checkpoints")
                .join(format!("1700000000000-{id}.json")),
            root.join("state/checkpoints/agent-main")
                .join(format!("1700000000001-{id}.json")),
        ];
        let keep_checkpoint = root
            .join("state/checkpoints")
            .join("1700000000002-sess_keep.json");
        let keep_snapshot = root.join("cache/checkpoints/sess_keep/turn-1.json");
        for file in artifact_files
            .iter()
            .chain(std::iter::once(&keep_checkpoint))
            .chain(std::iter::once(&keep_snapshot))
        {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "{}").unwrap();
        }

        let journal = turn_journal::Journal::open(&db_path(&root)).expect("open journal");
        journal.begin_run("run-del", id, 1, "{}").unwrap();
        journal.begin_run("run-keep", "sess_keep", 1, "{}").unwrap();

        delete(&root, id).unwrap();

        assert_eq!(session_json(&root, id), "null", "会话行必须删除");
        assert_ne!(session_json(&root, "sess_keep"), "null", "别的会话不受影响");
        for file in &artifact_files {
            assert!(!file.exists(), "{} 应随会话删除被清理", file.display());
        }
        assert!(keep_checkpoint.exists(), "别的会话检查点不得误删");
        assert!(keep_snapshot.exists(), "别的会话快照不得误删");
        assert!(journal.run_record("run-del").unwrap().is_none());
        assert!(journal.run_record("run-keep").unwrap().is_some());

        // 幂等重试：DB 行已经不在，但残留目录仍应被清理掉。
        let orphan = root.join("cache/checkpoints").join(id);
        std::fs::create_dir_all(&orphan).unwrap();
        std::fs::write(orphan.join("leftover.json"), "{}").unwrap();
        delete(&root, id).unwrap();
        assert!(!orphan.exists(), "删除不存在的 DB 行时仍应清掉残留目录");
        let _ = std::fs::remove_dir_all(&root);
    }
}
