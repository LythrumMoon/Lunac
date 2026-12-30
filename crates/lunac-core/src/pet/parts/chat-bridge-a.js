// ── 气泡（AI 回复 / 主动搭话）：say / say-delta / say-done / say-error ──
var bubbleText = '';
var bubbleTimer = 0;
var bubbleTickTimer = 0;
// 打字机速度：`speechRate` 1..4（v1 同字段），28ms/字是 rate=2 的基准。
function typeDelay() {
  var rate = Number(cfg && cfg.speechRate);
  if (!isFinite(rate) || rate <= 0) rate = 2;
  rate = Math.max(1, Math.min(4, rate));
  return Math.max(6, Math.round(28 * 2 / rate));
}
/// 气泡三区上长布局（Batch 20）：形象（`#stage`）与对话栏（`#chatbar`）永远贴底，
/// 气泡只占它们**上方**那条带（`top:8px`，高度上限 260px，超出就在气泡里滚）。
/// 气泡高度一变就上报 `pet-bubble-resize`，宿主据此把窗口**底边不动地向上长高**
/// —— 多出来的顶部空间就是气泡的地盘，因此它永远不压在 Live2D 的脸 / 身体上。
var bubblePostedHeight = -1;
/// V5 切片 3：顶部旧气泡停用 —— 宿主窗口不再向上长高，`#stage` 也不再被压下去，
/// 发言统一由下方唯一对话盒 `#galBox` 承载。这里只把「气泡高度 0」同步给宿主收尾。
function bubbleLayout() {
  var bar = $('chatbar');
  if (bar) { bar.style.maxHeight = ''; }
  var stage = $('stage');
  if (stage) { stage.style.top = ''; }
  if (bubblePostedHeight !== 0) {
    bubblePostedHeight = 0;
    if (window.__lunacPetHostEvent) {
      window.__lunacPetHostEvent({ type: 'pet-bubble-resize', bubbleHeight: 0 });
    } else {
      post({ type: 'pet-bubble-resize', bubbleHeight: 0 });
    }
  }
}
function bubbleClearMedia() {
  var box = $('bubbleMedia');
  if (!box) return;
  while (box.firstChild) box.removeChild(box.firstChild);
}
function bubbleShow(text, cls) {
  var el = $('bubble');
  bubbleText = String(text == null ? '' : text);
  $('bubbleText').textContent = bubbleText;
  bubbleClearMedia();
  el.className = 'on' + (cls ? ' ' + cls : '');
  bubbleLayout();
}
function bubbleClear(ms) {
  if (bubbleTimer) clearTimeout(bubbleTimer);
  bubbleTimer = 0;
  if (!ms) {
    if (bubbleTickTimer) { clearTimeout(bubbleTickTimer); bubbleTickTimer = 0; }
    $('bubble').className = '';
    $('bubbleText').textContent = '';
    bubbleClearMedia();
    bubbleText = '';
    bubbleLayout();
    return;
  }
  bubbleTimer = setTimeout(function () { bubbleClear(0); }, ms);
}

