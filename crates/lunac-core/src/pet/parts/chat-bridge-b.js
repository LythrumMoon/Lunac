  // ── 口型同步（CMD-035 Item 4）：宿主按 ~30ms 推一个 0..1 的张口度 ──
  if (m.type === 'mouth') {
    if (!handle || typeof handle.setMouthOpen !== 'function') return;
    var level = m.value === null || m.value === undefined ? null : Number(m.value);
    try { handle.setMouthOpen(level === null || !isFinite(level) ? null : level); } catch (e) {}
    // 口型在动 ⇒ 正在朗读，互动档 60 FPS 保持住。
    petMarkInteract();
    return;
  }
  if (m.type === 'tts-done') {
    // 朗读收尾：无论成功失败都合嘴，失败时用气泡说清楚（不让用户以为「点了没反应」）。
    if (handle && typeof handle.setMouthOpen === 'function') {
      try { handle.setMouthOpen(null); } catch (e) {}
    }
    if (m.ok === false && m.message) bubbleShow('语音：' + m.message, 'err');
    return;
  }
  if (m.type === 'reload-model') {
    // CMD-062 Item 4：「刷新模型」菜单项由宿主发来 —— 这是**唯一**允许绕开同模型
    // 去重守卫的路径（`hardReload = true`），因为用户明确要求从盘上重读资源。
    if (!cfg || (!cfg.model && !cfg.image)) {
      showErr('还没有形象，先在控制台里导入模型');
      return;
    }
    if (cfg.model) {
      // 重挂也是串行的：先撤 ready，挂完再延迟 250ms 续播循环（不并发 playMotion）。
      modelReady = false;
      applyModel(cfg, true).catch(function (e) {
        showErr('Live2D 载入失败：' + (e && e.message ? e.message : e));
      });
    } else if (cfg.image) {
      // 图片形象：换 ci 参数绕过 WebView 缓存，否则拿到的是旧纹理。
      var rsImg = $('img');
      var rsUrl = fsUrl(cfg.image);
      rsImg.src = rsUrl + (rsUrl.indexOf('?') < 0 ? '?' : '&') + 'v=' + Date.now();
      bubbleShow('已刷新形象', '');
      bubbleTimer = setTimeout(function () { bubbleClear(0); }, 2000);
    }
    return;
  }
  if (m.type === 'shape-reset-local') {
    // 「重置模型大小」：宿主已落盘，这里只把内存态与引擎对齐。
    if (cfg) { cfg.scale = 1; cfg.offsetX = 0; cfg.offsetY = 0; cfg.rotation = 0; }
    if (handle) {
      try { handle.setScale(1); } catch (e) {}
      try { handle.setOffset(0, 0); } catch (e) {}
      try { handle.setRotation(0); } catch (e) {}
    } else if (cfg && cfg.image) {
      $('img').style.transform = 'translate(0px,0px) scale(1)';
    }
    return;
  }
  if (m.type === 'chat-busy') { setChatBusy(!!m.busy); return; }
  if (m.type === 'chat-open') { openChatBar(); return; }
  // 热键真的按下去了（CMD-062 Item 3）：宿主收到 `WM_HOTKEY` 就转发这一条，
  // 动作由页面执行 —— 只有页面手里有引擎实例。
  if (m.type === 'hotkey-run') {
    runHotkeyAction(m.action || {});
    return;
  }
  // 热键开 / 关（CMD-062 Item 3）：开 = 立刻套上；关 = 撤销它留下的效果。
  // 表情 / 参数的「关」走分层撤销（见 `revertHotkeyAction`），动作 / 链走停链。
  if (m.type === 'hotkey-toggle') {
    var hkAction = m.action || {};
    if (m.active) {
      var kind = hkAction.type || '';
      if (kind === 'expression') applyHotkeyExpression(String(hkAction.name || hkAction.target || ''));
      else runHotkeyAction(hkAction);
    } else {
      revertHotkeyAction(hkAction);
    }
    return;
  }
  // AI 工具动作（CMD-035 Item 4）：`PetControl` → `ai-action`。解析不到就静默回执
  // （名字来自 AI，可能已过时），页面不弹任何东西。
  if (m.type === 'ai-action') {
    var aiHit = runAiAction(String(m.action || ''), String(m.name || ''), m.value);
    post({ type: 'ai-action', ok: !!aiHit, action: m.action, name: m.name });
    return;
  }
  // 显示 / 隐藏变化（CMD-035 Item 1）：藏起来就停 WebGL 循环，再显示时续上。
  if (m.type === 'visibility') { pauseRendering(!m.visible); return; }
  // ── 控制台 → 显示窗：动作 / 动作链的播放与停止（CMD-061）──
  // 控制台**不挂 Live2D**（没有 handle），所以这几个消息必须由显示窗接：
  // 之前这里一条都没有，页面上的「播放 / 试播 / 停止」等于把消息扔进虚空。
  if (m.type === 'motions-play') {
    var playAt = Number(m.index);
    var playMotion = isFinite(playAt) ? CONS.motions[playAt] : null;
    if (!playMotion) return;
    stopMotionChain();
    playMotionEntry(playMotion, !!m.loop);
    return;
  }
  if (m.type === 'motions-stop') { stopMotionChain(); return; }
  if (m.type === 'chains-play') {
    var chainAt = Number(m.index);
    var picked = isFinite(chainAt) ? CONS.chains[chainAt] : null;
    if (!picked) return;
    // 先停掉上一轮：否则旧链的定时器 / rAF 会与新链叠播。
    stopMotionChain();
    playChain(picked, !!m.loop || !!picked.loop, ++chainToken);
    return;
  }
  if (m.type === 'chains-play-steps') {
    // 编辑器「试播」：直接播草稿步骤（不要求先存盘）。
    stopMotionChain();
    playChain({ name: 'preview', loop: !!m.loop, steps: m.steps || [] }, !!m.loop, ++chainToken);
    return;
  }
  if (m.type === 'chains-stop') { stopMotionChain(); return; }
}
window.__lunacPetDispatchMessage = function (msg) { petHandleMessage(msg); };
if (window.chrome && window.chrome.webview && window.chrome.webview.addEventListener) {
  window.chrome.webview.addEventListener('message', function (ev) { petHandleMessage(ev); });
}

