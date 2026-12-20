/**
 * Telegram 独立插件框架（Batch 4）：只有骨架、设置与 `noforwards` 边界。
 *
 * 设计取舍：
 *   · **不做账户管理界面** —— 未授权时只摆一张极简授权表单，预留
 *     `api_id` / `api_hash` / 手机号 / 验证码 / 2FA 配置；凭据是空的就老实
 *     说「待配置 Telegram api_id / api_hash」，绝不放假数据假装连上了。
 *   · 三栏骨架照 Telegram 的形状：左栏频道 / 群组 + 全局搜索，中栏消息流 +
 *     类型筛选（频道 / 消息 / 音频 / 视频 / 图片 / 文件），右栏独立设置面板。
 *   · **`noforwards` 是硬边界** —— 受保护 / 未公开频道在类型和 UI 上都被显式
 *     标出，下载按钮直接锁死并写明「受保护频道禁止下载」；不是「点了才报错」。
 *   · 全程零外部依赖、零硬编码色值（样式见 `styles/music.css` 的
 *     `.lunac-telegram*` 区块，只用 `--lunac-*` token）。
 */

import { useMemo, useState } from "react";

/** 消息流筛选项：频道 = 频道身份的消息，其余按附件类型分。 */
export type TelegramFilter = "channel" | "message" | "audio" | "video" | "image" | "file";

export const TELEGRAM_FILTERS: ReadonlyArray<{ id: TelegramFilter; label: string }> = [
  { id: "channel", label: "频道" },
  { id: "message", label: "消息" },
  { id: "audio", label: "音频" },
  { id: "video", label: "视频" },
  { id: "image", label: "图片" },
  { id: "file", label: "文件" },
];

/** 授权表单：只留 Telegram 自己要求的五个字段，不做多账户管理。 */
export interface TelegramCredentials {
  apiId: string;
  apiHash: string;
  phone: string;
  code: string;
  password: string;
}

export const EMPTY_TELEGRAM_CREDENTIALS: TelegramCredentials = {
  apiId: "",
  apiHash: "",
  phone: "",
  code: "",
  password: "",
};

export interface TelegramPeer {
  id: string;
  title: string;
  kind: "channel" | "group";
  /** 受保护 / 未公开频道：禁止转发与保存。 */
  noforwards?: boolean;
  unread?: number;
}

export interface TelegramAttachment {
  kind: "audio" | "video" | "image" | "file";
  name: string;
  /** 字节数；未知时省略，界面上就不显示大小，不编数字。 */
  bytes?: number;
}

export interface TelegramMessage {
  id: string;
  peerId: string;
  author: string;
  text: string;
  /** 时间戳（毫秒）。 */
  at?: number;
  attachments?: TelegramAttachment[];
}

export interface TelegramSettings {
  /** 自定义下载路径，空串 = 还没选。 */
  downloadPath: string;
  /** 按类型分子目录（音频 / 视频 / 图片 / 文件）。 */
  splitByKind: boolean;
  /** 缓存上限（MB）。 */
  cacheLimitMb: number;
  /** 并发下载数。 */
  concurrency: number;
}

export const DEFAULT_TELEGRAM_SETTINGS: TelegramSettings = {
  downloadPath: "",
  splitByKind: true,
  cacheLimitMb: 1024,
  concurrency: 2,
};

/** 授权状态：这里只描述「有没有真的连上」，没有本地假连接。 */
export type TelegramAuthStage = "unconfigured" | "pending" | "authorized";

export interface TelegramWindowProps {
  /** 由宿主注入的授权状态；缺省 = 未配置凭据。 */
  stage?: TelegramAuthStage;
  credentials?: Partial<TelegramCredentials>;
  peers?: TelegramPeer[];
  messages?: TelegramMessage[];
  settings?: Partial<TelegramSettings>;
  onAuthorize?: (credentials: TelegramCredentials) => void;
  onLogout?: () => void;
  onSaveSettings?: (settings: TelegramSettings) => void;
  onDownload?: (message: TelegramMessage) => void;
}

export interface TelegramDownloadState {
  blocked: boolean;
  /** 界面文案：受保护频道直接写死原因，不给「试试看」。 */
  reason: string;
}

/**
 * `noforwards` 边界：受保护频道里的消息一律禁止下载 —— 这是 Telegram 自己的
 * 限制，不是我们的偏好，所以判定放在纯函数里，UI 与单测共用同一个出口。
 */
export function telegramDownloadState(
  message: TelegramMessage,
  peer: TelegramPeer | undefined,
): TelegramDownloadState {
  if (peer?.noforwards) {
    return { blocked: true, reason: "受保护频道禁止下载" };
  }
  if (!message.attachments || message.attachments.length === 0) {
    return { blocked: true, reason: "该消息没有可下载附件" };
  }
  return { blocked: false, reason: "" };
}