// ── 气泡贴纸（Batch 21）────────────────────────────────────────
// 只认三种地址：`https://`、本机 `http://127.0.0.1`、以及桌宠自己的
// `lunac-asset://`。`javascript:` / `file://` / 任意 `data:` 一律拒 —— 图片来自
// 模型输出，不能让它拿到窗口的执行面或本地文件面。
var BUBBLE_MEDIA_RE = /!\[([^\]]*)\]\(([^)\s]+)\)/g;
function bubbleUrlAllowed(raw) {
  var url = String(raw == null ? '' : raw).trim();
  if (!url) return false;
  if (/^lunac-asset:\/\//i.test(url)) return true;
  if (/^https:\/\//i.test(url)) return true;
  // 本机 daemon 静态资源：只放行 loopback。
  return /^http:\/\/(127\.0\.0\.1|localhost)(:\d+)?\//i.test(url);
}
/// 波次 2：外网贴纸图片统一走本机代理 `GET /api/pet/sticker/fetch?url=...` ——
/// daemon 侧做 DNS / 内网地址校验（防 SSRF）+ Magic Bytes 白名单（SVG / HTML / 脚本
/// 一律拒）。本机 loopback 与 `lunac-asset://` 原样直连：同源、可信、零额外开销。
function bubbleImageSrc(raw) {
  var url = String(raw == null ? '' : raw).trim();
  if (!url) return '';
  if (/^lunac-asset:\/\//i.test(url)) return url;
  if (/^http:\/\/(127\.0\.0\.1|localhost)(:\d+)?\//i.test(url)) return url;
  if (!/^https?:\/\//i.test(url)) return url;
  return petChatUrl('/api/pet/sticker/fetch?url=' + encodeURIComponent(url));
}
/// 解析一段正文里的 `![alt](url)`：返回 `{ text, media }`，`text` 是把贴纸标记
/// 剥掉之后的纯文字（气泡正文），`media` 是要渲染的图。纯函数，便于单测。
function bubbleSplitMedia(source) {
  var text = String(source == null ? '' : source);
  var media = [];
  BUBBLE_MEDIA_RE.lastIndex = 0;
  var hit;
  while ((hit = BUBBLE_MEDIA_RE.exec(text))) {
    media.push({ alt: String(hit[1] || '').trim(), url: String(hit[2] || '') });
  }
  var plain = text.replace(BUBBLE_MEDIA_RE, '');
  return { text: plain.replace(/[ \t]+\n/g, '\n').replace(/\n{3,}/g, '\n\n').trim(), media: media };
}
function bubbleAppendImage(box, url, alt) {
  var label = String(alt == null ? '' : alt).trim();
  var fallback = function () {
    // 失败就换回纯文字 `[表情: alt]`，绝不留下破图标。
    var node = document.createElement('span');
    node.textContent = '[表情' + (label ? ': ' + label : '') + ']';
    box.appendChild(node);
    bubbleLayout();
  };
  if (!bubbleUrlAllowed(url)) { fallback(); return; }
  // 全程 createElement + 属性赋值：不用 innerHTML，模型输出里的标签只是文字。
  var img = document.createElement('img');
  img.alt = label;
  img.decoding = 'async';
  img.loading = 'eager';
  img.style.maxWidth = '100%';
  img.style.maxHeight = '180px';
  img.style.borderRadius = '8px';
  img.style.objectFit = 'contain';
  img.style.display = 'block';
  img.style.marginTop = '6px';
  // 图解码完才知道真实高度：让窗口在那之后再向上长一次。
  img.onload = function () { bubbleLayout(); };
  img.onerror = function () {
    if (img.parentNode === box) box.removeChild(img);
    fallback();
  };
  // 波次 2：外网图经本机代理取（Magic Bytes / SSRF 校验），本机资源直连。
  img.src = bubbleImageSrc(url);
  box.appendChild(img);
}
/// 把正文与贴纸一次性渲染进气泡（`say-media` 与 `say-done` 共用）。
function bubblePaint(text, media) {
  var el = $('bubble');
  var box = $('bubbleMedia');
  if (!el) return;
  var plain = String(text == null ? '' : text);
  bubbleText = plain;
  $('bubbleText').textContent = plain;
  bubbleClearMedia();
  var list = media || [];
  for (var i = 0; i < list.length; i++) {
    // 一条消息最多一张贴纸：多余的丢掉，气泡不会被刷屏。
    if (i > 0) break;
    if (box) bubbleAppendImage(box, list[i].url, list[i].alt);
  }
  el.className = 'on';
  bubbleLayout();
}
/// 结构化 `{ type: "say-media", text, url, alt }`：文字照常显示，贴纸跟在后头。
function bubbleShowMedia(text, url, alt) {
  bubblePaint(
    bubbleSplitMedia(text).text,
    url ? [{ url: String(url), alt: String(alt == null ? '' : alt) }] : []
  );
}
function bubbleOn(m) {
  if (m.type === 'say-media') {
    bubbleShowMedia(m.text, m.url, m.alt);
    if (bubbleTimer) { clearTimeout(bubbleTimer); bubbleTimer = 0; }
    bubbleTimer = setTimeout(function () { bubbleClear(0); }, 12000);
    return;
  }
  if (m.type === 'say') {
    // 整句：清掉旧内容再逐字吐出来（v1 的「打字机」，节奏受 speechRate 影响）。
    bubbleShow('', 'thinking');
    bubbleClear(0);
    var raw = String(m.text == null ? '' : m.text);
    if (!raw) { $('bubble').className = ''; bubbleLayout(); return; }
    var split = bubbleSplitMedia(raw);
    var text = split.text;
    if (!text) { bubblePaint('', split.media); bubbleTimer = setTimeout(function () { bubbleClear(0); }, 9000); return; }
    var at = 0;
    bubbleShow('', '');
    // Batch A：逐字吐字时每字一次 `bubbleLayout()` 会给主进程刷一堆
    // console-message 气泡高度，改成时间戳节流（120ms 一次），开头与结尾各一次。
    var lastLayoutAt = 0;
    bubbleLayout();
    lastLayoutAt = Date.now();
    (function tick() {
      if (at >= text.length) {
        // 正文吐完了才上贴纸：打字机期间只走纯文字，不提前拉图。
        if (split.media.length) {
          var box = $('bubbleMedia');
          if (box && !box.firstChild) bubbleAppendImage(box, split.media[0].url, split.media[0].alt);
        }
        bubbleLayout();
        bubbleTimer = setTimeout(function () { bubbleClear(0); }, 9000);
        return;
      }
      at += 1;
      $('bubbleText').textContent = text.slice(0, at);
      var now = Date.now();
      if (now - lastLayoutAt >= 120) {
        lastLayoutAt = now;
        bubbleLayout();
      }
      bubbleTickTimer = setTimeout(tick, typeDelay());
    })();
    return;
  }
  if (m.type === 'say-delta') {
    // 增量：追加到现有气泡；没有气泡就开一个（并进入「思考中」）。
    if (!bubbleText) bubbleShow('', 'thinking');
    // Batch 20：「思考中…」只是占位符，绝不能被当成正文拼进最终回答。
    var placeholder = $('bubble').classList.contains('thinking') ||
      bubbleText === '思考中...' || bubbleText === '思考中';
    if (placeholder) {
      bubbleText = '';
      $('bubble').className = 'on';
    }
    bubbleText += String(m.text == null ? '' : m.text);
    $('bubbleText').textContent = bubbleText;
    $('bubble').className = 'on';
    bubbleLayout();
    if (bubbleTimer) { clearTimeout(bubbleTimer); bubbleTimer = 0; }
    return;
  }
  if (m.type === 'say-done') {
    if (!bubbleText) { bubbleClear(0); return; }
    // 整段到齐了：把正文里的 `![alt](url)` 抽出来渲染成真图（delta 期间只显示原文）。
    var done = bubbleSplitMedia(bubbleText);
    if (done.media.length || done.text !== bubbleText) {
      bubblePaint(done.text, done.media);
    }
    $('bubble').className = 'on';
    bubbleLayout();
    bubbleTimer = setTimeout(function () { bubbleClear(0); }, 9000);
    return;
  }
  if (m.type === 'say-error') {
    bubbleShow(String(m.text == null ? '出错了' : m.text), 'err');
    bubbleTimer = setTimeout(function () { bubbleClear(0); }, 12000);
    return;
  }
}
window.addEventListener('resize', bubbleLayout);

// ── 右键菜单（CMD-062 Item 4：宿主侧 Win32 原生弹出菜单） ──
// 页面只负责「用户按了右键」这一个事实：菜单本体由 pet.rs 的
// `TrackPopupMenuEx` 画在窗口坐标系里，因此它永远不会被桌宠窗的边界裁掉。
// 点到菜单项后宿主直接把对应消息投回这个页面（`reload-model` / `reset-shape` …）。
stage.addEventListener('contextmenu', function (ev) {
  ev.preventDefault();
  if (ev.shiftKey) {
    post({ type: 'context-menu' });
    return;
  }
  if (typeof window.__lunacPetOpenRadial === 'function') {
    window.__lunacPetOpenRadial(ev.clientX, ev.clientY);
  } else {
    post({ type: 'context-menu' });
  }
});
document.addEventListener('mousedown', function (ev) {
  if (ev.target && ev.target.closest && ev.target.closest('.lp3-radial')) return;
  // 菜单是宿主画的原生菜单，页面里没有可点的东西；这里只保证点舞台时不残留旧气泡计时。
  if (ev.target === stage && bubbleTimer) { bubbleClear(0); }
  // 独立挂件：用户摸到舞台（= 触摸命中）⇒ 触发配了 `touch` 的挂件动作 / 表情。
  if (ev.target === stage || (stage && stage.contains && stage.contains(ev.target))) {
    petNotifyAccessories('touch');
  }
});

// ── 对话栏（CMD-035 Item 1）：输入 → 宿主事件队列 → Dart 的 `_sendPetChat` ──
var chatRecording = false;
// 块 ①：`#chatIn` 的 `focus` 会被 Chromium 反复重派（原生取焦 + `input.focus()`
// + 宿主回灌），这里做 400ms 防重入 + 「窗口已获焦且光标就在输入框里」短路，
// 否则 `chat-focus` 会自激成死循环把宿主刷爆。
var lastChatFocusPostAt = 0;
function postChatFocus(force) {
  var now = Date.now();
  if (now - lastChatFocusPostAt < 400) return false;
  var input = $('chatIn');
  try {
    if (!force && document.hasFocus() && input && document.activeElement === input) return false;
  } catch (e) {}
  lastChatFocusPostAt = now;
  post({ type: 'chat-focus' });
  return true;
}
function openChatBar() {
  var bar = $('chatbar');
  if (!bar) return;
  bar.classList.add('on');
  bubbleLayout();
  // 切片 S2：先让 Electron 宿主拿回真实 Win32 焦点，中文输入法才贴在输入框下方。
  // 块 ①：这是用户显式开栏，放行一次（不受 `hasFocus` 短路影响，仍受 400ms 节流约束）。
  postChatFocus(true);
  try { $('chatIn').focus(); } catch (e) {}
}
function closeChatBar() {
  var bar = $('chatbar');
  if (!bar) return;
  bar.classList.remove('on');
  setChatBusy(false);
  setMicState(false);
  bubbleLayout();
  // Electron 宿主据此恢复「鼠标穿透」；其它宿主忽略这条即可。
  post({ type: 'chat-close' });
}
/// 右侧二合一按钮：空闲 = 发送箭头（极简线性 SVG） / 回复中 = 停止方块。
var CHAT_SEND_SVG = '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 19V5"/><path d="M5 12l7-7 7 7"/></svg>';
var CHAT_STOP_SVG = '<svg width="14" height="14" viewBox="0 0 24 24" fill="currentColor" stroke="none" aria-hidden="true"><rect x="7" y="7" width="10" height="10" rx="2"/></svg>';
/// 一轮回复进行中：按钮切成停止方块并锁住输入框（避免叠着问）；空闲时切回发送箭头。
function setChatBusy(busy) {
  var on = !!busy;
  var action = $('chatStop');
  if (action) {
    action.disabled = false;
    action.setAttribute('data-mode', on ? 'stop' : 'send');
    action.title = on ? '停止' : '发送';
    action.setAttribute('aria-label', on ? '停止' : '发送');
    action.innerHTML = on ? CHAT_STOP_SVG : CHAT_SEND_SVG;
  }
  var bar = $('chatbar');
  if (bar) bar.classList.toggle('busy', on);
}
function setMicState(on) {
  var mic = $('chatMic');
  if (!mic) return;
  chatRecording = !!on;
  mic.classList.toggle('on', !!on);
  mic.title = on ? '停止语音输入' : '语音输入（按住说话）';
  mic.setAttribute('aria-label', on ? '停止语音输入' : '语音输入');
}
function sendChatLine() {
  var input = $('chatIn');
  if (!input) return;
  var text = String(input.value || '').trim();
  if (!text) return;
  input.value = '';
  post({ type: 'pet-chat', text: text });
  // 块 ④：这里不再提前写死 `setChatBusy(true)` —— 忙碌态只由仲裁器在真正发起
  // 手动回合（`petChatStart` 的 manual 分支）里统一管理。
}
(function wireChatBar() {
  if (IS_CONSOLE) return;
  var input = $('chatIn');
  if (!input) return;
  // 中文输入法选词兜底：composition 期间的回车一律交给 IME，绝不误发送。
  var chatComposing = false;
  input.addEventListener('compositionstart', function () { chatComposing = true; });
  input.addEventListener('compositionend', function () { chatComposing = false; });
  input.addEventListener('keydown', function (ev) {
    if (ev.isComposing || ev.keyCode === 229 || chatComposing) return;
    if (ev.key === 'Enter' && !ev.shiftKey) { ev.preventDefault(); sendChatLine(); }
    if (ev.key === 'Escape') {
      ev.preventDefault();
      // 块 ④：Esc 收起同样走统一断连清理，别把这一轮晾在后端槽位里。
      if (petChatActive) petChatAbortAndCleanup('escape');
      closeChatBar();
    }
  });
  // 切片 S2：点进 / 聚焦输入框就向宿主要一次真实窗口焦点，修复中文 IME 候选框跳左上角。
  // 块 ①：两处都改走 `postChatFocus()`，重复派发会被节流 / `hasFocus` 短路吃掉。
  input.addEventListener('mousedown', function () {
    postChatFocus(false);
  });
  input.addEventListener('focus', function () {
    postChatFocus(false);
  });
  // Slice P1：输入栏右侧重复的 `×` 已移除，关闭统一由 `#galBox` 右上角单枚 `×` 接管。
  // 右侧发送 / 停止二合一按钮：按当前 data-mode 分流（空闲发送 / 回复中立即中止）。
  $('chatStop').addEventListener('click', function () {
    var btn = $('chatStop');
    if (btn && btn.getAttribute('data-mode') === 'stop') {
      post({ type: 'pet-chat-stop' });
      // 块 ④：手动停止 = 断连清理（关 WS / 清看门狗 / 补发 stop / 停语音 / 释放槽位）。
      petChatAbortAndCleanup('user-stop');
      return;
    }
    sendChatLine();
  });
  setChatBusy(false);
  // 麦克风：按下开始录、再按一次结束（点按式，避免穿透态下「按住」被窗口动画吃掉）。
  var mic = $('chatMic');
  mic.addEventListener('mousedown', function (ev) { ev.preventDefault(); });
  mic.addEventListener('click', function () {
    if (chatRecording) {
      post({ type: 'voice-input-stop' });
      setMicState(false);
      return;
    }
    setMicState(true);
    post({ type: 'voice-input-start' });
  });
})();

// ── Electron 宿主：对话栏 → daemon agent 槽（B-PET-3）──────────────────
// 页面本身就由 daemon 提供，所以 HTTP / WebSocket 都在同源；Electron 主进程只
// 负责把 `pet-chat` 转成这里的 `__lunacPetAgentChat(text)`，回复用 `say-delta`
// / `say-done` 回到同一条气泡，不再依赖已移除的 Dart 通道。
var petChatSocket = null;
// 块 ④：单一仲裁状态（`idle` / `manual` / `proactive` / `touch`）与全局单调递增
// 回合令牌 `petTurnSeq`（同 `galbox-ui-a.js` 通过 `window.__lunacPetNextTurnSeq` /
// `window.__lunacPetCurrentTurnSeq` 共享，音频与表情包靠它对齐同一回合）。
var petChatSource = 'idle';
var petTurnSeq = 0;
var petChatStreamed = false;
// 块 ④：三层看门狗 —— 首字 30s / 流式静默 25s / 单轮总上限 90s。
var petChatFirstTimer = null;
var petChatIdleTimer = null;
var petChatTotalTimer = null;
var PET_CHAT_FIRST_MS = 30000;
var PET_CHAT_IDLE_MS = 25000;
var PET_CHAT_TOTAL_MS = 90000;
// 对话槽位是否正在跑一轮（主动搭话 / 触摸据此判断要不要让步）。
var petChatActive = false;
// 切片 W3：本轮是否「静默思考」（主动反应 / 触摸）—— 静默时既不在 `#galBox` 里写
// 「思考中…」，也不在 `#stickerPop` 里弹旋转 SVG。
var petChatSilentThinking = false;
// 还在等本轮第一个回复帧：旧「思考中」状态的唯一判定源（不再依赖 `#galBox` 的类名）。
var petChatThinking = false;

/// 块 ⑤：递增回合令牌（唯一递增入口）。递增即作废所有旧回合的迟到回调，并顺手
/// 通知 UI 收起上一回合残留的表情包（避免盖住新一轮的思考态）。
function petNextTurnSeq() {
  petTurnSeq += 1;
  try {
    if (typeof window.__lunacPetGalBeginTurn === 'function') window.__lunacPetGalBeginTurn(petTurnSeq);
  } catch (e) {}
  return petTurnSeq;
}
window.__lunacPetCurrentTurnSeq = function () { return petTurnSeq; };
window.__lunacPetNextTurnSeq = petNextTurnSeq;

/// 块 ⑤：立刻停掉正在播放的 ZipVoice（实现在 `galbox-ui-a.js`）。
function petStopVoice() {
  try {
    if (typeof window.__lunacPetStopVoice === 'function') window.__lunacPetStopVoice();
  } catch (e) {}
}

/// 块 ④：三把看门狗统一掐灭 —— 换轮 / 手动停止后旧定时器即使漏跑也不会污染新一轮。
function petChatClearTimeout() {
  if (petChatFirstTimer) { clearTimeout(petChatFirstTimer); petChatFirstTimer = null; }
  if (petChatIdleTimer) { clearTimeout(petChatIdleTimer); petChatIdleTimer = null; }
  if (petChatTotalTimer) { clearTimeout(petChatTotalTimer); petChatTotalTimer = null; }
}
/// 块 ④ 看门狗 1 + 3：发车先挂「首字 30s」与「单轮总上限 90s」两把。
function petChatArmWatchdogs(seq) {
  petChatClearTimeout();
  petChatFirstTimer = setTimeout(function () {
    petChatFirstTimer = null;
    if (seq !== petTurnSeq) return;
    petChatAbortAndCleanup('first-byte-timeout', '思考超时，请稍后重试');
  }, PET_CHAT_FIRST_MS);
  petChatTotalTimer = setTimeout(function () {
    petChatTotalTimer = null;
    if (seq !== petTurnSeq) return;
    petChatAbortAndCleanup('total-timeout', '本轮回复超时，已自动收尾');
  }, PET_CHAT_TOTAL_MS);
}
/// 块 ④ 看门狗 2：流式静默 25s —— 每收到一帧业务数据刷新一次，到点自动收尾。
function petChatArmIdleWatchdog(seq) {
  if (petChatIdleTimer) { clearTimeout(petChatIdleTimer); petChatIdleTimer = null; }
  petChatIdleTimer = setTimeout(function () {
    petChatIdleTimer = null;
    if (seq !== petTurnSeq) return;
    petChatAbortAndCleanup('stream-idle-timeout', '回复中断，已自动收尾');
  }, PET_CHAT_IDLE_MS);
}
/// 块 ④：超时 / 手动停止 / Esc 收起统一走这里的断连清理 —— 递增回合令牌作废一切
/// 迟到回调 → 关 WS → 清三把看门狗 → 补发 `POST /api/agent/pet/stop`（防止后端
/// TLS 重试挂在槽位里污染下一轮历史）→ 停播当前语音 → 强制释放仲裁状态。
function petChatAbortAndCleanup(reason, notice) {
  // 手动回合必须给个交代；静默回合（主动 / 触摸）只要没吐过字就绝不弹任何占位。
  var wasManual = petChatSource === 'manual';
  var streamed = petChatStreamed;
  petNextTurnSeq();
  petChatDrop();
  petChatClearTimeout();
  petChatActive = false;
  petChatThinking = false;
  petChatStreamed = false;
  petStreamReset();
  petChatSilentThinking = false;
  petChatSource = 'idle';
  setChatBusy(false);
  petStopVoice();
  try {
    fetch(petChatUrl('/api/agent/pet/stop'), {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ reason: String(reason || 'abort') })
    }).catch(function () {});
  } catch (e) {}
  // 终结帧：流式吐到一半被打断时必须有收尾，否则 `#galBox` 的 streaming 锁会一直
  // 挂着；手动回合的首字超时也得把「思考中」收掉。走 `say-error` 而不是 `say-done`
  // —— 后者会把残句朗读出来并写进会话历史，被打断的这一轮不该留痕。
  if (wasManual || streamed) {
    bubbleOn({ type: 'say-error', text: String(notice || '已停止。') });
  }
}
/// Slice S3：当前激活的桌宠人格 ID（`galPersonaId` 在 `initLunacPetV3` 的闭包里，
/// 这里通过导出到 `window` 的钩子取；取不到就不送，交给后端按 `personas.json` 兜底）。
function petChatPersonaId() {
  try {
    if (typeof window.__lunacPetGalPersonaId === 'function') {
      return String(window.__lunacPetGalPersonaId() || '');
    }
  } catch (e) {}
  return '';
}

/// 可变运行态：daemon 崩溃重启后由宿主通过 `window.__lunacPetUpdateDaemon(port, token)`
/// 热更新端口与令牌 —— 页面不重载、Live2D 模型状态不丢。
window.__lunacDaemonPort = window.__lunacDaemonPort || 0;
window.__lunacDaemonToken = window.__lunacDaemonToken || '';
function petChatToken() {
  var runtime = String(window.__lunacDaemonToken || '').trim();
  if (runtime) return runtime;
  var qs = window.__LUNAC_TOKEN_QS__ || '';
  var hit = /[?&]token=([^&]*)/.exec(qs);
  if (hit) return decodeURIComponent(hit[1]);
  try {
    var pageHit = /[?&]token=([^&#]*)/.exec(location.search || '');
    if (pageHit) return decodeURIComponent(pageHit[1]);
  } catch (e) {}
  return '';
}
/// 当前 daemon 源站：没热更新过时返回空串（沿用页面同源地址）。
function petApiBase() {
  var port = Number(window.__lunacDaemonPort);
  if (!isFinite(port) || port <= 0 || port > 65535) return '';
  return 'http://127.0.0.1:' + Math.floor(port);
}
function petChatUrl(path) {
  var p = String(path == null ? '' : path);
  var base = petApiBase();
  var url = (base && p.charAt(0) === '/') ? base + p : p;
  var token = petChatToken();
  if (token) url += (url.indexOf('?') < 0 ? '?' : '&') + 'token=' + encodeURIComponent(token);
  return url;
}
function petChatWsUrl(path) {
  var p = String(path == null ? '' : path);
  if (p.charAt(0) !== '/') p = '/' + p;
  var base = petApiBase();
  var origin = base
    ? base.replace(/^http/i, 'ws')
    : ((location.protocol === 'https:' ? 'wss:' : 'ws:') + '//' + location.host);
  var url = origin + p;
  var token = petChatToken();
  if (token) url += (url.indexOf('?') < 0 ? '?' : '&') + 'token=' + encodeURIComponent(token);
  return url;
}
/// 对外：热更新 daemon 端口与回环令牌（无需重载页面 / Live2D 模型）。
window.__lunacPetUpdateDaemon = function (port, token) {
  var p = Number(port);
  if (isFinite(p) && p > 0 && p <= 65535) window.__lunacDaemonPort = Math.floor(p);
  if (token !== undefined) window.__lunacDaemonToken = String(token == null ? '' : token);
  // Track A：事件流也得换到新端口 / 新令牌，否则新 daemon 的 tts-* 与嘴型永远收不到。
  petEventRestart();
  // 旧端口的 WebSocket 已经作废：若还有回合挂在半空，静默收尾并释放输入框，
  // 保证用户下一次发送立刻走新端口。
  if (petChatSocket || petChatActive) {
    petNextTurnSeq();
    petChatDrop();
    petChatClearTimeout();
    petChatActive = false;
    petChatThinking = false;
    petChatStreamed = false;
    petStreamReset();
    petChatSilentThinking = false;
    petChatSource = 'idle';
    setChatBusy(false);
    petStopVoice();
    bubbleOn({ type: 'say-error', text: '连接已更新，请重新发送' });
  }
  try {
    if (typeof window.__lunacPetReloadUiSkin === 'function') window.__lunacPetReloadUiSkin();
  } catch (e) {}
  return {
    port: Number(window.__lunacDaemonPort) || 0,
    token: String(window.__lunacDaemonToken || ''),
    base: petApiBase()
  };
};
// ── daemon → 显示窗：桌宠事件流（Track A）──────────────────────────────────
// `tts-start` / `tts-done` / `mouth` 以前只经 Win32 `PostMessage` 送进 WebView2 窗；
// Electron 显示窗（`PET_HWND == 0`）一条都收不到。daemon 现在把这些页面消息挂在
// `GET /api/pet/events` 的 SSE 上，这里建一条常驻订阅，收到就喂进 `petHandleMessage`
// —— `bubbleOn` / `__lunacPetGalTtsDone` / `handle.setMouthOpen` 全在那条链上。
var PET_EVENT_RETRY_MS = 2000;
var petEventAbort = null;
var petEventTimer = 0;
var petEventGen = 0;
var petEventBuf = '';
/// 把一条 SSE `data:` 里的 JSON 交给现有的宿主消息分发器。
function petEventDispatch(payload) {
  var m = payload;
  if (typeof m === 'string') { try { m = JSON.parse(m); } catch (e) { return; } }
  if (!m || typeof m !== 'object') return;
  try {
    if (typeof window.__lunacPetDispatchMessage === 'function') window.__lunacPetDispatchMessage(m);
    else petHandleMessage(m);
  } catch (e) {}
}
/// 切出缓冲区里已经闭合的 SSE 帧（`: keep-alive` 注释帧直接跳过）。
function petEventPump() {
  var cut = petEventBuf.indexOf('\n\n');
  while (cut >= 0) {
    var block = petEventBuf.slice(0, cut);
    petEventBuf = petEventBuf.slice(cut + 2);
    var data = '';
    var lines = block.split('\n');
    for (var i = 0; i < lines.length; i++) {
      var line = lines[i].replace(/\r$/, '');
      if (line.indexOf('data:') !== 0) continue;
      data += line.slice(5).trim();
    }
    if (data) petEventDispatch(data);
    cut = petEventBuf.indexOf('\n\n');
  }
}
/// 排一次重连（2s 退避；`gen` 变了说明期间被热更新 / 手动重连取代，直接作废）。
function petEventRetry(gen) {
  if (gen !== petEventGen || petEventTimer) return;
  petEventTimer = setTimeout(function () {
    petEventTimer = 0;
    if (gen !== petEventGen) return;
    petEventConnect(gen);
  }, PET_EVENT_RETRY_MS);
}
function petEventConnect(gen) {
  if (gen !== petEventGen) return;
  if (typeof fetch !== 'function' || typeof AbortController !== 'function'
      || typeof TextDecoder !== 'function') return;
  var token = petChatToken();
  var ctrl = new AbortController();
  petEventAbort = ctrl;
  var headers = {};
  if (token) headers.Authorization = 'Bearer ' + token;
  fetch(petChatUrl('/api/pet/events'), {
    headers: headers, cache: 'no-store', signal: ctrl.signal
  })
    .then(function (res) {
      if (!res || !res.ok || !res.body || typeof res.body.getReader !== 'function') {
        throw new Error('pet events http ' + (res && res.status));
      }
      var reader = res.body.getReader();
      var decoder = new TextDecoder('utf-8');
      function pump() {
        return reader.read().then(function (step) {
          if (gen !== petEventGen) { try { reader.cancel(); } catch (e) {} return null; }
          if (!step || step.done) return null;
          petEventBuf += decoder.decode(step.value, { stream: true });
          petEventPump();
          return pump();
        });
      }
      return pump();
    })
    .then(function () { petEventRetry(gen); })
    .catch(function () { petEventRetry(gen); });
}
/// 断旧连新（热更新端口 / 令牌时用）。
function petEventRestart() {
  petEventGen += 1;
  if (petEventTimer) { clearTimeout(petEventTimer); petEventTimer = 0; }
  if (petEventAbort) {
    try { petEventAbort.abort(); } catch (e) {}
    petEventAbort = null;
  }
  petEventBuf = '';
  petEventConnect(petEventGen);
}
/// 控制台加载的是同一份 host.html：事件流只给显示窗用（与 `petHandleMessage` 同口径）。
if (!(typeof IS_CONSOLE !== 'undefined' && IS_CONSOLE)) petEventRestart();
/// 对外：看屏幕直连桌宠自身 `slot="pet"` —— 带截图路径走 `/api/agent/pet/resume`，
/// 以当前人格手动优先看屏回复（preempt 原子顶掉旧回合），绝不跳去 AI 插件。
window.__lunacPetLookScreen = function (screenshotPath) {
  var shot = String(screenshotPath == null ? '' : screenshotPath).trim();
  if (!shot) return false;
  var opts = {
    source: 'manual',
    preempt: true,
    attachments: [shot],
    screenshotPath: shot,
    lookScreen: true
  };
  var prompt = '看看我的屏幕，用你当前的人格说说你看到了什么。';
  if (typeof window.__lunacPetAgentChat === 'function') {
    return window.__lunacPetAgentChat(prompt, opts) !== false;
  }
  return petChatStart(prompt, opts) !== false;
};
function petChatDrop() {
  var ws = petChatSocket;
  petChatSocket = null;
  if (!ws) return;
  try { ws.onclose = null; ws.onerror = null; ws.onmessage = null; ws.close(); } catch (e) {}
}
function petChatSay(text) {
  var value = String(text == null ? '' : text);
  if (value) bubbleOn({ type: 'say-delta', text: value });
}
// ── 波次 2：跨分片防截断流式缓冲 + `[SKIP]` 静默轮 ──────────────────────────
// 模型吐出来的 `[motion:xxx]` / `[hotkey:xxx]` / `[param:...]` / `[SKIP]` /
// `![alt](url)` 都可能被 SSE 切成两半（`[SK` + `IP]`）：直接往外发会在 `#galBox`
// 里闪一下半截标签再被剥掉。这里把「以 `[` 开头、还没闭合」的片段整段扣住，等闭合
// （图片语法还要等到 `(url)` 的右括号）再当成一个整体外发。扣住的尾巴超过 160
// 字符 ⇒ 认定它就是普通中括号文本，原样吐出，绝不吞掉正文。
var PET_STREAM_HOLD_MAX = 160;
var petStreamBuf = '';
var petStreamHeld = '';
var petStreamSkipCand = false;
var petStreamEmitted = false;

/// 每轮开始 / 收尾 / 中断都从这里复位（唯一入口，绝不残留上一轮的尾巴）。
function petStreamReset() {
  petStreamBuf = '';
  petStreamHeld = '';
  petStreamSkipCand = false;
  petStreamEmitted = false;
}
/// 真正的外发口：一段已经确认干净的正文走这里（`say-delta`）。
function petStreamEmitRaw(text) {
  if (!text) return;
  petChatSay(text);
}
/// 外发前的闸门：只要有正文进来，前面暂存的 `[SKIP]` 就「不是整轮」了，必须补发。
function petStreamEmit(text) {
  if (!text) return;
  if (petStreamSkipCand && /\S/.test(text)) {
    var held = petStreamHeld;
    petStreamHeld = '';
    petStreamSkipCand = false;
    petStreamEmitRaw(held);
  }
  if (/\S/.test(text)) petStreamEmitted = true;
  petStreamEmitRaw(text);
}
/// 一段中括号文本是不是 `[SKIP]`（忽略大小写与内部空白）。
function petStreamIsSkip(piece) {
  return /^\[\s*skip\s*\]$/i.test(String(piece == null ? '' : piece));
}
/// 从 `buf`（以 `[` 或 `![` 开头）切出第一个完整单元；`null` = 还没闭合。
/// `end` 是单元结尾（不含）下标。
function petStreamUnit(buf) {
  var image = buf.charAt(0) === '!';
  var close = buf.indexOf(']');
  if (close < 0) return null;
  var end = close + 1;
  if (!image) return { end: end };
  var next = buf.charAt(end);
  if (next === '') return null;            // 还没到：可能是 `(`，也可能不是
  if (next !== '(') return { end: end };   // 普通 `![文字]`，按中括号文本放行
  var paren = buf.indexOf(')', end + 1);
  if (paren < 0) return null;
  return { end: paren + 1 };
}
/// 把缓冲里「能确定」的部分推出去，剩下的继续扣着。`force` = 本轮收尾，不再等。
function petStreamPump(force) {
  while (petStreamBuf) {
    var open = petStreamBuf.indexOf('[');
    if (open < 0) {
      var plain = petStreamBuf;
      petStreamBuf = '';
      // 尾部孤立的 `!` 就是图片语法的开头（`!` + `[alt](url)`）：一起扣住，别先吐出去。
      if (!force && plain.charAt(plain.length - 1) === '!') {
        petStreamBuf = '!';
        plain = plain.slice(0, plain.length - 1);
      }
      petStreamEmit(plain);
      return;
    }
    // `!` 紧贴在 `[` 前面 ⇒ 图片语法：`!` 与 `[alt](url)` 必须一起扣、一起发。
    var start = open;
    if (open > 0 && petStreamBuf.charAt(open - 1) === '!') start = open - 1;
    if (start > 0) {
      var head = petStreamBuf.slice(0, start);
      petStreamBuf = petStreamBuf.slice(start);
      petStreamEmit(head);
      continue;
    }
    var unit = petStreamUnit(petStreamBuf);
    if (!unit) {
      // 还没闭合：收尾了 / 扣超过 160 字符 ⇒ 原样吐出，绝不吞正文。
      if (force || petStreamBuf.length > PET_STREAM_HOLD_MAX) {
        var rest = petStreamBuf;
        petStreamBuf = '';
        petStreamEmit(rest);
      }
      return;
    }
    var piece = petStreamBuf.slice(0, unit.end);
    petStreamBuf = petStreamBuf.slice(unit.end);
    // 整轮只有 `[SKIP]` ⇒ 先扣着等收尾定论（中途再来正文就补发）。
    if (!petStreamEmitted && petStreamIsSkip(piece)) {
      petStreamSkipCand = true;
      petStreamHeld += piece;
      continue;
    }
    petStreamEmit(piece);
  }
}
/// 喂一个流式分片进来（`stream_event` 的 `text_delta` / 整段 `assistant` / `result`）。
function petStreamFeed(text) {
  var chunk = String(text == null ? '' : text);
  if (!chunk) return;
  petStreamBuf += chunk;
  petStreamPump(false);
}
/// 本轮收尾：把还扣着的尾巴原样吐掉，再判定「整轮是不是只有 `[SKIP]`」。
/// 返回 true ⇒ 静默轮（调用方必须一声不响地收摊）。
function petStreamFinish() {
  petStreamPump(true);
  var skip = petStreamSkipCand && !petStreamEmitted;
  if (!skip && petStreamHeld) petStreamEmitRaw(petStreamHeld);
  petStreamHeld = '';
  petStreamSkipCand = false;
  return !!skip;
}

function petChatDone() {
  petChatClearTimeout();
  petChatActive = false;
  petChatThinking = false;
  petChatSource = 'idle';
  setChatBusy(false);
  // 波次 2：先把流式缓冲收干（未闭合的尾巴原样吐出），再判定 `[SKIP]` 静默轮。
  var skipped = petStreamFinish();
  if (skipped && typeof window.__lunacPetGalSkipTurn === 'function') {
    // 与 `turnSeq` 严格对齐：只有当前回合才允许静默收尾，迟到的旧回合一律丢弃。
    window.__lunacPetGalSkipTurn(petTurnSeq);
  }
  petStreamReset();
  bubbleOn({ type: 'say-done' });
  petChatDrop();
}
function petChatFail(text) {
  petChatClearTimeout();
  petChatActive = false;
  petChatThinking = false;
  petChatSource = 'idle';
  setChatBusy(false);
  petStreamReset();
  bubbleOn({ type: 'say-error', text: text || '对话服务暂时不可用' });
  petChatDrop();
}
function petChatFrame(frame) {
  if (!frame || typeof frame !== 'object') return;
  var type = String(frame.type || '');
  // 块 ④：收到本轮任意一帧就说明服务端还在回话 —— 撤掉「首字 30s」看门狗（总上限
  // 90s 绝不动），同时启动 / 刷新「流式静默 25s」看门狗。
  if (type === 'stream_event' || type === 'assistant' || type === 'result' || type === 'error') {
    if (petChatFirstTimer) { clearTimeout(petChatFirstTimer); petChatFirstTimer = null; }
    if (type !== 'result' && type !== 'error') petChatArmIdleWatchdog(petTurnSeq);
  }
  if (type === 'stream_event') {
    var inner = frame.event || {};
    if (inner.type === 'content_block_delta') {
      var delta = inner.delta || {};
      if (delta.type === 'text_delta' && delta.text) {
        petChatStreamed = true;
        petStreamFeed(delta.text);
      }
    }
    return;
  }
  if (type === 'assistant') {
    // 绝大多数回合已经按 delta 吐过；没有 delta 的供应商在这里补一次整段。
    if (petChatStreamed) return;
    var blocks = (frame.message && frame.message.content) || [];
    var whole = '';
    for (var i = 0; i < blocks.length; i++) {
      if (blocks[i] && blocks[i].type === 'text') whole += String(blocks[i].text || '');
    }
    if (whole) { petChatStreamed = true; petStreamFeed(whole); }
    return;
  }
  if (type === 'result') {
    if (!petChatStreamed && frame.result) petStreamFeed(frame.result);
    petChatDone();
    return;
  }
  if (type === 'error') petChatFail('本轮回复出错了，请稍后再试');
}
/// 块 ④：本轮来源仲裁 —— `manual`（用户亲手发起，最高优先级）/ `proactive`（主动
/// 反应）/ `touch`（触摸反应，最低优先级）。缺省按手动处理。
function petChatResolveSource(opts) {
  var src = opts && typeof opts.source === 'string' ? String(opts.source) : '';
  if (src === 'touch' || src === 'proactive' || src === 'manual') return src;
  if (opts && opts.silentThinking === true) return 'proactive';
  return 'manual';
}
function petChatBarOpen() {
  var bar = $('chatbar');
  return !!(bar && bar.classList && bar.classList.contains('on'));
}
function petChatDraft() {
  var input = $('chatIn');
  if (!input) return '';
  return String(input.value || '').trim();
}
function petChatStart(text, opts) {
  var prompt = String(text == null ? '' : text).trim();
  if (!prompt) return false;
  var source = petChatResolveSource(opts);
  var startOpts = (opts && typeof opts === 'object') ? opts : {};
  // 结构化附件（看屏幕截图等）：统一收成绝对路径字符串数组随请求发给 daemon。
  var attachments = [];
  if (Array.isArray(startOpts.attachments)) {
    for (var ai = 0; ai < startOpts.attachments.length; ai++) {
      var attachItem = startOpts.attachments[ai];
      var attachPath = typeof attachItem === 'string'
        ? attachItem.trim()
        : String((attachItem && (attachItem.path || attachItem.file || attachItem.url || attachItem.source)) || '').trim();
      if (attachPath) attachments.push(attachPath);
    }
  }
  if (startOpts.screenshotPath) {
    var shotPath = String(startOpts.screenshotPath).trim();
    if (shotPath && attachments.indexOf(shotPath) < 0) attachments.push(shotPath);
  }
  // 块 ④ 仲裁：低优先级只在完全空闲时才允许开口，绝不和手动输入抢槽位。
  if (source === 'proactive') {
    if (petChatActive || petChatSource !== 'idle') return false;
    // 输入栏开着且已经打了草稿 ⇒ 用户明显正在写自己的问题，静默让路。
    if (petChatBarOpen() && petChatDraft()) return false;
  } else if (source === 'touch') {
    if (petChatActive || petChatSource !== 'idle') return false;
    if (petChatBarOpen()) return false;
  }
  var manual = source === 'manual';
  // 一切新回合都从递增回合令牌开始（块 ⑤：旧回合的语音时长 / 贴纸据此作废）。
  var seq = petNextTurnSeq();
  petChatActive = true;
  petChatThinking = true;
  petChatSource = source;
  // 主动反应 / 触摸强制静默思考：不弹「思考中…」、不弹旋转 SVG、不锁输入框。
  petChatSilentThinking = !manual;
  petChatDrop();
  petChatStreamed = false;
  petStreamReset();
  if (manual) {
    // 手动最高优先级：立刻中止旧语音（旧 WS 已在上面关掉，后端由 `preempt` 原子停）。
    petStopVoice();
    // 块 ④：只有手动对话才允许锁输入框。
    setChatBusy(true);
  }
  bubbleShow('思考中…', 'thinking');
  // 块 ④：三层看门狗一次挂齐（首字 30s + 总上限 90s；流式静默 25s 收到首帧才起）。
  petChatArmWatchdogs(seq);
  var ws;
  try {
    ws = new WebSocket(petChatWsUrl('/ws/agent/pet'));
  } catch (e) {
    petChatFail('没能连上对话服务，请稍后再试');
    return;
  }
  petChatSocket = ws;
  var sent = false;
  function sendPrompt() {
    if (sent) return;
    sent = true;
    // Batch 21：桌宠思考力度上限随请求一起送 —— 后端按轮覆盖 `thinking`，
    // 主聊天的模型配置一个字节都不动。
    var effort = (cfg && cfg.petThinkingEffort) || '';
    var body = { prompt: prompt };
    if (source) body.source = source;
    if (attachments.length) body.attachments = attachments.slice();
    if (startOpts.lookScreen === true) {
      body.screenshotPath = attachments[0] || '';
      body.slot = 'pet';
    }
    if (effort) body.thinkingEffort = String(effort);
    // Slice S3：带上当前激活的人格 ID，后端据此注入对应人格设定。
    var personaId = petChatPersonaId();
    if (personaId) body.personaId = personaId;
    // 块 ④：手动对话让后端原子停掉旧回合，绝不和新一轮抢槽位。
    if (manual) body.preempt = true;
    fetch(petChatUrl('/api/agent/pet/resume'), {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(body)
    }).then(function (res) {
      if (!res.ok) throw new Error('agent');
      return res.json().catch(function () { return {}; });
    }).then(function (data) {
      if (seq !== petTurnSeq) return;
      // HTTP 200 也可能是 `{ ok:false, error }`：不能吞掉，否则一直挂在「思考中…」。
      if (data && data.ok === false) {
        petChatFail(data.error || '对话服务暂时不可用');
      }
    }).catch(function () {
      if (seq === petTurnSeq) petChatFail('没能连上对话服务，请稍后再试');
    });
  }
  ws.onopen = sendPrompt;
  ws.onerror = function () { if (seq === petTurnSeq) petChatFail('没能连上对话服务，请稍后再试'); };
  ws.onclose = function () {
    // Slice S3：断线不再静默收摊 —— 没吐过正文就报错，吐过正文就正常收尾，
    // 绝不留着「思考中…」挂在页面上。
    if (seq !== petTurnSeq || petChatSocket !== ws) return;
    petChatSocket = null;
    var thinking = petChatThinking;
    if (!petChatStreamed) {
      // 切片 W3：静默思考（主动反应）断线时也不许弹错误占位。
      if (thinking && !petChatSilentThinking) petChatFail('连接已断开，请重试');
      else {
        petChatClearTimeout();
        petChatActive = false;
        petChatThinking = false;
        petChatSource = 'idle';
        setChatBusy(false);
      }
      return;
    }
    petChatDone();
  };
  ws.onmessage = function (ev) {
    if (seq !== petTurnSeq) return;
    var frame = ev.data;
    if (typeof frame === 'string') {
      try { frame = JSON.parse(frame); } catch (e) { return; }
    }
    petChatFrame(frame);
  };
  return true;
}
function petChatStop() {
  // 块 ④：手动停止统一走断连清理（关 WS / 清看门狗 / 补发 stop / 停语音 / 释放槽位）。
  petChatAbortAndCleanup('stop');
}
window.__lunacPetAgentChat = petChatStart;
window.__lunacPetAgentStop = petChatStop;
/// 主进程主动搭话入口：对话槽位忙时返回 `false`，由宿主退回事件自带的整句文案。
window.__lunacPetProactiveChat = function (text, opts) {
  var prompt = String(text == null ? '' : text).trim();
  if (!prompt) return false;
  if (petChatActive || petChatSource !== 'idle') return false;
  // 块 ④：主动反应恒为 `proactive` + 静默思考，绝不锁手动输入框。
  var o = {};
  if (opts && typeof opts === 'object') {
    for (var k in opts) { if (Object.prototype.hasOwnProperty.call(opts, k)) o[k] = opts[k]; }
  }
  o.silentThinking = true;
  o.source = 'proactive';
  // 走与用户对话同一条入口（若已被 `initLunacPetV3` 包装，也会记下本轮状态）。
  if (typeof window.__lunacPetAgentChat === 'function') window.__lunacPetAgentChat(prompt, o);
  else petChatStart(prompt, o);
  return true;
};

// ── 宿主 → 页面 ──
// CMD-055 Item 4：**显示窗专有的消息只在显示窗执行**。控制台加载的是同一份
// host.html，之前这条监听器也照样跑：宿主广播一条 `motion` / `chain`，控制台
// 也跟着执行一遍（重复播动作、重复 `post` 回执引来第二条消息）。控制台自己有
// `consPost` 那条通道，这里直接整段跳过。
/// 显示窗的页内消息分发。WebView2 走 `chrome.webview` 的 message 事件，
/// Electron 走宿主 `executeJavaScript` 调的 `window.__lunacPetDispatchMessage`，
/// 两条入口共用这一份实现（此前只有前者，Electron 显示窗收不到任何控制台消息）。
// ── 独立挂件（Live2D 模型 / 静态贴图）：启动拉取 + 消息分发 + 事件联动 ──
// 显示窗拿到主模型配置后拉一次 `GET /api/pet/accessories`，把已保存的挂件交给引擎层
// （`__lunacPetSyncAccessories`）；之后的增删改全部走 `accessories-sync` 推送。
var petAccessoriesLoaded = false;
function petAccessoriesSync(list) {
  try {
    if (typeof window.__lunacPetSyncAccessories === 'function') {
      window.__lunacPetSyncAccessories(list);
    }
  } catch (e) {}
}
function petNotifyAccessories(eventName) {
  try {
    if (typeof window.__lunacPetNotifyAccessoriesEvent === 'function') {
      window.__lunacPetNotifyAccessoriesEvent(eventName);
    }
  } catch (e) {}
}
function petAccessoriesEnsureLoaded(force) {
  if (IS_CONSOLE) return;
  if (petAccessoriesLoaded && !force) return;
  petAccessoriesLoaded = true;
  try {
    fetch(petChatUrl('/api/pet/accessories'), { cache: 'no-store' })
      .then(function (res) { return res && res.ok ? res.json() : null; })
      .then(function (payload) {
        if (!payload || payload.ok === false) { petAccessoriesLoaded = false; return; }
        petAccessoriesSync(payload.accessories || []);
      })
      .catch(function () { petAccessoriesLoaded = false; });
  } catch (e) { petAccessoriesLoaded = false; }
}

function petHandleMessage(payload) {
  if (IS_CONSOLE) return;
  var m = payload;
  if (m && typeof m === 'object' && m.type === undefined && m.data !== undefined) m = m.data;
  if (typeof m === 'string') { try { m = JSON.parse(m); } catch (e) { return; } }
  if (!m) return;
  // 独立挂件：整表同步（保存 / 删除 / 重排）与单条试播（控制台调试）。
  if (m.type === 'accessories-sync') {
    petAccessoriesLoaded = true;
    petAccessoriesSync(m.accessories || []);
    return;
  }
  if (m.type === 'accessory-trigger') {
    try {
      if (typeof window.__lunacPetTriggerAccessory === 'function') {
        window.__lunacPetTriggerAccessory(m);
      }
    } catch (e) {}
    return;
  }
  if (m.type === 'apply') {
    // CMD-061：动作 / 动作链 / 参数链 / 别名跟着 `apply.config` 一起来 —— 显示窗要用
    // 它们播链（`console-state` 只发给控制台，显示窗拿不到）。
    var incoming = m.config || {};
    // 显示窗也必须留一份配置：表情热键要按名字找 `*.exp3.json` 的 `file`
    // （`extraExpressions` 只在这份配置里）。以前只有控制台分支写 `CONS.config`，
    // 显示窗一直是 null ⇒ 每条表情热键都退回整模切表情，开第二个就把第一个顶掉。
    CONS.config = incoming;
    if (Array.isArray(incoming.motionList)) CONS.motions = incoming.motionList;
    if (Array.isArray(incoming.chains)) CONS.chains = incoming.chains;
    if (incoming.motionChains) CONS.motionChains = incoming.motionChains;
    if (incoming.paramAliases) CONS.paramAliases = incoming.paramAliases;
    if (Array.isArray(incoming.idleMotions)) CONS.idleMotions = incoming.idleMotions;
    // 热键表也随配置来（用户 2026-12-03）：显示窗不给它这份表，重挂模型时就没法把
    // 盘上「开着」的开关重新套回模型（`resumeEnabledHotkeys`）。
    if (Array.isArray(incoming.hotkeys)) CONS.hotkeys = incoming.hotkeys;
    applyConfig(incoming);
    // 主模型配置到齐 ⇒ 自动拉一次挂件表（每个窗口只拉一次）。
    petAccessoriesEnsureLoaded();
    return;
  }
  // Pet V4 切片 C-2：控制台「外观」页签保存并应用后宿主广播 `ui-skin-updated`
  // （兼容 `ui-skin`）；显示窗重新拉一次皮肤配置并应用到 `#galBox`。
  // 消息里已带皮肤对象时直接用，省一次回源往返。
  if (m.type === 'ui-skin-updated' || m.type === 'ui-skin') {
    var skinPayload = m.skin || m.config || null;
    // Pet V5 切片 4：宿主 IPC 只透传 type / id / text，皮肤对象也可能被塞进 `text`（JSON）。
    if (!skinPayload && typeof m.text === 'string' && m.text) {
      try { skinPayload = JSON.parse(m.text); } catch (e) { skinPayload = null; }
    }
    if (typeof window.__lunacPetReloadUiSkin === 'function') {
      window.__lunacPetReloadUiSkin(skinPayload);
    }
    return;
  }
  // Pet V5 切片 5：控制台「配置模型专属触碰」保存后宿主广播 `touch-profile-updated`，
  // 显示窗重读当前模型的 `lunac-touch.json`（消息里已带规范时直接用）。
  if (m.type === 'touch-profile-updated' || m.type === 'touch-profile') {
    var touchPayload = m.profile || m.config || null;
    if (!touchPayload && typeof m.text === 'string' && m.text) {
      try { touchPayload = JSON.parse(m.text); } catch (e) { touchPayload = null; }
    }
    if (typeof window.__lunacPetReloadTouchProfile === 'function') {
      window.__lunacPetReloadTouchProfile(touchPayload);
    }
    return;
  }
  // ── 增量更新：只改参数 / 变换 / 热键 / 动作，**绝不**重新挂载模型 ──
  if (m.type === 'incremental') {
    applyIncremental(m.kind, m.payload);
    return;
  }
  if (m.type === 'shape') {
    // 宿主侧已落盘的联动值（Alt+拖动 / 控制台滑条）：只回填，不再回发 `scale`。
    // CMD-055 Item 2：**只覆盖消息里真的带了的字段**。之前四个字段无条件写
    // `Number(m.x) || 默认值`，控制台只发一个字段时另外三个会被拽回默认 ——
    // 模型一闪就跳回原位（「部分 shape-preview 被清掉」的根因）。
    if (cfg) {
      if (m.scale !== undefined && m.scale !== null) cfg.scale = Number(m.scale) || 1;
      if (m.offsetX !== undefined && m.offsetX !== null) cfg.offsetX = Number(m.offsetX) || 0;
      if (m.offsetY !== undefined && m.offsetY !== null) cfg.offsetY = Number(m.offsetY) || 0;
      if (m.rotation !== undefined && m.rotation !== null) cfg.rotation = Number(m.rotation) || 0;
    }
    if (handle && cfg) {
      try { handle.setScale(cfg.scale); } catch (e) {}
      try { handle.setOffset(cfg.offsetX, cfg.offsetY); } catch (e) {}
      try { handle.setRotation(cfg.rotation); } catch (e) {}
    }
    return;
  }
  if (m.type === 'say' || m.type === 'say-delta' || m.type === 'say-done'
      || m.type === 'say-error' || m.type === 'say-media') { bubbleOn(m); return; }
  // Slice Z2：朗读开始 / 结束也要喂给 `#galBox`（语速同步 + 朗读期间不自动隐藏）。
  // `tts-done` 不提前 `return`，后面的合嘴逻辑仍要照常跑。
  if (m.type === 'tts-start') { petNotifyAccessories('speak'); bubbleOn(m); return; }
  if (m.type === 'tts-done') {
    bubbleOn(m);
    // 波次 2：首句先行合成的接力 —— 第一句播完才送后半段（后端是「新语音顶掉旧语音」）。
    if (typeof window.__lunacPetGalTtsDone === 'function') window.__lunacPetGalTtsDone();
  }
  // 切片 2 第二层（静态兜底）：宿主鼠标钩子命中「桌宠矩形内 Alt + 右键」后按窗口内
  // 局部坐标派发本条消息；缺坐标时居中打开。`forceOpen` 保证只打开、不误关。
  if (m.type === 'open-radial') {
    var rx = Number(m.x);
    var ry = Number(m.y);
    if (!isFinite(rx)) rx = window.innerWidth * 0.5;
    if (!isFinite(ry)) ry = window.innerHeight * 0.5;
    if (typeof window.__lunacPetOpenRadial === 'function') {
      window.__lunacPetOpenRadial(rx, ry, true);
    }
    return;
  }
  if (m.type === 'context-menu' || m.type === 'alt-rclick') {
    // 菜单本体在宿主（原生 Win32）：这条消息只是让页面知道「菜单开了」。
    // 宿主点完菜单项会把具体动作（`reload-model` / `reset-shape` …）单发回来。
    return;
  }
  if (m.type === 'debug') { applyDebug(m.action); return; }
  if (m.type === 'coreIds') {
    try {
      post({ type: 'coreIds', ids: handle ? handle.listCoreIds() : null });
    } catch (e) {
      post({ type: 'coreIds', ids: null, error: String((e && e.message) || e) });
    }
    return;
  }
  if (m.type === 'motion') {
    if (!handle) { post({ type: 'motion', ok: false, error: '模型还没载入' }); return; }
    try {
      // 合成组名与 v1 `MOTION_EXTRA_GROUP` 一致；index 即 `list_motion_files` 内的位置。
      var idx = Number(m.index) || 0;
      if (m.loop) {
        // CMD-055 Item 4：循环得靠动作链（引擎的 `playMotion` 第三参只是重复次数，
        // 单次调用没法「一直循环」）。`ms` 是预计时长，`hardMs` 多给 500ms 兜底，
        // 免得时长算短了链就断在半路。
        var durMs = Number(m.durationMs) || 2600;
        if (typeof handle.playChain === 'function') {
          handle.playChain([{ index: idx, ms: durMs, hardMs: durMs + 500 }], true);
        } else {
          handle.playMotion('Lunac', idx, 0);
        }
      } else if (typeof handle.playChain === 'function' && Number(m.times) > 1) {
        handle.playChain([{ index: idx, ms: Number(m.durationMs) || 2600 }], true);
      } else {
        handle.playMotion('Lunac', idx, 1);
      }
      petMarkInteract();
      petNotifyAccessories('motion');
      post({ type: 'motion', ok: true });
    } catch (e) {
      post({ type: 'motion', ok: false, error: String((e && e.message) || e) });
    }
    return;
  }
  if (m.type === 'motion-stop') {
    // CMD-055 Item 4：停动作走引擎真实存在的接口。
    // 旧代码摸 `handle.motionManager` —— 引擎压根没导出这个字段，`try` 把 TypeError
    // 吃掉，于是「停止」永远没反应。
    try {
      if (handle && typeof handle.stopChain === 'function') handle.stopChain();
      else if (handle && typeof handle.playMotion === 'function') handle.playMotion('Lunac', 0, 1);
    } catch (e) {}
    try { if (handle && typeof handle.setIdleMotions === 'function') handle.setIdleMotions([]); } catch (e) {}
    post({ type: 'motion', ok: true, stopped: true });
    return;
  }
  if (m.type === 'chain') {
    // 动作链：`steps` 里每步 `{ group, index, delayMs }`，按序播；`loop` 决定整链循环。
    // 用一个递增的代号作废上一轮（重新播链时旧链必须停，否则两轮同时推进）。
    petMarkInteract();
    playChain(m.chain, !!m.loop, ++chainToken);
    petNotifyAccessories('motion');
    return;
  }
  if (m.type === 'chain-stop') {
    chainToken += 1;
    post({ type: 'chain', ok: true, stopped: true });
    return;
  }
  if (m.type === 'pin-param') {
    // 参数置顶：把值记进 pagePins，每帧由引擎加载完成后统一写回。
    if (m.param) pagePins[m.param] = Number(m.value) || 0;
    applyPins();
    return;
  }