// ── 动作链播放器（Item 7 / CMD-055 Item 4）──
var chainToken = 0;
/// 当前在播的链步骤（引擎的 `onMotionProgress` 回执据此提前推进下一步）。
var chainWait = null;

/// 引擎的动作进度回执（`mountLive2D` 的 `onMotionProgress`）。
/// `elapsed >= ms` 就立刻推进一步 —— 之前每步只能瞎等一个固定延时，
/// 动作短了会卡住、长了会叠着播。
function onMotionProgress(index, elapsed) {
  var wait = chainWait;
  if (!wait) return;
  if (Number(index) !== Number(wait.index)) return;
  var ms = Number(wait.ms) || 0;
  if (ms > 0 && Number(elapsed) >= ms) {
    chainWait = null;
    if (wait.timer) clearTimeout(wait.timer);
    wait.next();
  }
}

function playChain(chain, loop, token) {
  if (!chain || !Array.isArray(chain.steps) || !chain.steps.length) return;
  var steps = chain.steps;
  var at = 0;
  function step() {
    if (token !== chainToken) return; // 被新的一轮取代
    if (at >= steps.length) {
      if (loop) { at = 0; } else { chainWait = null; return; }
    }
    var s = steps[at] || {};
    // CMD-061 Item 4：一步既可以指向 **带参数链的自定义动作**（`motion` 名字 /
    // `motionId`），也可以退回老的「`Lunac` 组 + 下标」。前者先跑动作自己的参数链，
    // 跑完再按 `delayMs` 停住等下一步。
    var named = String(s.motion || s.motionId || '').trim();
    if (named) {
      var entry = findMotionByName(named);
      if (entry) {
        at += 1;
        var sub = motionChainOf(entry.name);
        if (sub && (sub.steps || []).length) {
          playMotionChain(entry, sub, false, token, function () {
            if (token !== chainToken) return;
            var holdMs = Math.max(0, Number(s.delayMs) || 0);
            if (holdMs) {
              // 等待定时器存进 `chainWait`，`stopMotionChain()` 才能取消它。
              var holdWait = { index: -1, ms: holdMs, timer: 0, next: step };
              holdWait.timer = setTimeout(function () {
                if (chainWait === holdWait) { chainWait = null; step(); }
              }, holdMs);
              chainWait = holdWait;
            }
            else step();
          });
          return;
        }
        var idx = CONS.motions.indexOf(entry);
        if (idx >= 0) {
          try { if (handle) handle.playMotion(s.group || 'Lunac', idx, 1); } catch (e) {}
          var waitNamed = { index: idx, ms: Number(s.delayMs) || 1200, timer: 0, next: step };
          waitNamed.timer = setTimeout(function () {
            if (chainWait === waitNamed) { chainWait = null; step(); }
          }, Math.max(80, Number(s.delayMs) || 1200));
          chainWait = waitNamed;
          return;
        }
        // 名字过时了：跳过这一步继续走（不整链卡死）。
        step();
        return;
      }
    }
    var idx = Number(s.index) || 0;
    // `ms` = 预计时长（进度回执据此提前推进）；`hardMs` = 硬超时（引擎没回执时兜底）。
    var ms = Number(s.ms) || Number(s.delayMs) || 1200;
    var hardMs = Number(s.hardMs) || (ms + 500);
    try { if (handle) handle.playMotion(s.group || 'Lunac', idx, 1); } catch (e) {}
    at += 1;
    var wait = { index: idx, ms: ms, timer: 0, next: step };
    wait.timer = setTimeout(function () {
      // 硬超时：引擎没发进度 / 进度信号丢了也要往下走。
      if (chainWait === wait) { chainWait = null; step(); }
    }, Math.max(80, hardMs));
    chainWait = wait;
  }
  step();
}

