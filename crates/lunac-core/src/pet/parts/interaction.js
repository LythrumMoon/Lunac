// ── 交互：拖动窗口 / 点击播放动作 / 滚轮缩放 / 右键菜单 ──
var downAt = null, moved = false;
var moveLast = null;
/// Alt+左键拖动 = **移动形象**（不是拖窗口）。v1 同口径：偏移一起落盘。
var shapeDrag = null;
/// Electron 宿主：拖窗外框 / 拖边调大小（松手回写 winX/winY/winW/winH）。
var winDrag = null;
var winResize = null;
// Slice H2：拖边缩放的 `resize-move` 兜底节流累加器（只在句柄摸不到 maxFPS 时启用）。
var resizePend = null;
var resizeFlushAt = 0;
var resizeTimer = 0;
function flushResizeMove() {
  resizeTimer = 0;
  if (!resizePend) return;
  var d = resizePend;
  resizePend = null;
  resizeFlushAt = Date.now();
  if (!d.dw && !d.dh && !d.dx && !d.dy) return;
  post({ type: 'resize-move', dw: d.dw, dh: d.dh, dx: d.dx, dy: d.dy });
}
var stage = $('stage');
function edgeDelta(edge, dx, dy) {
  var dw = 0, dh = 0, mx = 0, my = 0;
  if (edge.indexOf('e') >= 0) dw += dx;
  // 左 / 上边缘：宽高按反向增长，同时把**位移**一起报给宿主，让被拖的那条边跟着
  // 光标走、对边不动（只报 dw / dh 的话宿主只能往右下扩）。
  if (edge.indexOf('w') >= 0) { dw -= dx; mx = dx; }
  if (edge.indexOf('s') >= 0) dh += dy;
  if (edge.indexOf('n') >= 0) { dh -= dy; my = dy; }
  return { dw: dw, dh: dh, dx: mx, dy: my };
}
stage.addEventListener('mousedown', function (ev) {
  if (ev.button !== 0) return;
  // 交互修复：环形菜单是独立浮层，点它（含 `Alt + 左键`）绝不能被舞台当成拖窗 / 挪形象。
  if (ev.target && ev.target.closest && ev.target.closest('.lp3-radial')) return;
  // 边缘 / 角的抓取区压在 `#stage` 上：命中它们就交给缩放，绝不进入窗口拖动。
  // （各抓取区自己也 `stopPropagation`，这里再挡一次是为了不依赖两个 handler 的注册顺序。）
  if (ev.target && ev.target.closest && ev.target.closest('.resize-edge, #resize')) return;
  if (ev.altKey && (handle || (cfg && cfg.image))) {
    // Alt+左键：整窗拖动让位，改成挪形象（offsetX / offsetY）。
    ev.preventDefault();
    shapeDrag = {
      x: ev.clientX,
      y: ev.clientY,
      ox: Number(cfg && cfg.offsetX) || 0,
      oy: Number(cfg && cfg.offsetY) || 0
    };
    stage.classList.add('shaping');
    return;
  }
  downAt = { x: ev.clientX, y: ev.clientY };
  moved = false;
  moveLast = { x: ev.screenX, y: ev.screenY };
});
window.addEventListener('mousemove', function (ev) {
  if (shapeDrag) {
    var nx = Math.round(shapeDrag.ox + (ev.clientX - shapeDrag.x));
    var ny = Math.round(shapeDrag.oy + (ev.clientY - shapeDrag.y));
    if (cfg) { cfg.offsetX = nx; cfg.offsetY = ny; }
    if (handle) { try { handle.setOffset(nx, ny); } catch (e) {} }
    else if (cfg && cfg.image) {
      $('img').style.transform = 'translate(' + nx + 'px,' + ny + 'px) scale(' + cfg.scale + ')';
    }
    return;
  }
  if (winResize) {
    var dxr = ev.screenX - winResize.x;
    var dyr = ev.screenY - winResize.y;
    if (dxr || dyr) {
      var d = edgeDelta(winResize.edge, dxr, dyr);
      winResize.x = ev.screenX;
      winResize.y = ev.screenY;
      // Slice H2 兜底节流：引擎句柄能限帧时逐事件直发（原样）；摸不到 `maxFPS`
      // 时限帧手段在页面这一侧够不着，只能把逐像素的 `resize-move` 攒够 100ms
      // 再发一次 —— 否则宿主每移动一像素就重建一次 WebGL 帧缓冲。
      // 纯图片模式 / 没有引擎句柄时没有 WebGL 帧缓冲可建，逐事件直发即可。
      if (!handle || petMaxFpsAvailable()) {
        post({ type: 'resize-move', dw: d.dw, dh: d.dh, dx: d.dx, dy: d.dy });
      } else {
        if (!resizePend) resizePend = { dw: 0, dh: 0, dx: 0, dy: 0 };
        resizePend.dw += d.dw; resizePend.dh += d.dh;
        resizePend.dx += d.dx; resizePend.dy += d.dy;
        var waitResize = 100 - (Date.now() - resizeFlushAt);
        if (waitResize <= 0) { if (resizeTimer) { clearTimeout(resizeTimer); resizeTimer = 0; } flushResizeMove(); }
        else if (!resizeTimer) resizeTimer = setTimeout(flushResizeMove, waitResize);
      }
    }
    return;
  }
  if (winDrag) {
    var dx = ev.screenX - winDrag.x;
    var dy = ev.screenY - winDrag.y;
    if (dx || dy) {
      post({ type: 'drag-move', dx: dx, dy: dy });
      winDrag.x = ev.screenX;
      winDrag.y = ev.screenY;
    }
    return;
  }
  if (!downAt || moved) return;
  if (Math.abs(ev.clientX - downAt.x) + Math.abs(ev.clientY - downAt.y) > 4) {
    moved = true;
    stage.classList.add('dragging');
    winDrag = { x: ev.screenX, y: ev.screenY };
    post({ type: 'drag' });
  }
});
window.addEventListener('mouseup', function () {
  if (shapeDrag) {
    shapeDrag = null;
    stage.classList.remove('shaping');
    // 松手才落盘：拖动过程中每帧写配置会把盘刷爆。
    post({
      type: 'scale',
      value: Number(cfg && cfg.scale) || 1,
      offsetX: Number(cfg && cfg.offsetX) || 0,
      offsetY: Number(cfg && cfg.offsetY) || 0,
      moved: true
    });
    scheduleTransformCommit();
    return;
  }
  if (winResize) {
    winResize = null;
    // Slice H2：节流档里还没发出去的那截位移先补发，再收尾提交尺寸。
    if (resizeTimer) { clearTimeout(resizeTimer); resizeTimer = 0; }
    flushResizeMove();
    post({ type: 'bounds-commit' });
    return;
  }
  if (winDrag) {
    winDrag = null;
    post({ type: 'bounds-commit' });
  }
  if (downAt && !moved && handle && motionGroup) {
    try { handle.playMotion(motionGroup, 0); } catch (e) {}
  }
  downAt = null;
  moved = false;
  stage.classList.remove('dragging');
});

