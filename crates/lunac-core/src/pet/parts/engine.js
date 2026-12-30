'use strict';
// ⚠️ 这必须是脚本第一行语义：后面所有共用代码（fsUrl / $ / post / 引擎初始化）都要在
// 「显示窗还是控制台」这个判断之后才有意义，v1 的坑就是把它埋在中段、导致显示窗的
// 消息监听先注册了一遍控制台分支。
var IS_CONSOLE = new URLSearchParams(location.search).get('mode') === 'console';
// ── 与宿主同源的资源地址（规则与 rust/src/pet.rs 的 hex_encode 一致）──
var ENC = new TextEncoder();
function fsUrl(p) {
  var bytes = ENC.encode(p), out = '';
  for (var i = 0; i < bytes.length; i++) out += bytes[i].toString(16).padStart(2, '0');
  return 'https://lunac.pet/fs/' + out;
}
// v1 的引擎 bundle 在模块求值时会读这两个 Tauri 注入的成员：
//   · convertFileSrc(绝对路径) → 走我们的自定义源（同源，fetch / 纹理都能过）；
//   · invoke('list_expression_files') 我们没有宿主命令 ⇒ 明确拒绝，引擎会降级为
//     「只用 model3.json 声明的表情」（见 live2d.ts 的 try/catch）。
window.__TAURI_INTERNALS__ = {
  convertFileSrc: fsUrl,
  invoke: function () { return Promise.reject(new Error('lunac pet host: invoke 不可用')); }
};

var cfg = null;
var enginePromise = null;
var handle = null;
var mountedKey = '';
/// CSS-2：全黑剪影自愈次数（透明窗冷启动时纹理上传静默失败留下的纯黑轮廓）。
/// 采样确认轮廓在但 RGB 全黑才 +1，采样正常立刻归零；最多重建 2 次，避免死循环。
var blackSilhouetteRetries = 0;
/// 上面那个计数是按模型路径记账的：换模型时归零，否则上一具模型把 2 次配额
/// 用光后，换成另一具同样全黑的模型就再也不会有自愈机会了。
var blackSilhouetteModelKey = '';
var motionGroup = '';
/// 当前模型 model3.json 声明的表情清单（`[{name, file}]`）：引擎不导出表达式 getter。
var modelExpressions = [];
/// 挂载代际：每次 `applyModel` 自增；await 回来时代际变了就丢掉这次结果。
var applySeq = 0;
/// Batch 13：首次挂载进行中（引擎 import / 纹理解码期间）。此刻任何重绑定请求
/// 都必须让路 —— 再发一次 `applyModel` 会把正在挂的那套销毁，用户看到的就是
/// 一具黑色剪影。
var mounting = false;
/// 动作清单变过（新建 / 改名 / 删除 / 恢复）后，下一次 `apply` 必须重挂模型。
var reloadPending = false;
/// Pet V4 切片 D：模型挂好并画出首帧后才置 true。循环动作的自动续播必须等它 ——
/// 冷启动 / 刷新模型时「并发 applyModel + playMotion」是 Live2D 内核崩溃（闪退）的直接原因。
var modelReady = false;
/// 循环动作续播定时器（固定 250ms：等 Cubism 内核把首帧与物理稳定下来）。
var loopResumeTimer = 0;
/// 已续播过的循环键（`activeLoopMotionId|activeLoopChainId`）：同一份键不重复播，
/// 否则每次配置增量更新（拖滑条 / 改缩放）都会把循环动作从头重来一遍。
var loopAppliedKey = '';
/// 上一份皮肤配置 JSON：真的变了才重拉图 / 重上九宫格。
var lastUiSkinJson = '';
/// 模型就绪后延迟多久再恢复循环动作（毫秒）。
var LOOP_RESUME_DELAY_MS = 250;
var rafId = 0;
var t0 = performance.now();
var dragging = false;

function post(o) { try { window.chrome.webview.postMessage(o); } catch (e) {} }
function $(id) { return document.getElementById(id); }
function showErr(msg) {
  var el = $('err');
  el.textContent = String(msg || '未知错误');
  el.style.display = 'block';
  post({ type: 'error', message: String(msg || '') });
}
function clearErr() { $('err').style.display = 'none'; }

// ── 引擎（与 v1 完全同一份：Core 先注入，再动态 import 渲染器）──
// 两个文件的加载失败必须**分开报**：用户修的时候通常只缺其中一个，
// 一句「引擎加载失败」会让人两个都去翻。
var ENGINE_HINT = '<exe>\\plugins\\pet\\engine\\';
function loadEngine() {
  if (enginePromise) return enginePromise;
  enginePromise = new Promise(function (resolve, reject) {
    var s = document.createElement('script');
    s.src = 'https://lunac.pet/engine/live2dcubismcore.min.js';
    s.async = false;
    s.onload = function () { resolve(); };
    s.onerror = function () {
      reject(new Error('live2dcubismcore.min.js 加载失败（缺 ' + ENGINE_HINT +
        'live2dcubismcore.min.js）'));
    };
    document.head.appendChild(s);
  }).then(function () {
    return import('https://lunac.pet/engine/live2d-engine.js').catch(function (e) {
      throw new Error('live2d-engine.js 加载失败（缺 ' + ENGINE_HINT + 'live2d-engine.js）：' +
        ((e && e.message) || e));
    });
  }).catch(function (e) {
    // **必须是这一句**：被拒的 promise 一旦留在缓存里，之后每次换模型都拿到同一个
    // 失败结果 —— 用户修好文件（或崩过一次后重挂）也永远起不来。
    enginePromise = null;
    throw e;
  });
  return enginePromise;
}

function stopBreath() { if (rafId) cancelAnimationFrame(rafId); rafId = 0; }
function startBreath() {
  stopBreath();
  var img = $('img');
  function tick(now) {
    // Slice H2：只有「纯图片模式」（`cfg.image` 且没有 `cfg.model`）才需要漂移；
    // 挂件的 dynamicRules 也复用这一条 rAF（**不新建**第二条循环）。
    // 两者都不需要时直接停表（`rafId = 0` 且不再递归安排），零空转。
    var drift = !!(cfg && !cfg.model && cfg.image);
    var accFrame = accessoryNeedsFrame();
    if (!drift && !accFrame) { rafId = 0; return; }
    if (drift) {
      var wobble = Math.sin((now - t0) / 1400) * 3;
      // translate 放在 scale 之前 ⇒ 位移是屏幕像素（与 v1 imgTransform 同口径）。
      img.style.transform = 'translate(' + cfg.offsetX + 'px,' + (cfg.offsetY + wobble) + 'px) scale(' + cfg.scale + ')';
    }
    if (accFrame) accessoryTick(now);
    rafId = requestAnimationFrame(tick);
  }
  rafId = requestAnimationFrame(tick);
}