/** 中栏筛选：「频道」看消息所在 peer 的身份，其余看附件类型。 */
export function filterTelegramMessages(
  messages: readonly TelegramMessage[],
  filter: TelegramFilter,
  query = "",
  peers: readonly TelegramPeer[] = [],
): TelegramMessage[] {
  const keyword = query.trim().toLowerCase();
  const kindById = new Map(peers.map((peer) => [peer.id, peer.kind]));
  return messages.filter((message) => {
    if (filter === "channel") {
      if (kindById.get(message.peerId) !== "channel") {
        return false;
      }
    } else if (filter === "message") {
      // 纯消息 = 没有任何附件。
      if ((message.attachments ?? []).length > 0) {
        return false;
      }
    } else if (!(message.attachments ?? []).some((item) => item.kind === filter)) {
      return false;
    }
    if (!keyword) {
      return true;
    }
    return (
      message.text.toLowerCase().includes(keyword) ||
      message.author.toLowerCase().includes(keyword) ||
      (message.attachments ?? []).some((item) => item.name.toLowerCase().includes(keyword))
    );
  });
}

/** 左栏频道的未读徽标：0 不显示，避免一排「0」。 */
export function telegramUnreadLabel(peer: TelegramPeer): string {
  const unread = peer.unread ?? 0;
  return unread > 0 ? String(unread) : "";
}

function IconLock() {
  return (
    <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <rect x="5" y="11" width="14" height="9" rx="2" />
      <path d="M8 11V8a4 4 0 0 1 8 0v3" />
    </svg>
  );
}

function IconDownload() {
  return (
    <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M12 4v10" />
      <path d="M8 11l4 4 4-4" />
      <path d="M5 19h14" />
    </svg>
  );
}

const KIND_LABEL: Record<TelegramAttachment["kind"], string> = {
  audio: "音频",
  video: "视频",
  image: "图片",
  file: "文件",
};

function attachmentMeta(attachment: TelegramAttachment): string {
  const size =
    typeof attachment.bytes === "number" && attachment.bytes > 0
      ? ` · ${Math.max(1, Math.round(attachment.bytes / 1024))} KB`
      : "";
  return `${KIND_LABEL[attachment.kind]}${size}`;
}

/**
 * 授权表单：未拿到凭据时**只显示表单 + 一句「待配置」**。
 * 输入框都是本地态，提交时才把五个字段一起交给宿主（本插件自己不连网）。
 */
function TelegramAuthForm({
  stage,
  initial,
  onAuthorize,
}: {
  stage: TelegramAuthStage;
  initial: Partial<TelegramCredentials>;
  onAuthorize?: (credentials: TelegramCredentials) => void;
}) {
  const [draft, setDraft] = useState<TelegramCredentials>({
    ...EMPTY_TELEGRAM_CREDENTIALS,
    ...initial,
  });
  const configured = draft.apiId.trim().length > 0 && draft.apiHash.trim().length > 0;
  const patch = (key: keyof TelegramCredentials) => (value: string) =>
    setDraft((current) => ({ ...current, [key]: value }));

  if (stage === "pending") {
    // 凭据已提交、宿主还没回话：把进度讲清楚，不放行重复提交。
    return (
      <section className="lunac-telegram__auth" aria-label="Telegram 授权" data-testid="telegram-auth">
        <h2 className="lunac-telegram__auth-title">Telegram</h2>
        <p className="lunac-telegram__auth-hint" data-testid="telegram-auth-hint">
          已提交凭据，等待 Telegram 完成授权…
        </p>
        <p className="lunac-telegram__auth-note">
          授权结果由宿主回报；这一步完成之前不会显示频道列表。
        </p>
      </section>
    );
  }

  return (
    <section className="lunac-telegram__auth" aria-label="Telegram 授权" data-testid="telegram-auth">
      <h2 className="lunac-telegram__auth-title">Telegram</h2>
      <p className="lunac-telegram__auth-hint" data-testid="telegram-auth-hint">
        {configured ? "凭据已填写，提交后由宿主发起授权。" : "待配置 Telegram api_id / api_hash"}
      </p>
      <p className="lunac-telegram__auth-note">
        凭据只交给本地宿主保存，插件自身不联网、不落盘。没有凭据时不会假装已连接。
      </p>
      <div className="lunac-telegram__auth-form">
        <label className="lunac-telegram__field">
          <span>api_id</span>
          <input
            aria-label="Telegram api_id"
            inputMode="numeric"
            spellCheck={false}
            value={draft.apiId}
            onChange={(event) => patch("apiId")(event.target.value)}
          />
        </label>
        <label className="lunac-telegram__field">
          <span>api_hash</span>
          <input
            aria-label="Telegram api_hash"
            type="password"
            spellCheck={false}
            autoComplete="off"
            value={draft.apiHash}
            onChange={(event) => patch("apiHash")(event.target.value)}
          />
        </label>
        <label className="lunac-telegram__field">
          <span>手机号</span>
          <input
            aria-label="Telegram 手机号"
            inputMode="tel"
            spellCheck={false}
            value={draft.phone}
            onChange={(event) => patch("phone")(event.target.value)}
          />
        </label>
        <label className="lunac-telegram__field">
          <span>验证码</span>
          <input
            aria-label="Telegram 验证码"
            inputMode="numeric"
            spellCheck={false}
            value={draft.code}
            onChange={(event) => patch("code")(event.target.value)}
          />
        </label>
        <label className="lunac-telegram__field">
          <span>两步验证密码（2FA，可留空）</span>
          <input
            aria-label="Telegram 两步验证密码"
            type="password"
            spellCheck={false}
            autoComplete="off"
            value={draft.password}
            onChange={(event) => patch("password")(event.target.value)}
          />
        </label>
      </div>
      <button
        type="button"
        className="lunac-telegram__btn"
        disabled={!configured}
        onClick={() => onAuthorize?.(draft)}
      >
        提交授权
      </button>
    </section>
  );
}