/// 按名字找动作（先精确、再忽略大小写）。动作清单来自模型目录的 *.motion3.json。
function findMotionByName(name) {
  var want = String(name == null ? '' : name).trim();
  if (!want) return null;
  var list = (CONS && CONS.motions) || [];
  var lower = want.toLowerCase();
  for (var i = 0; i < list.length; i++) {
    var m = list[i] || {};
    if (String(m.name || '') === want) return m;
  }
  for (var j = 0; j < list.length; j++) {
    var n = list[j] || {};
    if (String(n.name || '').toLowerCase() === lower) return n;
  }
  // 名字带不带 `.motion3.json` 都认（用户在弹层里两种都可能写）。
  if (lower.slice(-13) === '.motion3.json') return findMotionByName(want.slice(0, -13));
  return null;
}

// ── AI 工具动作桥（CMD-035 Item 4）：`PetControl` → `ai-action` → 这里 ──
// agent 侧的 `PetControl` 只回一句回执（不碰本机）；真正的效果由 Dart 读到那条
// `tool_use` 后广播 `ai-action` 过来。**词表**（热键键串 / 动作名 / 动作链名 / 参数 id /
// 表情名）由 Dart 在桌宠轮里注入给模型，这里只负责把名字解析回动作、落到模型上。
// 解析不到就静默（名字来自 AI，可能已过时）；没有模型时也静默，不打扰用户。
var MOTION_EXTRA_GROUP = 'Lunac';
function runAiAction(action, name, value) {
  if (!handle) return false;
  var want = String(name == null ? '' : name).trim();
  if (!want && action !== 'auto') return false;
  var lower = want.toLowerCase();
  var motions = (cfg && cfg.extraMotions) || [];
  function motionIndex() {
    for (var i = 0; i < motions.length; i++) {
      var m = motions[i] || {};
      if (String(m.name || '').trim().toLowerCase() === lower) return i;
    }
    return -1;
  }
  function findHotkey(byKeys) {
    var list = (CONS && CONS.hotkeys) || [];
    for (var i = 0; i < list.length; i++) {
      var hk = list[i] || {};
      // 只有显式 `enabled: true` 的条目才算开着（下标热键的「关」= 不参与 AI 点播）。
      if (hk.enabled !== true) continue;
      var hay = byKeys ? hk.keys : hk.name;
      if (String(hay || '').trim().toLowerCase() === lower) return hk;
    }
    return null;
  }
  function findChain() {
    var list = (CONS && CONS.chains) || [];
    for (var i = 0; i < list.length; i++) {
      var chain = list[i] || {};
      if (String(chain.id || '') === want) return chain;
      if (String(chain.name || '').trim().toLowerCase() === lower) return chain;
    }
    return null;
  }
  try {
    if (action === 'motion') {
      var index = motionIndex();
      if (index >= 0) {
        // CMD-061 Item 4：动作若带参数链，AI 点播也走链（否则「点了没反应」）。
        var picked = motions[index] || {};
        var own = motionChainOf(picked.name);
        if (own && (own.steps || []).length) {
          playMotionChain(picked, own, !!own.loop, ++chainToken);
          return true;
        }
        handle.playMotion(MOTION_EXTRA_GROUP, index, 1);
        return true;
      }
      return false;
    }
    if (action === 'param') {
      handle.setParameter(want, typeof value === 'number' ? value : 0);
      return true;
    }
    if (action === 'expression') {
      if (value === 0) handle.resetExpressions();
      else handle.setExpression(want);
      return true;
    }
    if (action === 'chain') {
      var chain = findChain();
      if (!chain) return false;
      var steps = chain.steps || [];
      if (!steps.length) return false;
      playChain(chain, !!chain.loop, ++chainToken);
      return true;
    }
    if (action === 'artmeshColor') {
      // `value` 是打包成整数的 0xRRGGBB（`PetControl` 的 value 只有 number 一种形态）；
      // 越界 / 缺省一律当白 = 原色（等价「取消染色」）。
      var packed = typeof value === 'number' && isFinite(value) ? Math.floor(value) : 0xFFFFFF;
      packed = Math.min(0xFFFFFF, Math.max(0, packed));
      if (typeof handle.setDrawableColor !== 'function') return false;
      handle.setDrawableColor(want, {
        r: ((packed >> 16) & 255) / 255,
        g: ((packed >> 8) & 255) / 255,
        b: (packed & 255) / 255
      });
      return true;
    }
    if (action === 'hotkey') {
      // 优先按键串（AI 侧标识），退而按热键名（AI 可能用了显示名）。
      var hk = findHotkey(true) || findHotkey(false);
      if (!hk) return false;
      runHotkeyAction(hk.action || {});
      return true;
    }
    if (action === 'auto') {
      // 正文里的 `[名字]` 只带名字、不带类型：按「热键键串 → 动作名 → 动作链名 →
      // 表情名」依次尝试，命中即止（都命中不了就静默）。
      var hit = findHotkey(true);
      if (hit) { runHotkeyAction(hit.action || {}); return true; }
      var mi = motionIndex();
      if (mi >= 0) { handle.playMotion(MOTION_EXTRA_GROUP, mi, 1); return true; }
      var autoChain = findChain();
      if (autoChain) {
        playChain(autoChain, !!autoChain.loop, ++chainToken);
        return true;
      }
      handle.setExpression(want); // 认不出的一律是空操作
      return true;
    }
  } catch (e) {
    return false;
  }
  return false;
}