function destroyModel() {
  if (handle) { try { handle.destroy(); } catch (e) {} }
  handle = null;
  // Slice H2：句柄没了 ⇒ 限帧状态作废，下一具模型重新探测。
  petFpsApplied = 0;
  petFpsSettable = null;
  mountedKey = '';
  motionGroup = '';
  // Pet V4 切片 D：引擎实例没了 ⇒ 不再 ready，挂着的续播定时器一并作废；
  // `loopAppliedKey` 也必须清掉，否则上下文丢失后重建好的模型会以为「这份循环
  // 已经续播过了」而永远不再播。
  modelReady = false;
  loopAppliedKey = '';
  if (loopResumeTimer) { clearTimeout(loopResumeTimer); loopResumeTimer = 0; }
  // 引擎实例没了，它上面的表情分层也一并消失：登记表必须清空，
  // 否则「关一条表情热键」会去摘一个不存在的层，模型上真正挂着的那条摘不掉。
  hotkeyExprLayers = {};
  hotkeyExprSeq = {};
  var l2d = $('l2d');
  l2d.innerHTML = '';
  l2d.style.display = 'none';
}

function applyImage(c) {
  destroyModel();
  $('empty').style.display = 'none';
  var img = $('img');
  img.src = fsUrl(c.image);
  img.style.display = 'block';
  img.style.transform = 'translate(' + c.offsetX + 'px,' + c.offsetY + 'px) scale(' + c.scale + ')';
  startBreath();
}

/// Pet V4 切片 D：同模型去重判定 —— 新推来的 `config.model` 与当前已挂载的模型路径
/// **完全一致**、句柄还在、WebGL 上下文没丢，才算「同一个模型」。
function isSameMountedModel(c) {
  if (!c || !handle || !mountedKey) return false;
  var next = c.model == null ? '' : String(c.model);
  if (!next || next !== String(mountedKey)) return false;
  return !isCanvasContextLost();
}

/// 同模型路径下**只做增量**：缩放 / 位置 / 旋转 / 循环清单 / 皮肤。
/// 绝不碰 WebGL / Cubism 实例本身 —— 重挂一次就是内核重建一次。
function applyModelIncremental(c) {
  if (!c) return;
  if (handle) {
    try { handle.setScale(c.scale); } catch (e) {}
    try { handle.setOffset(c.offsetX, c.offsetY); } catch (e) {}
    try { handle.setRotation(c.rotation); } catch (e) {}
    // 「循环常驻」清单可以随时换，不用重挂模型。
    try { if (handle.setIdleMotions) handle.setIdleMotions(c.idleMotions || []); } catch (e) {}
    // 动作清单变了（CMD-055 Item 4）：引擎有增量接口就走它；没有就留到下次换模型，
    // 反正不再用「销毁重建」来让它生效。
    try {
      if (typeof handle.setExtraMotions === 'function') handle.setExtraMotions(c.extraMotions || []);
    } catch (e) {}
  }
  applyUiSkinIncremental(c);
}

/// 皮肤（`#galBox` 九宫格）跟着配置增量刷新：内容真的变了才重画。
function applyUiSkinIncremental(c) {
  if (!c || !c.uiSkin) return;
  var json = '';
  try { json = JSON.stringify(c.uiSkin); } catch (e) { json = ''; }
  if (!json || json === lastUiSkinJson) return;
  lastUiSkinJson = json;
  try {
    if (typeof window.__lunacPetReloadUiSkin === 'function') window.__lunacPetReloadUiSkin(c.uiSkin);
  } catch (e) {}
}

async function applyModel(c, hardReload) {
  // ── Pet V4 切片 D：严格的同模型去重守卫 ──
  // 新推来的 `config.model` 与当前已挂载的 Live2D 模型路径完全一致 ⇒ 只执行
  // 缩放 / 位置 / 旋转 / 循环 / 皮肤的增量更新，**绝不**销毁重建 WebGL / Cubism 实例。
  // 唯一的例外是用户自己点了右键菜单的「刷新模型」（`reload-model` → hardReload），
  // 那时才允许把整套资源从盘上重读一遍。
  if (!hardReload && isSameMountedModel(c)) {
    applyModelIncremental(c);
    reloadPending = false;
    return;
  }
  // Batch 13：进入异步挂载前先立旗（`__lunacPetRebind` 见到 `mounting` 直接
  // 让路），并在「本次仍是最新代际」的结束路径上撤旗。少这道闸，刚建窗口时
  // 宿主补发的那一次重绑定会把正在挂载的引擎实例销毁 —— 只剩黑色剪影。
  mounting = true;
  var token = ++applySeq;
  try {
    await mountModelNow(c, token);
  } finally {
    if (token === applySeq) mounting = false;
  }
}

