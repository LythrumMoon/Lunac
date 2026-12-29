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
  img.src = url;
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
});

// ── 对话栏（CMD-035 Item 1）：输入 → 宿主事件队列 → Dart 的 `_sendPetChat` ──
var chatRecording = false;
function openChatBar() {
  var bar = $('chatbar');
  if (!bar) return;
  bar.classList.add('on');
  bubbleLayout();
  // 切片 S2：先让 Electron 宿主拿回真实 Win32 焦点，中文输入法才贴在输入框下方。
  post({ type: 'chat-focus' });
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
/// 一轮回复进行中：停止键可用、输入框锁住（避免叠着问）。
function setChatBusy(busy) {
  var stop = $('chatStop');
  if (stop) stop.disabled = !busy;
  var bar = $('chatbar');
  if (bar) bar.classList.toggle('busy', !!busy);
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
  setChatBusy(true);
}
(function wireChatBar() {
  if (IS_CONSOLE) return;
  var input = $('chatIn');
  if (!input) return;
  input.addEventListener('keydown', function (ev) {
    if (ev.key === 'Enter' && !ev.shiftKey) { ev.preventDefault(); sendChatLine(); }
    if (ev.key === 'Escape') { ev.preventDefault(); closeChatBar(); }
  });
  // 切片 S2：点进 / 聚焦输入框就向宿主要一次真实窗口焦点，修复中文 IME 候选框跳左上角。
  input.addEventListener('mousedown', function () {
    post({ type: 'chat-focus' });
  });
  input.addEventListener('focus', function () {
    post({ type: 'chat-focus' });
  });
  // Slice P1：输入栏右侧重复的 `×` 已移除，关闭统一由 `#galBox` 右上角单枚 `×` 接管。
  $('chatStop').addEventListener('click', function () {
    post({ type: 'pet-chat-stop' });
    setChatBusy(false);
    bubbleShow('已停止。', '');
    bubbleTimer = setTimeout(function () { bubbleClear(0); }, 4000);
  });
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
var petChatSeq = 0;
var petChatStreamed = false;
var petChatTimeout = null;
// 对话槽位是否正在跑一轮（主动搭话据此判断要不要退回事件自带文案）。
var petChatActive = false;
// 切片 W3：本轮是否「静默思考」（主进程主动反应）—— 静默时既不在 `#galBox` 里写
// 「思考中…」，也不在 `#stickerPop` 里弹旋转 SVG。
var petChatSilentThinking = false;
// 还在等本轮第一个回复帧：旧「思考中」状态的唯一判定源（不再依赖 `#galBox` 的类名）。
var petChatThinking = false;

/// Slice S3：一轮对话的首字超时统一在这里掐灭 —— 只在仍属于当前这一轮时动手，
/// 换轮 / 手动停止后旧定时器即使漏跑也不会污染新一轮的气泡。
function petChatClearTimeout() {
  if (petChatTimeout) { clearTimeout(petChatTimeout); petChatTimeout = null; }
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

function petChatToken() {
  var qs = window.__LUNAC_TOKEN_QS__ || '';
  var hit = /[?&]token=([^&]*)/.exec(qs);
  return hit ? decodeURIComponent(hit[1]) : '';
}
function petChatUrl(path) {
  var token = petChatToken();
  if (!token) return path;
  return path + (path.indexOf('?') < 0 ? '?' : '&') + 'token=' + encodeURIComponent(token);
}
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
function petChatDone() {
  petChatClearTimeout();
  petChatActive = false;
  petChatThinking = false;
  setChatBusy(false);
  bubbleOn({ type: 'say-done' });
  petChatDrop();
}
function petChatFail(text) {
  petChatClearTimeout();
  petChatActive = false;
  petChatThinking = false;
  setChatBusy(false);
  bubbleOn({ type: 'say-error', text: text || '对话服务暂时不可用' });
  petChatDrop();
}
function petChatFrame(frame) {
  if (!frame || typeof frame !== 'object') return;
  var type = String(frame.type || '');
  // Slice S3：收到本轮任意一帧就说明服务端还在回话，首字超时立刻撤掉。
  if (type === 'stream_event' || type === 'assistant' || type === 'result' || type === 'error') {
    petChatClearTimeout();
  }
  if (type === 'stream_event') {
    var inner = frame.event || {};
    if (inner.type === 'content_block_delta') {
      var delta = inner.delta || {};
      if (delta.type === 'text_delta' && delta.text) {
        petChatStreamed = true;
        petChatSay(delta.text);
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
    if (whole) { petChatStreamed = true; petChatSay(whole); }
    return;
  }
  if (type === 'result') {
    if (!petChatStreamed && frame.result) petChatSay(frame.result);
    petChatDone();
    return;
  }
  if (type === 'error') petChatFail('本轮回复出错了，请稍后再试');
}
function petChatStart(text, opts) {
  var prompt = String(text == null ? '' : text).trim();
  if (!prompt) return;
  petChatSeq += 1;
  petChatActive = true;
  petChatThinking = true;
  petChatSilentThinking = !!(opts && opts.silentThinking === true);
  var seq = petChatSeq;
  petChatDrop();
  petChatStreamed = false;
  setChatBusy(true);
  bubbleShow('思考中…', 'thinking');
  // Slice S3：45 秒还没等到任何回音就判超时，杜绝「思考中…」无限空转。
  petChatClearTimeout();
  petChatTimeout = setTimeout(function () {
    if (seq !== petChatSeq) return;
    petChatFail('思考超时，请稍后重试');
  }, 45000);
  var proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
  var ws;
  try {
    ws = new WebSocket(proto + '//' + location.host + petChatUrl('/ws/agent/pet'));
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
    if (effort) body.thinkingEffort = String(effort);
    // Slice S3：带上当前激活的人格 ID，后端据此注入对应人格设定。
    var personaId = petChatPersonaId();
    if (personaId) body.personaId = personaId;
    fetch(petChatUrl('/api/agent/pet/resume'), {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(body)
    }).then(function (res) {
      if (!res.ok) throw new Error('agent');
      return res.json().catch(function () { return {}; });
    }).then(function (data) {
      if (seq !== petChatSeq) return;
      // HTTP 200 也可能是 `{ ok:false, error }`：不能吞掉，否则一直挂在「思考中…」。
      if (data && data.ok === false) {
        petChatFail(data.error || '对话服务暂时不可用');
      }
    }).catch(function () {
      if (seq === petChatSeq) petChatFail('没能连上对话服务，请稍后再试');
    });
  }
  ws.onopen = sendPrompt;
  ws.onerror = function () { if (seq === petChatSeq) petChatFail('没能连上对话服务，请稍后再试'); };
  ws.onclose = function () {
    // Slice S3：断线不再静默收摊 —— 没吐过正文就报错，吐过正文就正常收尾，
    // 绝不留着「思考中…」挂在页面上。
    if (seq !== petChatSeq || petChatSocket !== ws) return;
    petChatSocket = null;
    var thinking = petChatThinking;
    if (!petChatStreamed) {
      // 切片 W3：静默思考（主动反应）断线时也不许弹错误占位。
      if (thinking && !petChatSilentThinking) petChatFail('连接已断开，请重试');
      else { petChatActive = false; petChatThinking = false; setChatBusy(false); }
      return;
    }
    petChatDone();
  };
  ws.onmessage = function (ev) {
    if (seq !== petChatSeq) return;
    var frame = ev.data;
    if (typeof frame === 'string') {
      try { frame = JSON.parse(frame); } catch (e) { return; }
    }
    petChatFrame(frame);
  };
}
function petChatStop() {
  petChatSeq += 1;
  petChatActive = false;
  petChatThinking = false;
  petChatClearTimeout();
  petChatDrop();
  setChatBusy(false);
  bubbleOn({ type: 'say-done' });
  fetch(petChatUrl('/api/agent/pet/stop'), {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: '{}'
  }).catch(function () {});
}
window.__lunacPetAgentChat = petChatStart;
window.__lunacPetAgentStop = petChatStop;
/// 主进程主动搭话入口：对话槽位忙时返回 `false`，由宿主退回事件自带的整句文案。
window.__lunacPetProactiveChat = function (text) {
  var prompt = String(text == null ? '' : text).trim();
  if (!prompt) return false;
  if (petChatActive) return false;
  // 走与用户对话同一条入口（若已被 `initLunacPetV3` 包装，也会记下本轮状态）。
  if (typeof window.__lunacPetAgentChat === 'function') window.__lunacPetAgentChat(prompt, arguments[1]);
  else petChatStart(prompt);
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
function petHandleMessage(payload) {
  if (IS_CONSOLE) return;
  var m = payload;
  if (m && typeof m === 'object' && m.type === undefined && m.data !== undefined) m = m.data;
  if (typeof m === 'string') { try { m = JSON.parse(m); } catch (e) { return; } }
  if (!m) return;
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
  if (m.type === 'tts-start') { bubbleOn(m); return; }
  if (m.type === 'tts-done') { bubbleOn(m); }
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