/** 右栏独立设置面板：下载路径、分子目录、缓存上限、并发数、退出登录。 */
function TelegramSettingsPanel({
  settings,
  onChange,
  onLogout,
  onClose,
}: {
  settings: TelegramSettings;
  onChange: (patch: Partial<TelegramSettings>) => void;
  onLogout?: () => void;
  onClose: () => void;
}) {
  return (
    <aside className="lunac-telegram__settings" aria-label="Telegram 设置" data-testid="telegram-settings">
      <header className="lunac-telegram__settings-head">
        <h3>设置</h3>
        <button type="button" className="lunac-telegram__icon-btn" aria-label="关闭设置" onClick={onClose}>
          <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" aria-hidden="true">
            <path d="M6 6l12 12M18 6L6 18" />
          </svg>
        </button>
      </header>
      <label className="lunac-telegram__field">
        <span>自定义下载路径</span>
        <input
          aria-label="Telegram 下载路径"
          spellCheck={false}
          placeholder="留空则用默认下载目录"
          value={settings.downloadPath}
          onChange={(event) => onChange({ downloadPath: event.target.value })}
        />
      </label>
      <label className="lunac-telegram__switch">
        <input
          type="checkbox"
          aria-label="按类型分子目录"
          checked={settings.splitByKind}
          onChange={(event) => onChange({ splitByKind: event.target.checked })}
        />
        <span>按类型分子目录（音频 / 视频 / 图片 / 文件）</span>
      </label>
      <label className="lunac-telegram__field">
        <span>缓存上限（MB）</span>
        <input
          aria-label="Telegram 缓存上限"
          inputMode="numeric"
          value={String(settings.cacheLimitMb)}
          onChange={(event) => onChange({ cacheLimitMb: Number.parseInt(event.target.value, 10) || 0 })}
        />
      </label>
      <label className="lunac-telegram__field">
        <span>并发下载数</span>
        <input
          aria-label="Telegram 并发下载数"
          inputMode="numeric"
          value={String(settings.concurrency)}
          onChange={(event) => onChange({ concurrency: Number.parseInt(event.target.value, 10) || 0 })}
        />
      </label>
      <button type="button" className="lunac-telegram__btn lunac-telegram__btn--danger" onClick={onLogout}>
        退出登录
      </button>
    </aside>
  );
}