/// `applyModel` 的慢路径：import 引擎 → 挂模型 → 恢复表情 / 参数 / 置顶。
async function mountModelNow(c, token) {
  var l2d = $('l2d');
  stopBreath();
  $('img').style.display = 'none';
  $('empty').style.display = 'none';
  destroyModel();
  l2d.style.display = 'block';
  var mod;
  try {
    mod = await loadEngine();
  } catch (e) {
    // CMD-062 Item 2：过时的失败不许收掉已经挂好的新模型。导入后连着两条 apply，
    // 旧的那条 token 已作废，它再 `showErr` + 藏模型就是「导入了但形象没了」。
    if (token !== applySeq) return;
    // 引擎起不来要给用户看得懂的一句话（核心文件缺失是最常见的原因）。
    showErr('Live2D 引擎加载失败：' + ((e && e.message) || e));
    return;
  }
  if (token !== applySeq) return;
  // CSS-2：透明窗刚打开时 `#l2d` 可能还是 0×0（布局没落定）—— 这时候建 WebGL
  // 画布 / 上传贴图会静默失败，用户看到的就是一具全黑剪影。最多等 45 帧。
  await waitStageReady(l2d, token);
  if (token !== applySeq) return;
  var h;
  try {
    h = await mod.mountLive2D(l2d, {
    modelPath: c.model,
    scale: c.scale,
    offsetX: c.offsetX,
    offsetY: c.offsetY,
    rotation: c.rotation,
    // 「预设动作」页扫到的 *.motion3.json：按清单顺序注入 `Lunac` 合成组，下标即行号。
    // 引擎只认 `file` 字段（见 `live2d-engine.js` 的 `m.file`），缺了就整条丢掉。
    extraMotions: c.extraMotions || [],
    // CMD-055 Item 4：「循环常驻」动作清单要真的传进引擎，否则勾了没反应。
    idleMotions: c.idleMotions || [],
    // CMD-062 Item 3：模型目录里独立的 `*.exp3.json`（不在 model3.json 里登记的）
    // 也要能挂上 —— 少这一项，页面上的「表情」列表点了一半是空的。
    extraExpressions: c.extraExpressions || [],
    // 动作进度回执：`playChain` 靠它排下一步（没有它就只能瞎等一个固定延时）。
    onMotionProgress: function (index, elapsed) { onMotionProgress(index, elapsed); },
    // 与 v1 缺省窗口下的参考模型区同值（pet-window-size 的 STAGE_W / STAGE_H）。
    refStageW: 300,
    refStageH: 400
  });
  } catch (e) {
    // CMD-062 Item 2：同上 —— 作废的那次挂载失败，不许把新模型藏起来。
    if (token !== applySeq) return;
    showErr('模型挂载失败：' + ((e && e.message) || e));
    l2d.style.display = 'none';
    $('empty').style.display = 'block';
    return;
  }
  if (token !== applySeq) {
    // 这次挂载已经过时：立刻销毁，别让它留在页面上。
    try { h.destroy(); } catch (e) {}
    return;
  }
  handle = h;
  mountedKey = c.model;
  // Slice H2：新句柄上来先按当前互动状态设一次帧率（互动 60 / 待机 30）。
  try { petSyncFpsForHandle(); } catch (e) {}
  // Batch A：覆层 / 圈选窗口切换会让 GPU 上下文短暂丢失，不 preventDefault 的话
  // 浏览器不会再发 restored，模型就直接消失。这里直接钉在 canvas 自身上。
  try {
    var mountedCanvas = l2d.querySelector && l2d.querySelector('canvas');
    if (mountedCanvas && typeof mountedCanvas.addEventListener === 'function') {
      mountedCanvas.addEventListener('webglcontextlost', function (e) {
        try { if (e && e.preventDefault) e.preventDefault(); } catch (err) {}
      }, false);
      // X1：显存崩溃 / 驱动重置后 canvas 自己会收到 `webglcontextrestored`，
      // 这里接住并按当前配置安全重载一次模型（`scheduleContextRestore` 自带 320ms 防抖）。
      mountedCanvas.addEventListener('webglcontextrestored', function () {
        scheduleContextRestore();
      }, false);
    }
    // CSS-2：挂好 900ms 后对画布做一次 24×24 离屏采样，确认不是「有轮廓但全黑」。
    scheduleBlackSilhouetteCheck(mountedCanvas, c, h, token);
  } catch (e) {}
  // CMD-055 Item 4：配置更新时把「循环常驻」清单同步给引擎（幂等，重复调用无害）。
  try { if (h.setIdleMotions) h.setIdleMotions(c.idleMotions || []); } catch (e) {}
  // 点击互动：优先用模型自己声明的第一个动作组（v1 靠热键播动作；这里给一个无控制台入口）。
  motionGroup = '';
  modelExpressions = [];
  try {
    var def = await (await fetch(fsUrl(c.model))).json();
    var groups = Object.keys((def.FileReferences && def.FileReferences.Motions) || {});
    if (groups.length) motionGroup = groups[0];
    // 表情清单：引擎没导出 getter，只能从 model3.json 读（`Name` 缺省用文件名）。
    var exps = (def.FileReferences && def.FileReferences.Expressions) || [];
    if (Array.isArray(exps)) {
      exps.forEach(function (e) {
        if (!e) return;
        if (typeof e === 'string') { modelExpressions.push({ name: e, file: e }); return; }
        var file = e.File || e.file || '';
        modelExpressions.push({ name: e.Name || e.name || file, file: file });
      });
    }
  } catch (e) {}
  if (token !== applySeq) return;
  // 恢复该模型持久化的表情 / 参数（v1 同口径：按模型路径分键，切回旧模型时恢复它自己的）。
  try {
    var ex = (c.expressions && c.expressions[c.model]) || '';
    if (ex) handle.setExpression(ex);
    var ps = (c.params && c.params[c.model]) || {};
    for (var id in ps) {
      if (Object.prototype.hasOwnProperty.call(ps, id)) handle.setParameter(id, Number(ps[id]) || 0);
    }
  } catch (e) {}
  // 参数置顶（控制台「调试」页记下的），模型刚载入时统一写一遍。
  applyPins();
  // 盘上「开着」的热键效果要跟着模型一起回来（用户 2026-12-03）。
  resumeEnabledHotkeys();
  // 把这份模型的能力报给宿主：控制台的调试滑条 / 表情按钮都靠它生成
  // （控制台自己没有引擎实例，只能拿副本）。
  publishModelMeta(c.model);
  // Pet V5 切片 5：切模型后重读该模型目录下的 `lunac-touch.json`（模型专属触碰规范）。
  try {
    if (typeof window.__lunacPetReloadTouchProfile === 'function') {
      window.__lunacPetReloadTouchProfile(null);
    }
  } catch (e) {}
  // Pet V4 切片 D：模型挂好 + 首帧画出来之后才置 `modelReady`，再延迟 250ms
  // 按 `pet-state.json` 里记着的循环 ID 自动续播（`activeLoopMotionId` /
  // `activeLoopChainId`）。冷启动 / 刷新模型时「并发 applyModel + playMotion」
  // 正是 Live2D 内核崩溃的直接原因，这一拍必须等。
  requestAnimationFrame(function () {
    if (token !== applySeq) return;
    modelReady = true;
    restoreAuthoritativeTransform(token);
    scheduleLoopResume();
    accessoryEnsureLoop();
  });
}

/// Pet V5：冷启动 / 刷新模型挂好后，以 daemon 的 `GET /api/pet/config` 为唯一真源
/// 还原缩放 / 旋转 / 偏移与循环动作（显示窗自己记的值与 daemon 漂移时以 daemon 为准）。
function restoreAuthoritativeTransform(token) {
  if (IS_CONSOLE || !cfg) return;
  if (typeof fetch !== 'function') return;
  fetch(petChatUrl('/api/pet/config'), { cache: 'no-store' })
    .then(function (res) { return res && res.ok ? res.json() : null; })
    .then(function (payload) {
      if (token !== applySeq || !payload || !payload.config || !cfg) return;
      var c = payload.config;
      var num = function (v) { return typeof v === 'number' && isFinite(v); };
      if (num(c.scale)) cfg.scale = c.scale;
      if (num(c.rotation)) cfg.rotation = c.rotation;
      if (num(c.offsetX)) cfg.offsetX = c.offsetX;
      if (num(c.offsetY)) cfg.offsetY = c.offsetY;
      if (typeof c.activeLoopMotionId === 'string') cfg.activeLoopMotionId = c.activeLoopMotionId;
      if (typeof c.activeLoopChainId === 'string') cfg.activeLoopChainId = c.activeLoopChainId;
      if (handle) {
        try { handle.setScale(cfg.scale); } catch (e) {}
        try { handle.setOffset(cfg.offsetX, cfg.offsetY); } catch (e) {}
        try { handle.setRotation(cfg.rotation); } catch (e) {}
      }
      // 权威配置里可能带着上次记下的循环动作：再排一拍 250ms 续播。
      scheduleLoopResume();
    })
    .catch(function () {});
}