/// 把一条热键的 `action` 落到模型上（AI 桥与「试一下」共用同一分支）。
function runHotkeyAction(action) {
  if (!action || typeof action !== 'object') return;
  var kind = action.type || '';
  if (kind === 'motion') {
    var index = Number(action.index) || 0;
    try { if (handle) handle.playMotion(action.group || MOTION_EXTRA_GROUP, index, 1); } catch (e) {}
    return;
  }
  if (kind === 'expression') {
    // 与开关同一路径：按层叠加，避免把别的表情热键顶掉。
    applyHotkeyExpression(String(action.name || action.target || ''));
    return;
  }
  if (kind === 'param') {
    try {
      if (handle) handle.setParameter(String(action.id || ''), Number(action.value) || 0);
    } catch (e) {}
    return;
  }
  if (kind === 'chain') {
    var chains = (CONS && CONS.chains) || [];
    var chain = chains[Number(action.index) || 0];
    if (chain) playChain(chain, !!chain.loop, ++chainToken);
    return;
  }
  // CMD-076 Item 4：开启穿透前必须确认（文案与宿主 / 控制台面板逐字一致）。
  // 关闭不需要确认；取消就原地不动，绝不偷偷把 WS_EX_TRANSPARENT 加上。
  if (kind === 'toggleThrough') {
    var wasOn = !!(cfg && cfg.clickThrough);
    if (!wasOn && !window.confirm('开启鼠标穿透后，按住 Alt + 鼠标右键可呼出桌宠菜单，确定开启吗？')) {
      return;
    }
    post({ type: 'through', value: !wasOn, persist: true });
    return;
  }
  // 剩下四种要动窗口 / 宿主：交回宿主执行（页面没有权限自己关窗口）。
  post({ type: kind === 'quit' ? 'quit' : kind, text: action.text || '' });
}