// ── 缩放：8 方向边缘 / 角 + 右下角把手（CMD-054）──
// Electron 宿主没有 Win32 的 `WM_NCLBUTTONDOWN`：由页面逐帧把光标位移交给主进程
// 调 `setBounds`（`resize-move`），松手 `bounds-commit` 回写尺寸。
(function wireResize() {
  if (IS_CONSOLE) return;
  function startEdge(edge, ev) {
    if (!edge) return;
    ev.preventDefault();
    ev.stopPropagation();
    winResize = { edge: edge, x: ev.screenX, y: ev.screenY };
    resizePend = null;
    resizeFlushAt = 0;
    post({ type: 'resize-edge', edge: edge });
  }
  Array.prototype.forEach.call(document.querySelectorAll('.resize-edge'), function (el) {
    el.addEventListener('mousedown', function (ev) {
      startEdge(el.getAttribute('data-edge'), ev);
    });
  });
  var grip = $('resize');
  if (grip) {
    grip.addEventListener('mousedown', function (ev) { startEdge('se', ev); });
  }
  // 切片 C：初始化就把抓取区状态同步一遍（`applyConfig` 里还会再同步一次）。
  syncResizeEdges();
})();

// ── 穿透态 Alt 特权：按住 Alt 临时解除穿透，`Alt + 右键` 出原生菜单 ──
// 松开 Alt / 菜单关闭后自动恢复穿透（主进程按 `alt-down` / `alt-up` 切换）。
(function wireAltBypass() {
  if (IS_CONSOLE) return;
  var held = false;
  function setHeld(next) {
    if (next === held) return;
    held = next;
    post({ type: next ? 'alt-down' : 'alt-up' });
  }
  window.addEventListener('keydown', function (ev) {
    if (ev.key === 'Alt') setHeld(true);
  });
  window.addEventListener('keyup', function (ev) {
    if (ev.key === 'Alt') setHeld(false);
  });
  // 切片 2 第一层（动态悬停 · 免焦点）：穿透态下 Electron 开启
  // `setIgnoreMouseEvents(true, { forward: true })`，窗口没有键盘焦点、收不到
  // `keydown` / `keyup`，但 `mousemove` 仍会带着 `ev.altKey` 进来 —— 用它实时
  // 解除 / 恢复穿透。`setHeld` 自带去重，mousemove 高频也不会反复 post。
  window.addEventListener('mousemove', function (ev) { setHeld(!!ev.altKey); });
  window.addEventListener('blur', function () { setHeld(false); });
})();