/// 动作 id / 名字 → 动作条目（自动续播 `activeLoopMotionId` 用）。
function findMotionByKey(key) {
  var want = String(key == null ? '' : key).trim();
  if (!want) return null;
  var list = (CONS && CONS.motions) || [];
  for (var i = 0; i < list.length; i++) {
    var m = list[i] || {};
    if (m.id && String(m.id) === want) return m;
  }
  return findMotionByName(want);
}

/// 动作链 id / 名字 → 链条目（自动续播 `activeLoopChainId` 用）。
function findChainByKey(key) {
  var want = String(key == null ? '' : key).trim();
  if (!want) return null;
  var list = (CONS && CONS.chains) || [];
  var lower = want.toLowerCase();
  for (var i = 0; i < list.length; i++) {
    var c = list[i] || {};
    if (c.id && String(c.id) === want) return c;
  }
  for (var j = 0; j < list.length; j++) {
    var n = list[j] || {};
    if (String(n.name || '').trim().toLowerCase() === lower) return n;
  }
  return null;
}

/// 按配置里的 `activeLoopMotionId` / `activeLoopChainId` 恢复循环播放。
/// 同一份键只播一次（配置增量更新不会把循环从头重来）；两个都空 ⇒ 停掉并清键。
function applyLoopState() {
  if (IS_CONSOLE || !cfg) return;
  var motionId = String(cfg.activeLoopMotionId || '').trim();
  var chainId = String(cfg.activeLoopChainId || '').trim();
  if (!motionId && !chainId) {
    if (loopAppliedKey) {
      loopAppliedKey = '';
      stopMotionChain();
    }
    return;
  }
  var key = motionId + '|' + chainId;
  if (key === loopAppliedKey) return;
  // 还没 ready（首次挂载 / 刷新进行中）：让路，`mountModelNow` 画完首帧会再叫。
  if (!modelReady || !handle || mounting) return;
  // 先把目标解析出来再停、再记键：解析不到（动作清单还没送到 / 条目已删）时
  // 绝不能把键记成「已续播」，否则下一次就再也不会重试，而且白白把正在播的停了。
  var chain = chainId ? findChainByKey(chainId) : null;
  var entry = (!chain && motionId) ? findMotionByKey(motionId) : null;
  if (!chain && !entry) return;
  loopAppliedKey = key;
  stopMotionChain();
  if (chain) { playChain(chain, true, ++chainToken); return; }
  if (entry) playMotionEntry(entry, true);
}

/// 延迟 `LOOP_RESUME_DELAY_MS`（250ms）后再恢复循环动作：模型刚挂好那一拍绝不播。
function scheduleLoopResume() {
  if (IS_CONSOLE) return;
  if (loopResumeTimer) { clearTimeout(loopResumeTimer); loopResumeTimer = 0; }
  loopResumeTimer = setTimeout(function () {
    loopResumeTimer = 0;
    applyLoopState();
  }, LOOP_RESUME_DELAY_MS);
}

/// 从引擎读一份「这个模型有哪些参数 / 表情 / 部件」，推给宿主再转给控制台。
/// 读不到就报空表 —— 控制台会显示「模型载入后这里才有…」，不留空白页。
function publishModelMeta(modelPath) {
  var meta = { model: modelPath, parameters: [], expressions: [], parts: [], hasPhysics: false };
  if (handle) {
    try {
      var ids = handle.listCoreIds() || {};
      var ranges = ids.parameterRanges || {};
      (ids.parameters || []).forEach(function (id) {
        var r = ranges[id] || {};
        meta.parameters.push({
          id: id,
          min: Number.isFinite(Number(r.min)) ? Number(r.min) : -1,
          max: Number.isFinite(Number(r.max)) ? Number(r.max) : 1,
          def: Number.isFinite(Number(r.def)) ? Number(r.def) : 0,
          value: (function () { try { return Number(handle.getParameter(id)) || 0; } catch (e) { return 0; } })()
        });
      });
      meta.parts = Array.isArray(ids.parts) ? ids.parts : [];
      // 表情列表：引擎没有导出 getter，只能用上面从 model3.json 读到的清单。
      meta.expressions = modelExpressions.slice();
    } catch (e) {}
  }
  post({ type: 'model-meta', meta: meta });
}

function applyIncremental(kind, payload) {
  if (IS_CONSOLE) return false;
  if (!cfg) return false;
  if (kind === 'setTransform' && payload) {
    if (payload.scale !== undefined && payload.scale !== null) cfg.scale = Number(payload.scale) || cfg.scale || 1;
    if (payload.rotation !== undefined && payload.rotation !== null) cfg.rotation = Number(payload.rotation) || 0;
    if (payload.offsetX !== undefined && payload.offsetX !== null) cfg.offsetX = Number(payload.offsetX) || 0;
    if (payload.offsetY !== undefined && payload.offsetY !== null) cfg.offsetY = Number(payload.offsetY) || 0;
    if (handle) {
      try { handle.setScale(cfg.scale); } catch (e) {}
      try { handle.setOffset(cfg.offsetX, cfg.offsetY); } catch (e) {}
      try { handle.setRotation(cfg.rotation); } catch (e) {}
    } else if (cfg.image && $('img')) {
      $('img').style.transform = 'translate(' + cfg.offsetX + 'px,' + cfg.offsetY + 'px) scale(' + cfg.scale + ')';
    }
    return true;
  }
  if (kind === 'setParam' && payload) {
    if (!cfg.params || typeof cfg.params !== 'object') cfg.params = {};
    for (var key in payload) {
      if (!Object.prototype.hasOwnProperty.call(payload, key)) continue;
      var value = Number(payload[key]);
      if (!isFinite(value)) continue;
      cfg.params[key] = value;
      if (handle) { try { handle.setParameter(key, value); } catch (e) {} }
    }
    return true;
  }
  if (kind === 'updateHotkeys' && Array.isArray(payload)) {
    cfg.hotkeys = payload;
    CONS.hotkeys = payload;
    try { if (typeof resumeEnabledHotkeys === 'function') resumeEnabledHotkeys(); } catch (e) {}
    return true;
  }
  if (kind === 'updateMotions' && Array.isArray(payload)) {
    cfg.extraMotions = payload;
    CONS.motions = payload;
    return true;
  }
  return false;
}
window.__lunacPetApplyIncremental = applyIncremental;function applyConfig(c) {
  cfg = c;
  clearErr();
  // 控制台窗口**不挂** Live2D：它只负责 UI。之前没这道闸，控制台也会去 mount
  // （同一份 host.html），两个窗各跑一套 WebGL 引擎 ⇒ 白耗 GPU，还会跟显示窗抢同一个
  // `/fs/<hex>` 白名单时序，表现为「控制台一开，桌宠形象就黑」。
  if (IS_CONSOLE) return;
  // 穿透 / 置顶都会影响边缘抓取区是否该存在（穿透态下收不到鼠标事件）。
  syncResizeEdges();
  var hasModel = !!(c.model && c.model.trim());
  var hasImage = !!(c.image && c.image.trim());
  if (hasModel) {
    // ── Pet V4 切片 D：配置更新路径只走增量 ──
    // 模型路径与盘上挂着的一致时，`applyModel` 里的同模型守卫只做缩放 / 位置 /
    // 循环 / 皮肤的增量更新，绝不销毁重建 WebGL / Cubism 实例。动作清单变了
    // （`reloadPending` / `reloadModel`）也不再靠「重挂模型」来生效 —— 重建一次
    // 就可能崩一次。
    reloadPending = false;
    applyModel(c, false).catch(function (e) { showErr('Live2D 载入失败：' + (e && e.message ? e.message : e)); });
    // 配置里可能带着新的循环 ID（控制台开了 / 关了循环）：延后 250ms 再恢复。
    scheduleLoopResume();
    return;
  }
  if (hasImage) { applyImage(c); return; }
  destroyModel();
  $('img').style.display = 'none';
  $('empty').style.display = 'block';
  stopBreath();
  // 主模型没了不代表挂件不用动：有 dynamicRules 就把共用那条 rAF 续回来。
  accessoryEnsureLoop();
}