/// 关掉某个热键时把它刚套上的状态撤回（CMD-062 Item 3）。
///
/// 只撤「有残留」的三类：表情（会一直挂着）、参数（被钉在一个值上）、动作 / 动作链
/// （停链）。窗口类操作是瞬时事件，没有需要恢复的持久状态。
function revertHotkeyAction(action) {
  if (!handle || !action || typeof action !== 'object') return;
  var kind = action.type || '';
  try {
    if (kind === 'expression') {
      // 分层关掉：只摘自己那一层，别人（另一个热键 / 控制台选的表情）继续生效。
      var layerName = String(action.name || action.target || '');
      // 先把在途的 fetch 作废：否则慢一步回来的结果会把刚关掉的表情又糊上去。
      if (layerName) hotkeyExprSeq[layerName] = (hotkeyExprSeq[layerName] || 0) + 1;
      var hadLayer = !!(layerName && hotkeyExprLayers[layerName]);
      if (hadLayer && typeof handle.setExpressionLayer === 'function') {
        handle.setExpressionLayer(hotkeyExprLayers[layerName].key, null);
        delete hotkeyExprLayers[layerName];
      } else {
        // 它当初是退回「整模互斥表情」上的（或没有分层能力）⇒ 只能整体清。
        handle.resetExpressions();
      }
    } else if (kind === 'param') {
      // 参数回到模型自己的默认值（引擎按 id 查 `parameters` 的 def），没有就写 0。
      var id = String(action.id || '');
      var def = 0;
      var params = (handle.listCoreIds && handle.listCoreIds().parameters) || [];
      for (var i = 0; i < params.length; i++) {
        if (String((params[i] && params[i].id) || '') === id) {
          def = Number(params[i].def) || 0;
          break;
        }
      }
      if (typeof handle.clearParameter === 'function') handle.clearParameter(id);
      else handle.setParameter(id, def);
    } else if (kind === 'motion' || kind === 'chain') {
      if (typeof handle.stopChain === 'function') handle.stopChain();
    }
  } catch (e) {}
}

/// 表情热键的「层」登记表：名字 → `{ key, params }`。
///
/// 关掉时用它摘掉自己那一层，而不是 `resetExpressions()`（那个会把用户从控制台
/// 选的表情一起清掉）。
var hotkeyExprLayers = {};
/// 每条表情热键的落地代际：`revertHotkeyAction` 会 +1 作废还没回来的 fetch。
var hotkeyExprSeq = {};

// ── 表演标签同步执行（`[motion:xxx]` / `[hotkey:xxx]` / `[param:Name=Value]`）──
// 模型可能在回复 / 主动搭话里夹带舞台指令：正文只展示干净文本，指令在收尾时
// 同步落到当前模型的 Live2D 句柄上。中英文冒号与空格都认。
function petPerfRegexes() {
  return {
    motion: /\[\s*motion\s*[:：\s]\s*([^\]\n]+?)\s*\]/gi,
    hotkey: /\[\s*hotkey\s*[:：\s]\s*([^\]\n]+?)\s*\]/gi,
    param: /\[\s*param\s*[:：\s]\s*([^=\]：:＝\n]+?)\s*[=＝]\s*(-?[0-9]*\.?[0-9]+)\s*\]/gi
  };
}