export function TelegramWindow({
  stage = "unconfigured",
  credentials,
  peers = [],
  messages = [],
  settings: settingsProp,
  onAuthorize,
  onLogout,
  onSaveSettings,
  onDownload,
}: TelegramWindowProps) {
  const [filter, setFilter] = useState<TelegramFilter>("message");
  const [query, setQuery] = useState("");
  const [activePeerId, setActivePeerId] = useState("");
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settings, setSettings] = useState<TelegramSettings>({
    ...DEFAULT_TELEGRAM_SETTINGS,
    ...settingsProp,
  });

  const peerById = useMemo(() => new Map(peers.map((peer) => [peer.id, peer])), [peers]);
  const visiblePeers = useMemo(() => {
    const keyword = query.trim().toLowerCase();
    if (!keyword) {
      return peers;
    }
    return peers.filter((peer) => peer.title.toLowerCase().includes(keyword));
  }, [peers, query]);
  const visibleMessages = useMemo(() => {
    const scoped = activePeerId
      ? messages.filter((message) => message.peerId === activePeerId)
      : messages;
    return filterTelegramMessages(scoped, filter, query, peers);
  }, [activePeerId, filter, messages, peers, query]);

  const patchSettings = (patch: Partial<TelegramSettings>) => {
    setSettings((current) => {
      const next = { ...current, ...patch };
      onSaveSettings?.(next);
      return next;
    });
  };

  // 未授权：只给一张极简授权表单，没有频道列表也没有假消息。
  if (stage !== "authorized") {
    return (
      <section className="lunac-telegram" aria-label="Telegram" data-testid="telegram-window" data-stage={stage}>
        <TelegramAuthForm stage={stage} initial={credentials ?? {}} onAuthorize={onAuthorize} />
      </section>
    );
  }

  return (
    <section className="lunac-telegram" aria-label="Telegram" data-testid="telegram-window" data-stage={stage}>
      <nav className="lunac-telegram__rail" aria-label="频道与群组">
        <input
          className="lunac-telegram__search"
          type="search"
          aria-label="搜索频道或消息"
          placeholder="搜索频道 / 消息"
          spellCheck={false}
          value={query}
          onChange={(event) => setQuery(event.target.value)}
        />
        <ul className="lunac-telegram__peers" data-testid="telegram-peers">
          {visiblePeers.map((peer) => (
            <li key={peer.id}>
              <button
                type="button"
                className="lunac-telegram__peer"
                aria-pressed={activePeerId === peer.id}
                data-active={activePeerId === peer.id ? "true" : "false"}
                onClick={() => setActivePeerId(activePeerId === peer.id ? "" : peer.id)}
              >
                <span className="lunac-telegram__peer-title">{peer.title}</span>
                {peer.noforwards ? (
                  <span className="lunac-telegram__lock" title="受保护频道">
                    <IconLock />
                  </span>
                ) : null}
                <span className="lunac-telegram__peer-unread">{telegramUnreadLabel(peer)}</span>
              </button>
            </li>
          ))}
        </ul>
      </nav>

      <main className="lunac-telegram__stream" aria-label="消息流">
        <header className="lunac-telegram__filters" role="tablist" aria-label="消息类型筛选">
          {TELEGRAM_FILTERS.map((item) => (
            <button
              key={item.id}
              type="button"
              role="tab"
              aria-selected={filter === item.id}
              className="lunac-telegram__filter"
              data-active={filter === item.id ? "true" : "false"}
              onClick={() => setFilter(item.id)}
            >
              {item.label}
            </button>
          ))}
          <span className="lunac-telegram__spacer" />
          <button
            type="button"
            className="lunac-telegram__icon-btn"
            aria-label="Telegram 设置"
            aria-pressed={settingsOpen}
            onClick={() => setSettingsOpen((open) => !open)}
          >
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
              <circle cx="12" cy="12" r="3" />
              <path d="M12 3v3M12 18v3M3 12h3M18 12h3M5.6 5.6l2.1 2.1M16.3 16.3l2.1 2.1M18.4 5.6l-2.1 2.1M7.7 16.3l-2.1 2.1" />
            </svg>
          </button>
        </header>
        <ul className="lunac-telegram__messages" data-testid="telegram-messages">
          {visibleMessages.map((message) => {
            const peer = peerById.get(message.peerId);
            const download = telegramDownloadState(message, peer);
            return (
              <li key={message.id} className="lunac-telegram__message" data-testid="telegram-message">
                <div className="lunac-telegram__message-head">
                  <span className="lunac-telegram__message-author">{message.author}</span>
                  {peer?.noforwards ? (
                    <span className="lunac-telegram__lock" data-testid="telegram-noforwards">
                      <IconLock />
                    </span>
                  ) : null}
                  <span className="lunac-telegram__spacer" />
                  <button
                    type="button"
                    className="lunac-telegram__icon-btn"
                    aria-label={download.blocked ? "下载已锁定" : "下载附件"}
                    disabled={download.blocked}
                    title={download.blocked ? download.reason : "下载附件"}
                    data-locked={download.blocked ? "true" : "false"}
                    onClick={() => onDownload?.(message)}
                  >
                    {download.blocked ? <IconLock /> : <IconDownload />}
                  </button>
                </div>
                <p className="lunac-telegram__message-text">{message.text}</p>
                {(message.attachments ?? []).map((attachment) => (
                  <span key={attachment.name} className="lunac-telegram__attachment">
                    {attachment.name}
                    <span className="lunac-telegram__attachment-meta">
                      {attachmentMeta(attachment)}
                    </span>
                  </span>
                ))}
                {download.blocked ? (
                  <span className="lunac-telegram__lock-note" data-testid="telegram-lock-note">
                    {download.reason}
                  </span>
                ) : null}
              </li>
            );
          })}
        </ul>
      </main>

      {settingsOpen ? (
        <TelegramSettingsPanel
          settings={settings}
          onChange={patchSettings}
          onLogout={onLogout}
          onClose={() => setSettingsOpen(false)}
        />
      ) : null}
    </section>
  );
}