/**
 * 宿主在「窗口从隐藏态恢复显示」时回调：把当前 `model3.json` 与位置/缩放重新
 * 绑定一遍。
 *
 * 为什么需要它：隐藏期间引擎被 `setRunning(false)` 挂起，WebGL 上下文可能已经
 * 丢失，或者上一次 `applyModel` 还在 await（模型 / 引擎没加载完）。以前只能等
 * 下一次 `apply` 消息，于是窗口明明显示着、右键菜单也能弹，画布却是空白。
 *
 * 有句柄且模型一致就只补一次 transform（不重挂、不闪）；句柄缺失或 `mountedKey`
 * 与当前 `cfg.model` 不一致（没加载完 / 上下文丢失后 handle 被清）才强制重挂。
 * 防抖交给宿主（`petWindow.ts`）。
 */
/// Batch 13：`#l2d` 里那块画布的 WebGL 上下文是否已丢失（隐藏期被回收 / 驱动
/// 重置）。上下文丢了以后 handle 还在、`mountedKey` 也对，但画出来只能是纯黑，
/// 所以必须连同它一起判「要不要重挂」。
function isCanvasContextLost() {
  try {
    var l2d = $('l2d');
    if (!l2d) return false;
    var canvas = l2d.querySelector('canvas');
    if (!canvas) return false;
    var gl = canvas.getContext('webgl2') || canvas.getContext('webgl') ||
      canvas.getContext('experimental-webgl');
    if (!gl) return false;
    return typeof gl.isContextLost === 'function' ? !!gl.isContextLost() : false;
  } catch (e) {
    return false;
  }
}

/// WebGL 上下文恢复后的重挂（防抖）：一次恢复事件可能连着来几条，串行重挂会
/// 互相打断，只留最后一次。
var contextRestoreTimer = 0;
function scheduleContextRestore() {
  if (contextRestoreTimer) { clearTimeout(contextRestoreTimer); contextRestoreTimer = 0; }
  contextRestoreTimer = setTimeout(function () {
    contextRestoreTimer = 0;
    try {
      if (!cfg || IS_CONSOLE || mounting) return;
      if (!(cfg.model && cfg.model.trim())) return;
      // CSS-2：`mountedKey` 还等于 `cfg.model` 时 `applyModel(cfg, false)` 会被同模型
      // 去重守卫直接短路（只补 transform），上下文丢了照样画不出来 —— 先清键再强重建。
      mountedKey = '';
      applyModel(cfg, true).catch(function (e) {
        showErr('Live2D 载入失败：' + (e && e.message ? e.message : e));
      });
    } catch (e) {}
  }, 320);
}

/// CSS-2：等 `#l2d` 真的有尺寸（> 16px）再建 WebGL 画布 / 上传贴图。
/// 最多等 45 帧（约 750ms），期间代际一变立刻退出（这次挂载已经作废）。
function waitStageReady(l2d, token) {
  return new Promise(function (resolve) {
    var frames = 0;
    function step() {
      if (token !== applySeq) { resolve(false); return; }
      var ok = !!l2d && l2d.clientWidth > 16 && l2d.clientHeight > 16;
      if (ok || frames >= 45) { resolve(ok); return; }
      frames += 1;
      requestAnimationFrame(step);
    }
    step();
  });
}

/// CSS-2：全黑剪影自动检测与单次自愈。
/// 离屏 24×24 采样（< 0.3ms）：统计 alpha > 40 的像素数 `opaque` 与其中 RGB 有值的
/// 像素数 `lit`。`opaque >= 10 && lit === 0` ⇒ 轮廓画出来了但贴图 100% 全黑，
/// 清 `mountedKey` 后强制重建一次 WebGL 上下文与纹理（最多 2 次）。
function scheduleBlackSilhouetteCheck(canvas, c, h, token) {
  if (!canvas || !c || !c.model) return;
  setTimeout(function () {
    if (token !== applySeq || handle !== h) return;
    // 同一模型的重试（`applyModel(c, true)` 再挂一次）键不变 ⇒ 计数保留；
    // 换成另一个模型 ⇒ 配额清零（每具模型各有 2 次自愈机会）。
    var key = String(c.model || '');
    if (key !== blackSilhouetteModelKey) {
      blackSilhouetteModelKey = key;
      blackSilhouetteRetries = 0;
    }
    var opaque = 0;
    var lit = 0;
    try {
      var probe = document.createElement('canvas');
      probe.width = 24;
      probe.height = 24;
      var ctx = probe.getContext('2d');
      if (!ctx) return;
      ctx.drawImage(canvas, 0, 0, 24, 24);
      var data = ctx.getImageData(0, 0, 24, 24).data;
      for (var i = 0; i < data.length; i += 4) {
        if (data[i + 3] <= 40) continue;
        opaque += 1;
        if (data[i] > 8 || data[i + 1] > 8 || data[i + 2] > 8) lit += 1;
      }
    } catch (e) {
      // 跨域 / 上下文丢失：采不到就放过，别把本来正常的模型重挂坏。
      return;
    }
    if (lit > 0) { blackSilhouetteRetries = 0; return; }
    if (opaque < 10) return;
    if (blackSilhouetteRetries >= 2) return;
    blackSilhouetteRetries += 1;
    mountedKey = '';
    try {
      applyModel(c, true).catch(function (e) {
        showErr('Live2D 载入失败：' + (e && e.message ? e.message : e));
      });
    } catch (e) {}
  }, 900);
}