// 边缘抓取区只在「能点、不穿透、非控制台」时出现：穿透态下页面收不到任何鼠标
// 事件，留着这些 6px 覆盖层只会挡住渲染（并且光标形状会骗人）。
function syncResizeEdges() {
  var on = !IS_CONSOLE && !(cfg && cfg.clickThrough);
  document.body.classList.toggle('edges-on', on);
}

// ── 渲染暂停（CMD-035 Item 1）：窗口被隐藏 / 最小化时停掉 WebGL 循环 ──
// 不停的话一个看不见的桌宠会一直吃 GPU（笔记本上表现为风扇狂转 + 掉电）。
// 引擎句柄的 `setRunning(false)` 会挂起 rAF 链，恢复时按原状态续跑。
var hiddenPaused = false;
function pauseRendering(paused) {
  hiddenPaused = !!paused;
  if (!handle) return;
  try { handle.setRunning(!hiddenPaused); } catch (e) {}
}
document.addEventListener('visibilitychange', function () {
  pauseRendering(document.hidden);
});
window.addEventListener('blur', function () {
  // 宿主把窗口藏起来时 WebView 不一定收到 visibilitychange（WebView2 的已知差异），
  // 补一条 blur 兜底；恢复靠 focus。
  if (document.hidden) pauseRendering(true);
});
window.addEventListener('focus', function () {
  if (hiddenPaused) pauseRendering(false);
});

// ── Slice H2：智能动态帧率（互动 60 FPS / 静止待机 30 FPS）────────────────
// 引擎句柄暴露 `setMaxFps`（或内部 PixiJS `app.ticker.maxFPS`）时直接设：
// 用户一有互动（鼠标 / 滚轮 / 语音 / 动作 / 打字机）立刻拉回 60 FPS，静止超过
// 3 秒且无语音无动作时自动降到 30 FPS。两条都摸不到时自动降级 —— 边缘拖拽缩放
// 那条逐像素的 `resize-move` 改走 100ms 节流（见 mousemove 里的 `winResize` 分支），
// 免得每移动一像素就让宿主重建一次 WebGL 帧缓冲。
var PET_FPS_ACTIVE = 60;
var PET_FPS_IDLE = 30;
var PET_IDLE_FPS_MS = 3000;
var petFpsApplied = 0;        // 最近一次成功写进引擎的帧率
var petFpsSettable = null;    // null = 还没探测；false = 句柄不支持（不再重试）
var petLastInteractAt = Date.now();
var petIdleFpsTimer = 0;
var petFpsBusyHooks = [];
/// 注册「此刻是否正忙（语音 / 动作 / 打字机 / 手势弹簧）」的探测钩子。
function petOnFpsBusy(fn) { if (typeof fn === 'function') petFpsBusyHooks.push(fn); }
function petFpsBusy() {
  for (var i = 0; i < petFpsBusyHooks.length; i++) {
    try { if (petFpsBusyHooks[i]()) return true; } catch (e) {}
  }
  return false;
}
/// 把帧率写进引擎句柄：优先 `setMaxFps`，退而求其次内部 PixiJS ticker。
function petWriteMaxFps(fps) {
  if (!handle) return false;
  if (typeof handle.setMaxFps === 'function') {
    try { handle.setMaxFps(fps); return true; } catch (e) { return false; }
  }
  var tk = null;
  try { tk = (handle.app && handle.app.ticker) || handle.ticker || null; } catch (e) {}
  if (tk && typeof tk === 'object') {
    try { tk.maxFPS = fps; return true; } catch (e) {}
  }
  return false;
}
/// 句柄到底能不能限帧（拖拽缩放的 100ms 节流兜底看它）。
function petMaxFpsAvailable() { return petFpsSettable === true; }
function petApplyFps(fps) {
  if (!handle) return false;
  if (petFpsSettable === false) return false;
  if (petFpsApplied === fps && petFpsSettable === true) return true;
  var ok = petWriteMaxFps(fps);
  petFpsSettable = ok;
  petFpsApplied = ok ? fps : 0;
  return ok;
}
/// 排一拍「静止后降帧」：全流程只挂一条 setTimeout，空闲时零开销（不新增 rAF）。
function petScheduleIdleFps() {
  if (petIdleFpsTimer) return;
  petIdleFpsTimer = setTimeout(function () {
    petIdleFpsTimer = 0;
    if (document.hidden || hiddenPaused) return;
    // 这一拍里其实还在互动 / 还在忙 ⇒ 续排下一拍，帧率保持在 60。
    if (Date.now() - petLastInteractAt < PET_IDLE_FPS_MS || petFpsBusy()) {
      petScheduleIdleFps();
      return;
    }
    petApplyFps(PET_FPS_IDLE);
  }, PET_IDLE_FPS_MS + 200);
}
/// 记一次「正在互动」：立刻回到 60 FPS，并重新排一拍静止降帧。
function petMarkInteract() {
  petLastInteractAt = Date.now();
  if (!hiddenPaused) petApplyFps(PET_FPS_ACTIVE);
  petScheduleIdleFps();
}
window.__lunacPetMarkInteract = petMarkInteract;
/// 新挂上的引擎实例：重探限帧能力，并按「刚刚是否还在互动」给初始帧率。
function petSyncFpsForHandle() {
  petFpsApplied = 0;
  petFpsSettable = null;
  if (!handle) return;
  petApplyFps(Date.now() - petLastInteractAt < PET_IDLE_FPS_MS ? PET_FPS_ACTIVE : PET_FPS_IDLE);
}
(function wireFpsInteract() {
  if (IS_CONSOLE) return;
  var passive = { passive: true };
  ['pointermove', 'pointerdown', 'wheel'].forEach(function (name) {
    window.addEventListener(name, petMarkInteract, passive);
  });
  petScheduleIdleFps();
})();