/// 只剥离表演标签（展示 / 朗读用），不触发任何动作；流式未闭合的标签尾巴也一起藏掉。
function petStripPerformanceTags(rawText) {
  var text = String(rawText == null ? '' : rawText);
  var re = petPerfRegexes();
  text = text.replace(re.param, ' ').replace(re.motion, ' ').replace(re.hotkey, ' ');
  text = text.replace(/\[\s*(?:motion|hotkey|param)\b[^\]\n]*$/i, '');
  return text
    .replace(/[ \t]+\n/g, '\n')
    .replace(/\n{3,}/g, '\n\n')
    .replace(/[ \t]{2,}/g, ' ')
    .trim();
}

var petPerfLastKey = '';
var petPerfLastAt = 0;
var petPerfParamTimers = {};

/// 按名字（不区分大小写 / 包含匹配）在当前模型的动作列表里找动作。
function petFindMotionLoose(name) {
  var want = String(name == null ? '' : name).trim();
  if (!want) return null;
  var exact = findMotionByName(want);
  if (exact) return exact;
  var lower = want.toLowerCase();
  var list = ((CONS && CONS.motions) || []).concat((cfg && cfg.extraMotions) || []);
  for (var i = 0; i < list.length; i++) {
    var item = list[i] || {};
    var n = String(item.name || item.id || '').trim().toLowerCase();
    if (!n) continue;
    if (n.indexOf(lower) >= 0 || lower.indexOf(n) >= 0) return item;
  }
  return null;
}

/// 执行一条动作表演指令。
function petRunMotion(name) {
  var want = String(name == null ? '' : name).trim();
  if (!want) return false;
  var hit = petFindMotionLoose(want);
  if (hit) {
    var own = (CONS && CONS.motions) || [];
    if (own.indexOf(hit) >= 0) { playMotionEntry(hit, false); return true; }
    var extra = (cfg && cfg.extraMotions) || [];
    var extraIdx = extra.indexOf(hit);
    if (extraIdx >= 0 && handle && typeof handle.playMotion === 'function') {
      try { handle.playMotion(MOTION_EXTRA_GROUP, extraIdx, 1); return true; } catch (e) {}
    }
    var again = findMotionByName(hit.name || hit.id || '');
    if (again) { playMotionEntry(again, false); return true; }
  }
  // 句柄兜底：把名字当动作组名直接试播（不存在的组引擎会静默忽略）。
  if (handle && typeof handle.playMotion === 'function') {
    try { handle.playMotion(want, 0, 1); return true; } catch (e) {}
  }
  return false;
}

/// 执行一条热键表演指令：按名字匹配已配置的热键表，落同一条 `runHotkeyAction` 分支。
function petRunHotkeyByName(name) {
  var want = String(name == null ? '' : name).trim().toLowerCase();
  if (!want) return false;
  var lists = [];
  if (cfg && Array.isArray(cfg.hotkeys)) lists.push(cfg.hotkeys);
  if (CONS && Array.isArray(CONS.hotkeys) && CONS.hotkeys !== (cfg && cfg.hotkeys)) {
    lists.push(CONS.hotkeys);
  }
  for (var li = 0; li < lists.length; li++) {
    var list = lists[li] || [];
    for (var i = 0; i < list.length; i++) {
      var hk = list[i] || {};
      var n = String(hk.name || '').trim().toLowerCase();
      if (!n) continue;
      if (n === want || n.indexOf(want) >= 0 || want.indexOf(n) >= 0) {
        runHotkeyAction(hk.action || {});
        return true;
      }
    }
  }
  return false;
}