(function bindContextListeners() {
  // host.html 里有两个 `#l2d`（显示窗与控制台各一份 DOM 树），`$` 拿到的是
  // 当前文档里的那一个；没有就不装（控制台本来也不挂模型）。
  var l2d = $('l2d');
  if (!l2d || typeof l2d.addEventListener !== 'function') return;
  // 捕获阶段监听：canvas 是引擎自己插进来的，冒泡阶段拿不到「已被 preventDefault」
  // 之前的机会，而 `webglcontextlost` 不 preventDefault 浏览器就不会发 restored。
  l2d.addEventListener('webglcontextlost', function (e) {
    try { if (e && e.preventDefault) e.preventDefault(); } catch (err) {}
  }, true);
  l2d.addEventListener('webglcontextrestored', function () {
    scheduleContextRestore();
  }, true);
})();

window.__lunacPetRebind = function () {
  try {
    if (!cfg || IS_CONSOLE) return false;
    // Batch 13：首次挂载还在 await（引擎 / 模型没加载完）时直接让路：此刻重挂
    // 会把正在挂的那套销毁，用户看到的就是一具黑色剪影。
    if (mounting) return true;
    if (cfg.model && cfg.model.trim()) {
      if (handle && mountedKey === cfg.model && !isCanvasContextLost()) {
        try {
          handle.setScale(cfg.scale);
          handle.setOffset(cfg.offsetX, cfg.offsetY);
          handle.setRotation(cfg.rotation);
        } catch (e) {}
        // 隐藏期间被挂起的渲染循环：恢复显示后要接着跑。
        if (hiddenPaused) pauseRendering(false);
        return true;
      }
      applyModel(cfg, false).catch(function (e) {
        showErr('Live2D 载入失败：' + (e && e.message ? e.message : e));
      });
      return true;
    }
    if (cfg.image && cfg.image.trim()) {
      applyImage(cfg);
      return true;
    }
    return false;
  } catch (e) {
    return false;
  }
};

// ── 参数置顶（页面侧记录，模型载入后统一写回）──
var pagePins = {};
function applyPins() {
  if (!handle) return;
  // 配置里带来的置顶表（`lunac.params.json`，CMD-035）—— 与页面内记录合并，
  // 页面内的优先（用户刚点的「置顶参数」还没回写时不许被旧盘值盖掉）。
  // CMD-055 Item 4：宿主把这张表发在 `pinnedParams` 里（`params` 是参数字典，
  // 塞数组进去会把它覆盖掉）。两个键都读，兼容旧宿主。
  var savedParams = (cfg && (cfg.pinnedParams || cfg.params)) || [];
  if (!Array.isArray(savedParams)) savedParams = [];
  for (var i = 0; i < savedParams.length; i++) {
    var item = savedParams[i] || {};
    if (item.id && !Object.prototype.hasOwnProperty.call(pagePins, item.id)) {
      pagePins[item.id] = Number(item.value) || 0;
    }
  }
  for (var id in pagePins) {
    if (Object.prototype.hasOwnProperty.call(pagePins, id)) {
      try { handle.setParameter(id, Number(pagePins[id]) || 0); } catch (e) {}
    }
  }
  // 配置里记下的「按模型置顶」也要在模型刚载入时铺一遍：
  // 光有页面内记录的话，关掉桌宠再开出来就全丢了。
  var saved = (cfg && cfg.debugPins) || {};
  var mine = saved[cfg && cfg.model] || {};
  for (var key in mine) {
    if (Object.prototype.hasOwnProperty.call(mine, key)) {
      try { handle.setParameter(key, Number(mine[key]) || 0); } catch (e) {}
    }
  }
}

// ── 独立挂件（Live2D 模型 / 静态贴图）──────────────────────────────
// 挂件是**主模型之外的独立层**：`#l2d-back` 在主模型之下、`#l2d-front` 在其上，
// 两层都是 `pointer-events: none` 的全铺层 ⇒ 点击 / 滚轮 / 拖拽照旧只落在主模型上。
var accessories = {};
var accessoryOrder = [];
var accessoryMouse = { x: 0, y: 0 };
var accessorySeq = 0;
(function accessoryWireMouse() {
  if (IS_CONSOLE) return;
  window.addEventListener('pointermove', function (ev) {
    var w = window.innerWidth || 1;
    var h = window.innerHeight || 1;
    accessoryMouse.x = Math.max(-1, Math.min(1, (ev.clientX / w) * 2 - 1));
    accessoryMouse.y = Math.max(-1, Math.min(1, (ev.clientY / h) * 2 - 1));
  }, { passive: true });
})();

function accessoryNum(value, fallback) {
  var n = Number(value);
  return isFinite(n) ? n : fallback;
}
function accessoryText(value) { return value == null ? '' : String(value).trim(); }

/// 双层容器（幂等）：`#l2d-back` 插在 `#l2d` 之前，`#l2d-front` 插在它之后。
function accessoryLayers() {
  var l2d = $('l2d');
  if (!l2d || !l2d.parentNode) return null;
  var parent = l2d.parentNode;
  var base = 0;
  try {
    var z = parseInt(window.getComputedStyle(l2d).zIndex, 10);
    if (isFinite(z)) base = z;
  } catch (e) {}
  function ensure(id, zIndex, before) {
    var el = $(id);
    if (el) return el;
    el = document.createElement('div');
    el.id = id;
    el.style.position = 'absolute';
    el.style.left = '0';
    el.style.top = '0';
    el.style.width = '100%';
    el.style.height = '100%';
    el.style.pointerEvents = 'none';
    el.style.overflow = 'hidden';
    el.style.zIndex = String(zIndex);
    if (before) parent.insertBefore(el, l2d);
    else parent.insertBefore(el, l2d.nextSibling);
    return el;
  }
  return { back: ensure('l2d-back', base - 1, true), front: ensure('l2d-front', base + 1, false) };
}

/// 挂件根元素：一个铺满舞台的 div，位置 / 缩放 / 旋转全靠 CSS transform 落在这里
/// （Live2D 句柄与 `<img>` 都按原始尺寸铺在里面，两种挂件行为完全一致）。
function accessoryNode(entry) {
  if (entry.node) return entry.node;
  var node = document.createElement('div');
  node.className = 'accessory l2d-accessory';
  node.setAttribute('data-accessory-id', entry.id);
  node.style.position = 'absolute';
  node.style.left = '0';
  node.style.top = '0';
  node.style.width = '100%';
  node.style.height = '100%';
  node.style.pointerEvents = 'none';
  node.style.transformOrigin = '50% 50%';
  entry.node = node;
  return node;
}