// ── 缩放：普通滚轮 = 居中缩放；Alt+滚轮 = **以指针为锚**缩放（Item 9）──// 锚定公式：`ratio = next / oldScale`，`ox = dx - (dx - oldOx) * ratio`（y 同理），
// 其中 dx / dy 是光标相对舞台中心的偏移。这样「光标下的那一点」缩放前后不动，
// 与 v1 `zoomAtPointer` 的手感一致；scale 与 offset **一起**落盘，不是只存缩放。
stage.addEventListener('wheel', function (ev) {
  if (!cfg) return;
  if (!cfg.model && !cfg.image) return;
  ev.preventDefault();
  var factor = ev.deltaY < 0 ? 1.1 : 1 / 1.1;
  var oldScale = Number(cfg.scale) || 1;
  var next = Math.round(Math.min(8, Math.max(0.4, oldScale * factor)) * 100) / 100;
  if (next === oldScale) return;
  var ratio = next / oldScale;
  var ox = Number(cfg.offsetX) || 0;
  var oy = Number(cfg.offsetY) || 0;
  if (ev.altKey) {
    var rect = stage.getBoundingClientRect();
    var dx = ev.clientX - (rect.left + rect.width / 2);
    var dy = ev.clientY - (rect.top + rect.height / 2);
    ox = dx - (dx - ox) * ratio;
    oy = dy - (dy - oy) * ratio;
    ox = Math.round(ox * 100) / 100;
    oy = Math.round(oy * 100) / 100;
    cfg.offsetX = ox;
    cfg.offsetY = oy;
  }
  cfg.scale = next;
  if (handle) { handle.setScale(next); handle.setOffset(ox, oy); }
  else if (cfg.image) {
    var img = $('img');
    img.style.transform = 'translate(' + ox + 'px,' + oy + 'px) scale(' + next + ')';
  }
  // scale 与 offset 都发（Alt 缩放时 offset 变了，只发 scale 会让下次 apply 回跳）。
  post({ type: 'scale', value: next, offsetX: ox, offsetY: oy, atPointer: !!ev.altKey });
  scheduleTransformCommit();
}, { passive: false });

// ── Pet V5：变换回写（滚轮缩放 / Alt 拖拽挪模型结束后 300ms 防抖）──
// 三端单一真源：页面先 `POST /api/pet/config` 落盘，再把同一份值通知宿主广播给控制台。
var transformCommitTimer = 0;
function hostEvent(o) {
  if (window.__lunacPetHostEvent) {
    try { window.__lunacPetHostEvent(o); return; } catch (e) {}
  }
  post(o);
}
function scheduleTransformCommit() {
  if (IS_CONSOLE || !cfg) return;
  if (transformCommitTimer) { clearTimeout(transformCommitTimer); transformCommitTimer = 0; }
  transformCommitTimer = setTimeout(function () {
    transformCommitTimer = 0;
    commitTransformToDaemon();
  }, 300);
}
function commitTransformToDaemon() {
  if (IS_CONSOLE || !cfg) return;
  var payload = {
    scale: Number(cfg.scale) || 1,
    rotation: Number(cfg.rotation) || 0,
    offsetX: Number(cfg.offsetX) || 0,
    offsetY: Number(cfg.offsetY) || 0
  };
  hostEvent({ type: 'transform-commit', payload: payload });
  if (typeof fetch !== 'function') return;
  try {
    fetch(petChatUrl('/api/pet/config'), {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(payload)
    }).catch(function () {});
  } catch (e) {}
}