/// 设置一个表情参数，3500ms 后平滑恢复模型默认值（不动 `cfg.params` 持久化调试参数）。
function petRunParam(name, value) {
  var id = String(name == null ? '' : name).trim();
  if (!id || !handle || typeof handle.setParameter !== 'function') return false;
  if (!isFinite(value)) return false;
  var target = Number(value);
  try { handle.setParameter(id, target); } catch (e) { return false; }
  if (petPerfParamTimers[id]) clearTimeout(petPerfParamTimers[id]);
  petPerfParamTimers[id] = setTimeout(function () {
    delete petPerfParamTimers[id];
    if (!handle) return;
    var def = 0;
    try {
      var params = (handle.listCoreIds && handle.listCoreIds().parameters) || [];
      for (var i = 0; i < params.length; i++) {
        if (String((params[i] && params[i].id) || '') === id) {
          def = Number(params[i].def) || 0;
          break;
        }
      }
      if (typeof handle.clearParameter === 'function') handle.clearParameter(id);
      else handle.setParameter(id, def);
    } catch (e) {}
  }, 3500);
  return true;
}

/// 从一段文本里提取并执行表演指令，返回干净展示文本。同一组指令 2500ms 内只触发一次。
function petExtractAndRunPerformance(rawText) {
  var raw = String(rawText == null ? '' : rawText);
  var clean = petStripPerformanceTags(raw);
  var motions = [];
  var hotkeys = [];
  var params = [];
  var re = petPerfRegexes();
  var m;
  while ((m = re.motion.exec(raw))) {
    var mv = String(m[1] || '').trim();
    if (mv) motions.push(mv);
  }
  while ((m = re.hotkey.exec(raw))) {
    var hk = String(m[1] || '').trim();
    if (hk) hotkeys.push(hk);
  }
  while ((m = re.param.exec(raw))) {
    var pn = String(m[1] || '').trim();
    var pv = Number(m[2]);
    if (pn && isFinite(pv)) params.push({ name: pn, value: pv });
  }
  if (motions.length || hotkeys.length || params.length) {
    var key = motions.join('|') + '#' + hotkeys.join('|') + '#' +
      params.map(function (p) { return p.name + '=' + p.value; }).join('|');
    var now = Date.now();
    if (key !== petPerfLastKey || now - petPerfLastAt > 2500) {
      petPerfLastKey = key;
      petPerfLastAt = now;
      for (var i = 0; i < motions.length; i++) { try { petRunMotion(motions[i]); } catch (e) {} }
      for (var j = 0; j < hotkeys.length; j++) { try { petRunHotkeyByName(hotkeys[j]); } catch (e) {} }
      for (var k = 0; k < params.length; k++) {
        try { petRunParam(params[k].name, params[k].value); } catch (e) {}
      }
    }
  }
  return clean;
}

/// 模型目录（`cfg.model` 去掉文件名），给 model3.json 里的相对表情路径拼绝对路径。
function modelDir() {
  var m = String((cfg && cfg.model) || '');
  if (!m) return '';
  var cut = Math.max(m.lastIndexOf('\\'), m.lastIndexOf('/'));
  return cut > 0 ? m.slice(0, cut + 1) : '';
}

/// 按名字找表情文件的**绝对路径**。找不到返回 `''`。
///
/// 三个来源依次尝试：`model3.json` 里登记的表情（相对路径）、模型目录里独立
/// 的 `*.exp3.json`（配置的 `extraExpressions`，已经是绝对路径）、`model-meta`
/// 的副本。名字比对忽略大小写和 `.exp3.json` 后缀 —— 热键里存的是显示名。
function resolveExpressionFile(name) {
  var want = String(name || '').trim();
  if (!want) return '';
  var lower = want.toLowerCase().replace(/\.exp3\.json$/, '');
  function nameOf(v) {
    return String(v || '').trim().toLowerCase().replace(/\.exp3\.json$/, '');
  }
  function abs(file) {
    var f = String(file || '').trim();
    if (!f) return '';
    if (/^[a-zA-Z]:[\\/]/.test(f) || f.slice(0, 2) === '\\\\') return f;
    return modelDir() + f.replace(/^[\\/]+/, '');
  }
  function look(list) {
    for (var i = 0; i < list.length; i++) {
      var item = list[i] || {};
      if (nameOf(item.name || item.Name || item.id) !== lower) continue;
      var f = abs(item.file || item.File || '');
      if (f) return f;
    }
    return '';
  }
  var hit = look(modelExpressions);
  if (hit) return hit;
  hit = look((cfg && cfg.extraExpressions) || []);
  if (hit) return hit;
  hit = look((CONS && CONS.config && CONS.config.extraExpressions) || []);
  if (hit) return hit;
  return look((lastModelMeta && lastModelMeta.expressions) || []);
}