/// 按 `anchor` 算变换：`followMain` 跟主模型的缩放 / 偏移 / 旋转叠加，
/// `independent` 只按自己的 offset/scale/rotation 在窗口里定位。
function accessoryApplyStyle(entry) {
  var item = entry.item || {};
  var node = accessoryNode(entry);
  var scale = accessoryNum(item.scale, 1);
  if (scale <= 0) scale = 1;
  var ox = accessoryNum(item.offsetX, 0);
  var oy = accessoryNum(item.offsetY, 0);
  var rotation = accessoryNum(item.rotation, 0);
  if (accessoryText(item.anchor) !== 'independent' && cfg) {
    var mainScale = accessoryNum(cfg.scale, 1);
    if (mainScale <= 0) mainScale = 1;
    ox += accessoryNum(cfg.offsetX, 0);
    oy += accessoryNum(cfg.offsetY, 0);
    rotation += accessoryNum(cfg.rotation, 0);
    scale *= mainScale;
  }
  node.style.transform = 'translate(' + ox + 'px,' + oy + 'px) rotate(' + rotation +
    'deg) scale(' + scale + ')';
  node.style.opacity = String(Math.max(0, Math.min(1, accessoryNum(item.opacity, 1))));
  node.style.display = item.visible === false ? 'none' : 'block';
}

/// 把挂件节点挂到对应层（`back` / `front`）。
function accessoryHost(entry) {
  var layers = accessoryLayers();
  if (!layers) return null;
  var host = accessoryText(entry.item && entry.item.layer) === 'back' ? layers.back : layers.front;
  var node = accessoryNode(entry);
  if (node.parentNode !== host) host.appendChild(node);
  return host;
}

/// 卸掉已挂的资源（Live2D 句柄 / `<img>`），保留条目与节点。
function accessoryTeardownMount(entry) {
  entry.seq = ++accessorySeq;
  entry.mounting = false;
  if (entry.handle) { try { entry.handle.destroy(); } catch (e) {} }
  entry.handle = null;
  if (entry.img && entry.img.parentNode) entry.img.parentNode.removeChild(entry.img);
  entry.img = null;
  entry.mountedKind = '';
  entry.mountedPath = '';
}
function accessoryDestroy(id) {
  var entry = accessories[id];
  if (!entry) return;
  delete accessories[id];
  accessoryTeardownMount(entry);
  if (entry.node && entry.node.parentNode) entry.node.parentNode.removeChild(entry.node);
  entry.node = null;
}

/// 挂件 Live2D 句柄沿用主模型那套限帧（互动 60 / 待机 30）：读 `interaction.js`
/// 的同一份状态，不另立计时器。
function accessoryCapFps(h) {
  if (!h) return;
  var idleMs = typeof PET_IDLE_FPS_MS === 'number' ? PET_IDLE_FPS_MS : 3000;
  var lastAt = typeof petLastInteractAt === 'number' ? petLastInteractAt : 0;
  var active = Date.now() - lastAt < idleMs;
  var fps = active
    ? (typeof PET_FPS_ACTIVE === 'number' ? PET_FPS_ACTIVE : 60)
    : (typeof PET_FPS_IDLE === 'number' ? PET_FPS_IDLE : 30);
  try {
    if (typeof h.setMaxFps === 'function') { h.setMaxFps(fps); return; }
    var tk = (h.app && h.app.ticker) || h.ticker || null;
    if (tk) tk.maxFPS = fps;
  } catch (e) {}
}

/// 动作 / 表情清单：统一成 `{ file, path, name }`（引擎只认 `file`）。
function accessoryFileRefs(list) {
  var out = [];
  (Array.isArray(list) ? list : []).forEach(function (raw) {
    if (!raw) return;
    if (typeof raw === 'string') { out.push({ file: raw, path: raw, name: raw }); return; }
    var file = accessoryText(raw.file || raw.path);
    if (!file) return;
    out.push({ file: file, path: file, name: accessoryText(raw.name) || file });
  });
  return out;
}
function accessoryFindIndex(entry, nameOrFile) {
  var want = accessoryText(nameOrFile);
  if (!want) return -1;
  var refs = accessoryFileRefs(entry.item && entry.item.motions);
  var lower = want.toLowerCase();
  for (var i = 0; i < refs.length; i++) {
    var ref = refs[i];
    if (ref.name === want || ref.file === want || ref.path === want) return i;
    if (ref.name.toLowerCase() === lower) return i;
    if (ref.file.replace(/\\/g, '/').split('/').pop().toLowerCase() === lower) return i;
  }
  return -1;
}

/// 静态 `params` 与循环 `idleMotion`：句柄就绪后铺一遍。
function accessoryApplyStatic(entry) {
  var h = entry.handle;
  if (!h) return;
  var params = (entry.item && entry.item.params) || {};
  for (var id in params) {
    if (!Object.prototype.hasOwnProperty.call(params, id)) continue;
    try { h.setParameter(id, accessoryNum(params[id], 0)); } catch (e) {}
  }
  var idle = accessoryText(entry.item && entry.item.idleMotion);
  if (!idle) return;
  var index = accessoryFindIndex(entry, idle);
  if (index < 0) return;
  try {
    if (typeof h.playChain === 'function') {
      h.playChain([{ index: index, ms: 3200, hardMs: 3800 }], true);
    } else if (typeof h.playMotion === 'function') {
      h.playMotion('Lunac', index, 0);
    }
  } catch (e) {}
}

function accessoryMountImage(entry, path) {
  if (entry.mountedKind === 'image' && entry.mountedPath === path && entry.img) return;
  accessoryTeardownMount(entry);
  entry.mountedKind = 'image';
  entry.mountedPath = path;
  var img = document.createElement('img');
  img.style.position = 'absolute';
  img.style.left = '0';
  img.style.top = '0';
  img.style.width = '100%';
  img.style.height = '100%';
  img.style.objectFit = 'contain';
  img.style.pointerEvents = 'none';
  img.src = fsUrl(path);
  entry.node.appendChild(img);
  entry.img = img;
}

function accessoryMountLive2D(entry, path) {
  if (entry.mountedKind === 'live2d' && entry.mountedPath === path
      && (entry.handle || entry.mounting)) return;
  accessoryTeardownMount(entry);
  entry.mountedKind = 'live2d';
  entry.mountedPath = path;
  entry.mounting = true;
  var seq = entry.seq;
  var item = entry.item || {};
  var extraMotions = accessoryFileRefs(item.motions);
  var extraExpressions = accessoryFileRefs(item.expressions);
  loadEngine().then(function (mod) {
    if (entry.seq !== seq || !entry.node) return null;
    return mod.mountLive2D(entry.node, {
      modelPath: path,
      // 自身缩放 / 偏移 / 旋转全部交给外层 CSS transform（见 accessoryApplyStyle）。
      scale: 1,
      offsetX: 0,
      offsetY: 0,
      rotation: 0,
      extraMotions: extraMotions,
      extraExpressions: extraExpressions,
      idleMotions: [],
      refStageW: 300,
      refStageH: 400
    }).then(function (h) {
      if (entry.seq !== seq || !entry.node) {
        try { h.destroy(); } catch (e) {}
        return;
      }
      entry.handle = h;
      entry.mounting = false;
      accessoryCapFps(h);
      accessoryApplyStatic(entry);
      accessoryEnsureLoop();
    });
  }).catch(function () {
    if (entry.seq === seq) entry.mounting = false;
  });
}