/// 把某条表情热键套上一层（CMD-062 Item 3）。
///
/// 引擎的 `setExpressionLayer(key, params)` 只吃**已解析的**参数表，不吃名字：
/// 这里先按名字找到 `*.exp3.json` 的绝对路径，取回它的 `Parameters` 再交过去。
/// 每一层按热键名登记 → 多条表情热键**叠加**生效（后开的不再顶掉先前那条）。
/// 实在拿不到文件才退回整模表情切换（那种情况本来就只有一条能显示）。
function applyHotkeyExpression(name) {
  if (!handle || !name) return;
  var seq = (hotkeyExprSeq[name] || 0) + 1;
  hotkeyExprSeq[name] = seq;
  var file = resolveExpressionFile(name);
  if (!file || typeof handle.setExpressionLayer !== 'function') {
    // 拿不到文件 ⇒ 退回老行为（整模表情），至少「开了」是有效果的。
    try { handle.setExpression(name); } catch (e) {}
    return;
  }
  fetch(fsUrl(file))
    .then(function (res) { return res.json(); })
    .then(function (doc) {
      if (hotkeyExprSeq[name] !== seq) return; // 期间被关掉了
      var params = (doc && doc.Parameters) || [];
      if (!params.length) { try { handle.setExpression(name); } catch (e) {} return; }
      var key = 'hk:' + name;
      handle.setExpressionLayer(key, params);
      hotkeyExprLayers[name] = { key: key, params: params };
    })
    .catch(function () {
      if (hotkeyExprSeq[name] !== seq) return;
      try { handle.setExpression(name); } catch (e) {}
    });
}

/// 模型刚挂上时，把盘上「开着」的热键重新套回模型（用户 2026-12-03）。
///
/// 开关的持久化在 `lunac.hotkeys.json` 的 `enabled`，控制台只负责显示真假；
/// 真正落到模型上的效果必须在这里补一遍 —— 否则重开桌宠 / 重挂模型后，
/// 列表里明明是「开」，模型上却什么都没有（开关状态与效果脱钩）。
///
/// 只补「有持久残留」的两类：表情（分层，可叠加）和参数（被钉住的值）。
/// 动作 / 动作链 / 窗口类都是瞬时事件，重放等于用户没按就替他一直播，不做。
function resumeEnabledHotkeys() {
  if (!handle) return;
  var list = (CONS && CONS.hotkeys) || [];
  for (var i = 0; i < list.length; i++) {
    var hk = list[i] || {};
    // 与 `renderHotkeys` / AI 点播同一口径：只有显式 `enabled: true` 才算开着。
    if (hk.enabled !== true) continue;
    var action = (hk.action && typeof hk.action === 'object') ? hk.action : null;
    if (!action) continue;
    if (action.type === 'expression') {
      var name = String(action.name || action.target || '');
      if (name) applyHotkeyExpression(name);
    } else if (action.type === 'param') {
      var id = String(action.id || '');
      if (!id) continue;
      try { handle.setParameter(id, Number(action.value) || 0); } catch (e) {}
    }
  }
}

// 模型调试（v1「模型调试」页的事件同义）：换表情 / 钉参数。
// 引擎句柄与 v1 同一份（`live2d-engine.js`），方法名逐字一致。
function applyDebug(a) {
  if (!a || typeof a !== 'object') return;
  if (!handle) { post({ type: 'debug', ok: false, error: '模型还没载入' }); return; }
  try {
    if (typeof a.expression === 'string') {
      if (a.expression) handle.setExpression(a.expression);
      else handle.resetExpressions();
    }
    if (a.param && typeof a.param.id === 'string' && a.param.id) {
      handle.setParameter(a.param.id, Number(a.param.value) || 0);
    }
    post({ type: 'debug', ok: true });
  } catch (e) {
    post({ type: 'debug', ok: false, error: String((e && e.message) || e) });
  }
}

// 页面准备好了：向宿主要当前配置（宿主也在 NavigationCompleted 时补发一次，双保险）。