/// 单条挂件：套层 + 套样式 + 按 `kind` 挂 / 换资源（同路径不重挂）。
function accessoryApply(entry) {
  var item = entry.item || {};
  if (!accessoryHost(entry)) return;
  accessoryApplyStyle(entry);
  var path = accessoryText(item.path);
  if (!path) { accessoryTeardownMount(entry); return; }
  if (entry.kind === 'image') accessoryMountImage(entry, path);
  else accessoryMountLive2D(entry, path);
}

// ── 动态联动：由 `startBreath` 那条 rAF 驱动（不新建循环）─────────
function accessoryNeedsFrame() {
  if (IS_CONSOLE) return false;
  for (var id in accessories) {
    if (!Object.prototype.hasOwnProperty.call(accessories, id)) continue;
    var entry = accessories[id];
    if (!entry || !entry.item || entry.item.visible === false) continue;
    if (entry.kind !== 'live2d' || !entry.handle) continue;
    var rules = entry.item.dynamicRules;
    if (Array.isArray(rules) && rules.length) return true;
  }
  return false;
}
function accessoryMainParam(id) {
  if (!handle) return 0;
  try {
    var value = Number(handle.getParameter(id));
    return isFinite(value) ? value : 0;
  } catch (e) {
    return 0;
  }
}
function accessoryTick(now) {
  var tSec = now / 1000;
  var headX = accessoryMainParam('ParamAngleX') / 30;
  var headY = accessoryMainParam('ParamAngleY') / 30;
  var headZ = accessoryMainParam('ParamAngleZ') / 30;
  var mouth = accessoryMainParam('ParamMouthOpenY');
  for (var id in accessories) {
    if (!Object.prototype.hasOwnProperty.call(accessories, id)) continue;
    var entry = accessories[id];
    if (!entry || !entry.item || entry.item.visible === false) continue;
    if (entry.kind !== 'live2d' || !entry.handle) continue;
    var rules = entry.item.dynamicRules;
    if (!Array.isArray(rules)) continue;
    for (var i = 0; i < rules.length; i++) {
      var rule = rules[i] || {};
      var paramId = accessoryText(rule.paramId);
      if (!paramId) continue;
      var mode = accessoryText(rule.mode) || 'sine';
      var amp = accessoryNum(rule.amplitude, 10);
      var speed = accessoryNum(rule.speed, 1);
      var phase = accessoryNum(rule.phase, 0);
      var value;
      if (mode === 'followHead') {
        var source = /Y$/i.test(paramId) ? headY : (/Z$/i.test(paramId) ? headZ : headX);
        value = amp * source;
      } else if (mode === 'followMouth') {
        value = amp * mouth;
      } else if (mode === 'followMouse') {
        value = amp * (/Y$/i.test(paramId) ? accessoryMouse.y : accessoryMouse.x);
      } else {
        value = amp * Math.sin(tSec * speed * Math.PI * 2 + phase);
      }
      try { entry.handle.setParameter(paramId, value); } catch (e) {}
    }
  }
}
function accessoryEnsureLoop() {
  if (IS_CONSOLE) return;
  if (accessoryNeedsFrame()) startBreath();
}

// ── 对外：整表同步 / 单条调试 / 事件联动 ─────────────────────────
window.__lunacPetSyncAccessories = function (list) {
  if (IS_CONSOLE) return [];
  var items = Array.isArray(list)
    ? list
    : ((list && Array.isArray(list.accessories)) ? list.accessories : []);
  var seen = {};
  var order = [];
  items.forEach(function (raw) {
    if (!raw || !raw.id) return;
    var id = String(raw.id);
    if (seen[id]) return;
    seen[id] = true;
    order.push(id);
    var entry = accessories[id];
    if (!entry) {
      entry = accessories[id] = {
        id: id, item: raw, kind: 'live2d', node: null, img: null, handle: null,
        mountedKind: '', mountedPath: '', mounting: false, seq: 0
      };
    }
    entry.item = raw;
    entry.kind = accessoryText(raw.kind) === 'image' ? 'image' : 'live2d';
    accessoryApply(entry);
  });
  Object.keys(accessories).forEach(function (id) {
    if (!seen[id]) accessoryDestroy(id);
  });
  // 同层内顺序 = 列表顺序。
  order.forEach(function (id) {
    var entry = accessories[id];
    if (entry && entry.node && entry.node.parentNode) entry.node.parentNode.appendChild(entry.node);
  });
  accessoryOrder = order;
  accessoryEnsureLoop();
  return order.slice();
};

window.__lunacPetTriggerAccessory = function (payload) {
  if (IS_CONSOLE) return false;
  var p = payload || {};
  var id = accessoryText(p.id);
  var targets = [];
  if (id) {
    if (accessories[id]) targets.push(accessories[id]);
  } else {
    Object.keys(accessories).forEach(function (key) { targets.push(accessories[key]); });
  }
  var touched = false;
  targets.forEach(function (entry) {
    if (!entry || entry.kind !== 'live2d' || !entry.handle) return;
    var paramId = accessoryText(p.paramId);
    if (paramId) {
      try {
        entry.handle.setParameter(paramId, accessoryNum(p.value, 0));
        touched = true;
      } catch (e) {}
    }
    var motion = accessoryText(p.motion);
    if (motion) {
      var index = accessoryFindIndex(entry, motion);
      if (index >= 0) {
        try {
          if (typeof entry.handle.playMotion === 'function') entry.handle.playMotion('Lunac', index, 1);
          else if (typeof entry.handle.playChain === 'function') entry.handle.playChain([{ index: index, ms: 2600 }], false);
          touched = true;
        } catch (e) {}
      }
    }
    var expression = accessoryText(p.expression);
    if (expression) {
      try { entry.handle.setExpression(expression); touched = true; } catch (e) {}
    }
  });
  return touched;
};

window.__lunacPetNotifyAccessoriesEvent = function (eventName) {
  if (IS_CONSOLE) return;
  var name = accessoryText(eventName).toLowerCase();
  if (!name) return;
  Object.keys(accessories).forEach(function (key) {
    var entry = accessories[key];
    if (!entry || entry.kind !== 'live2d' || !entry.handle || !entry.item) return;
    var links = entry.item.eventLinks;
    if (!Array.isArray(links)) return;
    for (var i = 0; i < links.length; i++) {
      var link = links[i] || {};
      if (accessoryText(link.event).toLowerCase() !== name) continue;
      var motion = accessoryText(link.motion);
      if (motion) {
        var index = accessoryFindIndex(entry, motion);
        if (index >= 0) {
          try {
            if (typeof entry.handle.playMotion === 'function') entry.handle.playMotion('Lunac', index, 1);
            else if (typeof entry.handle.playChain === 'function') entry.handle.playChain([{ index: index, ms: 2600 }], false);
          } catch (e) {}
        }
      }
      var expression = accessoryText(link.expression);
      if (expression) {
        try { entry.handle.setExpression(expression); } catch (e) {}
      }
    }
  });
};
