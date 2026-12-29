// ── 动作页 ──
var selectedMotion = -1;
var selectedChain = -1;
// CMD-061：行内图标的 SVG（深石墨风格，零 emoji，统一 13×13 描边）。
var ICON_PLAY = '<svg viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.5" ' +
  'stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 2.5 L11 7 L4 11.5 Z"/></svg>';
var ICON_STOP = '<svg viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.5" ' +
  'stroke-linecap="round" aria-hidden="true"><path d="M4 4 L10 10 M10 4 L4 10"/></svg>';
var ICON_LOOP = '<svg viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.5" ' +
  'stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">' +
  '<path d="M2.5 6 L2.5 4.6 A2 2 0 0 1 4.5 2.6 L10 2.6"/><path d="M8.4 1 L10 2.6 L8.4 4.2"/>' +
  '<path d="M11.5 8 L11.5 9.4 A2 2 0 0 1 9.5 11.4 L4 11.4"/><path d="M5.6 13 L4 11.4 L5.6 9.8"/>' +
  '</svg>';
var ICON_EDIT = '<svg viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.5" ' +
  'stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">' +
  '<path d="M9.2 2.4 L11.6 4.8 L5.2 11.2 L2.4 11.6 L2.8 8.8 Z"/><path d="M8.2 3.4 L10.6 5.8"/></svg>';
var ICON_UP = '<svg viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.5" ' +
  'stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M7 11 L7 3"/><path d="M3.6 6.4 L7 3 L10.4 6.4"/></svg>';
var ICON_DOWN = '<svg viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.5" ' +
  'stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M7 3 L7 11"/><path d="M3.6 7.6 L7 11 L10.4 7.6"/></svg>';
var ICON_COPY = '<svg viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.5" ' +
  'stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">' +
  '<path d="M5 5 L11.5 5 L11.5 11.5 L5 11.5 Z"/><path d="M9 5 L9 2.5 L2.5 2.5 L2.5 9 L5 9"/></svg>';

/// 造一个行内图标按钮（`label` 只作为 title / aria-label，不显示文字）。
function iconBtn(icon, label, extraClass) {
  var btn = document.createElement('button');
  btn.type = 'button';
  btn.className = 'icon-btn' + (extraClass ? ' ' + extraClass : '');
  btn.innerHTML = icon;
  btn.title = label;
  btn.setAttribute('aria-label', label);
  return btn;
}

/// 「这个动作现在是不是在循环」——「循环常驻」与「本动作参数链的 loop」是两个开关，
/// 页面上只留一个语义：**任一为真即视为循环**（常驻是 CMD-035 的偏好，链是 CMD-061 的）。
function motionLoopOn(name) {
  if ((CONS.idleMotions || []).indexOf(name) >= 0) return true;
  var entry = (CONS.motionChains && CONS.motionChains.motions && CONS.motionChains.motions[name]) || null;
  return !!(entry && entry.loop);
}

/// 写动作的循环状态：两个开关一起写（想彻底关掉循环就得两处都关）。
function setMotionLoop(name, on) {
  var idle = (CONS.idleMotions || []).slice();
  var at = idle.indexOf(name);
  if (on && at < 0) idle.push(name);
  if (!on && at >= 0) idle.splice(at, 1);
  CONS.idleMotions = idle;
  consPost({ type: 'idle-motion', name: name, on: on });
  var chains = CONS.motionChains || { motions: {} };
  chains.motions = chains.motions || {};
  chains.motions[name] = chains.motions[name] || { loop: false, steps: [] };
  chains.motions[name].loop = on;
  consPost({ type: 'motion-chains-save', motionChains: chains });
}

function renderMotions() {
  var list = $('motionList');
  list.innerHTML = '';
  if (!CONS.motions.length) {
    list.innerHTML = '<div class="cons-empty">这个模型没有动作文件</div>';
    return;
  }
  CONS.motions.forEach(function (m, index) {
    var row = document.createElement('div');
    row.className = 'cons-item' + (selectedMotion === index ? ' sel' : '');
    row.style.cursor = 'pointer';
    var label = document.createElement('span');
    label.className = 'grow';
    label.textContent = m.name + '  #' + index;
    row.title = m.path || '';
    // CMD-061 Item 2：行内只剩「播放 / 循环 / 编辑」三个图标。
    var actions = document.createElement('div');
    actions.className = 'row-actions';
    var looped = motionLoopOn(m.name);
    var playing = (CONS.playingMotion || '') === m.name;
    var play = iconBtn(playing ? ICON_STOP : ICON_PLAY, playing ? '停止' : '播放', '');
    var loop = iconBtn(ICON_LOOP, looped ? '循环：开（点一下关掉）' : '循环：关（点一下打开）',
      looped ? 'on' : '');
    var edit = iconBtn(ICON_EDIT, '编辑参数链');
    play.addEventListener('click', function (ev) {
      ev.stopPropagation();
      if (playing) {
        CONS.playingMotion = '';
        consPost({ type: 'motions-stop' });
        renderMotions();
        return;
      }
      selectedMotion = index;
      CONS.playingMotion = m.name;
      playMotionEntry(m, looped);
      renderMotions();
    });
    loop.addEventListener('click', function (ev) {
      ev.stopPropagation();
      setMotionLoop(m.name, !looped);
      renderMotions();
      setHint('motionHint', looped ? ('「' + m.name + '」循环已关') : ('「' + m.name + '」循环已开'));
    });
    edit.addEventListener('click', function (ev) {
      ev.stopPropagation();
      selectedMotion = index;
      openMotionEdit(index);
    });
    actions.appendChild(play);
    actions.appendChild(loop);
    actions.appendChild(edit);
    row.appendChild(label);
    row.appendChild(actions);
    row.addEventListener('click', function () {
      selectedMotion = index;
      renderMotions();
    });
    row.addEventListener('dblclick', function () {
      selectedMotion = index;
      playMotionEntry(m, looped);
    });
    list.appendChild(row);
  });
}
/// 播一条动作：有存好的参数链就走链，否则按普通 motion3 播。
///
/// `loop` 由调用方给（页面用行的「循环」状态，动作链用链自己的 `loop`），
/// 两边都不再读一个全局勾选框（CMD-061 Item 2 把那些控件删掉了）。
// 用 function 声明（不是 `var f = function`）：上面的消息监听器在脚本解析早期就会
// 注册，函数声明会被提升，避免「消息先到、函数还没赋值」的 TDZ 报错。
function playMotionEntry(motion, loop) {
  if (!motion) return;
  var index = CONS.motions.indexOf(motion);
  var chain = motionChainOf(motion.name);
  if (chain && (chain.steps || []).length) {
    playMotionChain(motion, chain, !!loop, ++chainToken);
    return;
  }
  if (index < 0) return;
  // 显示窗（已经拿到 `handle`）**必须**直接播，绝不能再把 `motions-play` 发回去：
  // 那会被同一条消息监听器接住 → 又进 `playMotionEntry` → 无限自激（卡死 / 闪退）。
  if (handle && (typeof handle.playMotion === 'function' || typeof handle.playChain === 'function')) {
    try {
      if (loop && typeof handle.playChain === 'function') {
        handle.playChain([{ index: index, ms: 2600, hardMs: 3100 }], true);
      } else if (typeof handle.playMotion === 'function') {
        handle.playMotion('Lunac', index, 1);
      }
    } catch (e) {}
    return;
  }
  // 只有**没有** `handle` 的独立控制台窗口才走这条转发。
  consPost({
    type: 'motions-play',
    index: index,
    // 引擎侧的常驻循环由 `idleMotions` 清单驱动；这里只表达「这一次要循环」。
    loop: !!loop,
    durationMs: 2600
  });
}

/// 动作名 → 它的参数链条目（`lunac.motion-chains.json` 的 `motions[名字]`）。
function motionChainOf(name) {
  var table = (CONS.motionChains && CONS.motionChains.motions) || null;
  if (!table) return null;
  return table[name] || null;
}

// ── 动作参数链播放（CMD-061 Item 4）──
// 一条「参数链」= 若干步：`kind:"param"`（把某个参数按缓动滑到目标值 / 结束后复位）与
// `kind:"expression"`（切表情，持续 0 = 保持）。**显示窗**才是唯一有引擎实例的地方，
// 所以插值在这里跑（控制台没有 handle）。
//
// 与 `playChain`（多动作串联）分工：这里先按参数链播完**当前动作**，再把剩下的交给
// `playChain`，于是两种链可以同一条队列里接力。
var motionRaf = 0;

function easingAt(kind, t) {
  var p = Math.min(1, Math.max(0, Number(t) || 0));
  if (kind === 'linear') return p;
  if (kind === 'bounce') {
    // 终点收得住的弹一下：三次方回弹，p=1 时恰好等于 1。
    var b = 1 - Math.pow(1 - p, 3);
    return b - Math.sin(p * Math.PI) * 0.12 * (1 - p);
  }
  // smooth（默认）：平滑起步收尾。
  return p * p * (3 - 2 * p);
}

/// 停下来：取消 rAF、清掉步骤队列、停引擎动作。
function stopMotionChain() {
  chainToken += 1;
  if (chainWait && chainWait.timer) { clearTimeout(chainWait.timer); }
  chainWait = null;
  if (motionRaf) { cancelAnimationFrame(motionRaf); motionRaf = 0; }
  // CMD-062 Item 3：引擎**没有** `stopAllMotions`（之前的调用被 try 吃掉，
  // 于是「停止」永远没反应）。真实存在的是 `stopChain`。
  try { if (handle && typeof handle.stopChain === 'function') handle.stopChain(); } catch (e) {}
}

/// 平滑把参数推到 `target`，持续 `ms` 毫秒，然后 `done`。
function tweenParam(paramId, target, ms, easing, done) {
  var from = Number(
    (CONS.liveParams && CONS.liveParams[paramId] != null)
      ? CONS.liveParams[paramId]
      : target
  );
  if (!isFinite(from)) from = 0;
  var span = Math.max(0, Number(ms) || 0);
  if (!span) {
    try { if (handle) handle.setParameter(paramId, target); } catch (e) {}
    done();
    return;
  }
  var t0 = 0;
  function frame(now) {
    if (!t0) t0 = now;
    var p = Math.min(1, (now - t0) / span);
    var v = from + (target - from) * easingAt(easing, p);
    try { if (handle) handle.setParameter(paramId, v); } catch (e) {}
    if (p < 1) { motionRaf = requestAnimationFrame(frame); return; }
    motionRaf = 0;
    done();
  }
  motionRaf = requestAnimationFrame(frame);
}

/// 播「当前动作」的参数链；`onDone` 里接后续（动作链的下一步）。
function playMotionChain(motion, chain, loop, token, onDone) {
  if (!chain || !Array.isArray(chain.steps) || !chain.steps.length) {
    if (onDone) onDone();
    return;
  }
  var steps = chain.steps;
  var at = 0;
  function step() {
    if (token !== chainToken) return;
    if (at >= steps.length) {
      if (loop) { at = 0; } else {
        if (onDone) { onDone(); return; }
        return;
      }
    }
    var s = steps[at] || {};
    at += 1;
    var delay = Math.max(0, Number(s.delayMs) || 0);
    var after = function () {
      if (token !== chainToken) return;
      if (delay) setTimeout(function () { if (token === chainToken) step(); }, delay);
      else step();
    };
    if (s.kind === 'expression') {
      var name = String(s.name || '');
      try {
        // 没实例（控制台不挂 Live2D）就当空操作；链仍然按时往下走。
        if (handle) {
          if (s.enabled === false) handle.resetExpressions();
          else if (name) handle.setExpression(name);
        }
      } catch (e) {}
      var hold = Math.max(0, Number(s.durationMs) || 0);
      if (hold) {
        setTimeout(function () {
          if (token !== chainToken) return;
          try { if (handle) handle.resetExpressions(); } catch (e) {}
          after();
        }, hold);
      } else {
        after();
      }
      return;
    }
    // 参数步：先摆到「起点」再滑？不 —— 起点就是当前值，直接滑到 targetValue。
    var id = String(s.paramId || '');
    var target = Number(s.targetValue);
    if (!isFinite(target)) target = 0;
    if (!id) { after(); return; }
    var before = CONS.liveParams ? CONS.liveParams[id] : null;
    tweenParam(id, target, Number(s.durationMs) || 0, String(s.easing || 'smooth'), function () {
      if (token !== chainToken) return;
      if (CONS.liveParams) CONS.liveParams[id] = target;
      if (s.resetAfter && before != null) {
        var back = Number(before);
        if (isFinite(back)) {
          tweenParam(id, back, Math.max(120, Number(s.durationMs) || 0), 'smooth', after);
          return;
        }
      }
      after();
    });
  }
  step();
}

/// 动作播放进度条（引擎按 ~12Hz 报 `{index, elapsedMs, totalMs}`，null = 播完了）。
function renderMotionProgress(progress) {
  var bar = $('motionProgress');
  if (!bar) return;
  var inner = bar.querySelector('span');
  if (!progress || !(Number(progress.totalMs) > 0)) {
    bar.classList.remove('on');
    if (inner) inner.style.width = '0';
    return;
  }
  bar.classList.add('on');
  var pct = Math.max(0, Math.min(1, Number(progress.elapsedMs) / Number(progress.totalMs)));
  if (inner) inner.style.width = Math.round(pct * 100) + '%';
}
/// 主动反应页回填（CMD-062 Item 1：只剩一个开关，历史数值字段不再有控件）。
function renderProactive(cfg) {
  var p = cfg || {};
  var ck = $('ckProactive');
  if (ck) ck.checked = !!p.enabled;
}
// 参数置顶列表卡片已从调试页移除（CMD-055 Item 3）：`CONS.params` 仍保留成最新值
// （导入 / 置顶回执都会刷新它），只是不再有独立列表 UI。
// 停止动作 / 停止链：工具栏上不再有按钮，改走行内的播放图标（再点一次 = 停），
// 以及各编辑器的「停止」。
function renderChains() {
  var list = $('chainList');
  list.innerHTML = '';
  if (!CONS.chains.length) {
    list.innerHTML = '<div class="cons-empty">还没有动作链</div>';
    return;
  }
  CONS.chains.forEach(function (c, index) {
    var row = document.createElement('div');
    row.className = 'cons-item' + (selectedChain === index ? ' sel' : '');
    row.style.cursor = 'pointer';
    var label = document.createElement('span');
    label.className = 'grow';
    label.textContent = (c.name || ('链 ' + (index + 1))) + '  ' + ((c.steps || []).length + ' 步');
    // CMD-061 Item 2：动作链行与动作行**同一套**三个图标（播放 / 循环 / 编辑）。
    var actions = document.createElement('div');
    actions.className = 'row-actions';
    var loopOn = !!c.loop;
    var playBtn = iconBtn(ICON_PLAY, '播放这条链');
    var loopBtn = iconBtn(ICON_LOOP, loopOn ? '循环：开（点一下关掉）' : '循环：关（点一下打开）',
      loopOn ? 'on' : '');
    var editBtn = iconBtn(ICON_EDIT, '编辑动作链');
    playBtn.addEventListener('click', function (ev) {
      ev.stopPropagation();
      selectedChain = index;
      consPost({ type: 'chains-play', index: index, loop: loopOn });
    });
    loopBtn.addEventListener('click', function (ev) {
      ev.stopPropagation();
      c.loop = !loopOn;
      // 循环状态改了就落盘（与「常驻循环」同一条纪律：不点保存也不丢）。
      saveChains();
      renderChains();
      setHint('chainHint', c.loop ? ('「' + (c.name || '链') + '」会循环') : '循环已关');
    });
    editBtn.addEventListener('click', function (ev) {
      ev.stopPropagation();
      selectedChain = index;
      openChainEdit(index);
    });
    actions.appendChild(playBtn);
    actions.appendChild(loopBtn);
    actions.appendChild(editBtn);
    row.appendChild(label);
    row.appendChild(actions);
    row.addEventListener('click', function () {
      selectedChain = index;
      renderChains();
    });
    list.appendChild(row);
  });
}

// ── 主动反应页（CMD-062 Item 1）：唯一开关，改了立刻落盘 ──
$('ckProactive').addEventListener('change', function () {
  consPost({ type: 'proactive-set', patch: { enabled: $('ckProactive').checked } });
});

// ── 语音页 ──
$('ckVoice').addEventListener('change', function () {
  consPost({ type: 'voice-set', patch: { enabled: $('ckVoice').checked } });
});
$('btnVoiceTest').addEventListener('click', function () {
  consPost({ type: 'voice-speak', text: '你好，我是你的桌宠。' });
});

// ── 人格页 ──
function personaCountText() {
  var area = $('tAreaPersona');
  if (!area) return;
  var max = Number(CONS.personaMaxChars) || 8000;
  $('personaHint').textContent = String(area.value || '').length + ' / ' + max;
}

function ensurePersonaSelect() {
  var sel = $('selPetPersona');
  if (sel) return sel;
  var host = $('petPersonaPicker');
  if (!host) return null;
  sel = document.createElement('select');
  sel.className = 'cons-in';
  sel.id = 'selPetPersona';
  sel.title = '选择要编辑的桌宠人格预设';
  host.appendChild(sel);
  return sel;
}

function renderPersonaPresets(m) {
  var sel = ensurePersonaSelect();
  if (!sel) return;
  var list = Array.isArray(m.presets) ? m.presets : (CONS.personaPresets || []);
  if (Array.isArray(m.presets)) CONS.personaPresets = m.presets;
  var active = (m.activePetId == null ? CONS.activePetPersonaId : String(m.activePetId)) || '';
  if (m.activePetId != null) CONS.activePetPersonaId = String(m.activePetId);
  sel.innerHTML = '';
  if (!list.length) {
    var empty = document.createElement('option');
    empty.value = '';
    empty.textContent = '（还没有桌宠人格预设）';
    sel.appendChild(empty);
    sel.disabled = true;
    return;
  }
  sel.disabled = false;
  list.forEach(function (item) {
    if (!item || item.id == null || item.id === '') return;
    var option = document.createElement('option');
    option.value = String(item.id);
    option.textContent = item.name ? String(item.name) : String(item.id);
    if (String(item.id) === active) option.selected = true;
    sel.appendChild(option);
  });
  // 激活项不在可选项里（人格被删 / 数据未同步）：回落到第一项，别让下拉空着。
  if (active && sel.value !== active) sel.selectedIndex = 0;
}

$('btnSavePersona').addEventListener('click', function () {
  consPost({ type: 'persona-save', text: $('tAreaPersona').value });
});
var personaSelect = ensurePersonaSelect();
if (personaSelect) {
  personaSelect.addEventListener('change', function () {
    var id = personaSelect.value;
    if (!id) return;
    consPost({ type: 'persona-activate', id: id });
  });
}
$('tAreaPersona').addEventListener('input', personaCountText);
$('btnRefreshMemory').addEventListener('click', function () { consPost({ type: 'memory-load' }); });
$('btnClearMemory').addEventListener('click', function () {
  // 两步确认（CMD-035 Item 4）：清空事实记忆不可撤销，第一次点击只换成确认态。
  if (clearMemoryArmed) {
    clearMemoryArmed = false;
    var btn = $('btnClearMemory');
    btn.textContent = '清空事实记忆';
    btn.classList.remove('armed');
    $('clearMemoryHint').textContent = '';
    consPost({ type: 'memory-clear', kind: 'memory' });
    return;
  }
  clearMemoryArmed = true;
  var btn = $('btnClearMemory');
  btn.textContent = '确认清空？';
  btn.classList.add('armed');
  $('clearMemoryHint').textContent = '再点一次就清空，10 秒内不点自动取消。';
  setTimeout(function () {
    if (!clearMemoryArmed) return;
    clearMemoryArmed = false;
    btn.textContent = '清空事实记忆';
    btn.classList.remove('armed');
    $('clearMemoryHint').textContent = '';
  }, 10000);
});

// ── 热键页：8 种动作类型 / VTube 导入 / 试一下 / 恢复默认（CMD-035 Item 3）──
var HOTKEY_ACTION_LABELS = {
  motion: '动作', expression: '表情', param: '参数', chain: '动作链',
  toggleThrough: '切换穿透', console: '打开控制台', chat: '说一句话', quit: '退出桌宠'
};
var HOTKEY_ACTION_KEYS = Object.keys(HOTKEY_ACTION_LABELS);
fillPetSelect('selHotkeyAction', HOTKEY_ACTION_KEYS, function (key) {
  return HOTKEY_ACTION_LABELS[key] || key;
}, function (key) {
  // 换类型就重置目标下拉的内容（每类目标的取值空间不一样）。
  renderHotkeyTargets(key);
});
// CMD-060 Item 2：「从 VTube Studio 导入」/「试一下选中的」/「恢复默认」三个按钮已删除。
// VTS 热键表现在由导入模型文件夹时自动带进来（见 pet.rs 的 `import_model_folder`）。
// CMD-061：弹层开关与「循环」状态（新建动作 / 参数链 / 动作链 / 参数别名）。
function openModal(id) { var el = $(id); if (el) el.classList.add('on'); }
function closeModal(id) { var el = $(id); if (el) el.classList.remove('on'); }
$('btnOpenMotionCreate').addEventListener('click', function () {
  $('inNewMotion').value = '';
  $('inMotionSec').value = '2';
  $('inMotionVal').value = '0';
  openModal('motionCreateModal');
  $('inNewMotion').focus();
});
$('hmMotionCreateClose').addEventListener('click', function () { closeModal('motionCreateModal'); });
$('btnMotionCreateCancel').addEventListener('click', function () { closeModal('motionCreateModal'); });
$('btnMotionCreateConfirm').addEventListener('click', function () {
  var name = $('inNewMotion').value.trim();
  if (!name) { $('motionHint').textContent = '先给新动作起个名字'; return; }
  if (!/\.motion3\.json$/.test(name)) name += '.motion3.json';
  var ids = [];
  // 参数 id 取「调试」页从引擎读到的那份参数表（没有就只建一个壳）。
  ((CONS.coreIds && CONS.coreIds.parameters) || []).forEach(function (param) {
    if (param && param.id) ids.push(param.id);
  });
  consPost({
    type: 'motions-create',
    name: name,
    ids: ids.slice(0, 64),
    duration: Number($('inMotionSec').value) || 2,
    value: Number($('inMotionVal').value) || 0,
    // CMD-061 Item 1：物理参数**恒定包含**（页面上已经没有那个开关了）。
    includePhysics: true
  });
  closeModal('motionCreateModal');
  $('motionHint').textContent = '正在生成 ' + name + '…';
});
// ── 动作参数链编辑器（CMD-061 Item 4）──
// 草稿态：打开时把当前链**深拷贝**到 `MOTION_DRAFT`，保存才写回 `CONS.motionChains`；
// 「取消」直接丢掉草稿。「试播」走与显示窗同一套插值，所以预览所见即所得。
var MOTION_DRAFT = null;
var MOTION_DRAFT_AT = -1;

function openMotionEdit(index) {
  var motion = CONS.motions[index];
  if (!motion) return;
  MOTION_DRAFT_AT = index;
  var saved = motionChainOf(motion.name) || { loop: false, steps: [] };
  MOTION_DRAFT = {
    loop: !!saved.loop || (CONS.idleMotions || []).indexOf(motion.name) >= 0,
    steps: JSON.parse(JSON.stringify(saved.steps || []))
  };
  $('hmMotionEditTitle').textContent = '参数链编辑器 — ' + motion.name;
  $('inMotionRename').value = motion.name;
  $('ckMotionEditLoop').checked = !!MOTION_DRAFT.loop;
  renderMotionSteps();
  openModal('motionEditModal');
}

/// 步骤卡片：编号 + 类型徽标 + 上移 / 下移 / 复制 / 删除。
function renderMotionSteps() {
  var box = $('motionStepList');
  if (!box) return;
  box.innerHTML = '';
  var steps = (MOTION_DRAFT && MOTION_DRAFT.steps) || [];
  if (!steps.length) {
    box.innerHTML = '<div class="cons-empty">还没有步骤：点「+ 添加参数步骤」开始</div>';
    return;
  }
  var params = paramOptionList();
  var exprs = expressionOptionList();
  steps.forEach(function (step, index) {
    var isParam = step.kind !== 'expression';
    var card = document.createElement('div');
    card.className = 'step-card';
    var head = document.createElement('div');
    head.className = 'step-head';
    var no = document.createElement('span');
    no.className = 'step-no';
    no.textContent = String(index + 1);
    var badge = document.createElement('span');
    badge.className = 'step-badge';
    badge.textContent = isParam ? '参数' : '表情';
    var grow = document.createElement('span');
    grow.className = 'grow';
    head.appendChild(no);
    head.appendChild(badge);
    head.appendChild(grow);
    var up = iconBtn(ICON_UP, '上移');
    var down = iconBtn(ICON_DOWN, '下移');
    var dup = iconBtn(ICON_COPY, '复制这一步');
    var del = iconBtn(ICON_STOP, '删除这一步', 'danger');
    up.addEventListener('click', function () { moveDraftStep(index, -1); });
    down.addEventListener('click', function () { moveDraftStep(index, 1); });
    dup.addEventListener('click', function () {
      MOTION_DRAFT.steps.splice(index + 1, 0, JSON.parse(JSON.stringify(step)));
      renderMotionSteps();
    });
    del.addEventListener('click', function () {
      MOTION_DRAFT.steps.splice(index, 1);
      renderMotionSteps();
    });
    head.appendChild(up);
    head.appendChild(down);
    head.appendChild(dup);
    head.appendChild(del);
    card.appendChild(head);
    if (isParam) {
      card.appendChild(stepRow('参数', stepPick(params, step.paramId || '', function (id) {
        step.paramId = id;
      })));
      // 目标值：滑条 + 数字框（同一个值两种输入方式），范围取该参数在引擎里的 min/max。
      card.appendChild(stepRow('目标值', stepTarget(step)));
      card.appendChild(stepRow('持续(ms)', stepInput(step, 'durationMs', 50, 0, 60000, 400)));
      card.appendChild(stepRow('延迟(ms)', stepInput(step, 'delayMs', 20, 0, 60000, 0)));
      card.appendChild(stepRow('缓动', stepSelect(step, 'easing',
        [['smooth', '平滑'], ['linear', '线性'], ['bounce', '弹性']], 'smooth', null)));
      card.appendChild(stepRow('复位', stepToggle(step, 'resetAfter', '走完回到起始值')));
    } else {
      card.appendChild(stepRow('表情', stepPick(exprs, step.name || '', function (name) {
        step.name = name;
      })));
      card.appendChild(stepRow('开关', stepSelect(step, 'enabled',
        [['on', '开启'], ['off', '关闭']], step.enabled === false ? 'off' : 'on',
        function (value) { step.enabled = value !== 'off'; })));
      card.appendChild(stepRow('持续(ms)', stepInput(step, 'durationMs', 50, 0, 60000, 0)));
      card.appendChild(stepRow('延迟(ms)', stepInput(step, 'delayMs', 20, 0, 60000, 0)));
    }
    box.appendChild(card);
  });
}

function moveDraftStep(index, delta) {
  if (!MOTION_DRAFT) return;
  var to = index + delta;
  if (to < 0 || to >= MOTION_DRAFT.steps.length) return;
  var moved = MOTION_DRAFT.steps.splice(index, 1)[0];
  MOTION_DRAFT.steps.splice(to, 0, moved);
  renderMotionSteps();
}

/// 目标值：滑条 + 数字框。范围取该参数在引擎里的 min/max（读不到就按 -1..1 兜底）。
function stepTarget(step) {
  var box = document.createElement('span');
  box.style.display = 'flex';
  box.style.alignItems = 'center';
  box.style.gap = '6px';
  box.style.flex = '2';
  box.style.minWidth = '120px';
  var meta = findParamMeta(step.paramId);
  var min = meta && isFinite(Number(meta.min)) ? Number(meta.min) : -1;
  var max = meta && isFinite(Number(meta.max)) ? Number(meta.max) : 1;
  if (!(max > min)) { min = -1; max = 1; }
  var span = max - min;
  var range = document.createElement('input');
  range.type = 'range';
  range.className = 'pet-range';
  range.min = String(min);
  range.max = String(max);
  range.step = String(span > 4 ? 0.01 : (span > 0.4 ? 0.001 : 0.0001));
  var number = stepInput(step, 'targetValue', 0.1, min, max, 0);
  var cur = Number(step.targetValue);
  range.value = String(isFinite(cur) ? Math.min(max, Math.max(min, cur)) : 0);
  range.addEventListener('input', function () {
    var v = Number(range.value);
    if (!isFinite(v)) return;
    step.targetValue = v;
    number.value = String(v);
  });
  number.addEventListener('input', function () {
    var v = Number(number.value);
    if (!isFinite(v)) return;
    range.value = String(Math.min(max, Math.max(min, v)));
  });
  box.appendChild(range);
  box.appendChild(number);
  return box;
}

/// 参数 id → 引擎报上来的那条参数（含 min/max/def）。
function findParamMeta(id) {
  var list = (CONS.coreIds && CONS.coreIds.parameters) || [];
  for (var i = 0; i < list.length; i++) {
    if (list[i] && list[i].id === id) return list[i];
  }
  return null;
}

/// 一行 `标签 + 控件`（步骤卡片里反复出现的小结构）。
function stepRow(label, control) {
  var row = document.createElement('div');
  row.className = 'step-row';
  var lab = document.createElement('label');
  lab.textContent = label;
  row.appendChild(lab);
  row.appendChild(control);
  return row;
}

function stepInput(step, key, stepSize, min, max, fallback) {
  var input = document.createElement('input');
  input.className = 'cons-in';
  input.type = 'number';
  if (stepSize != null) input.step = String(stepSize);
  if (min != null) input.min = String(min);
  if (max != null) input.max = String(max);
  if (fallback != null && step[key] == null) step[key] = fallback;
  input.value = step[key] == null ? '' : String(step[key]);
  input.addEventListener('input', function () {
    var raw = input.value.trim();
    if (raw === '' || raw === '-' || raw === '.' || raw === '-.') return;
    var value = Number(raw);
    if (!isFinite(value)) return;
    step[key] = value;
  });
  input.addEventListener('blur', function () {
    if (step[key] != null) input.value = String(step[key]);
  });
  return input;
}

function stepSelect(step, key, options, fallback, onPick) {
  var sel = document.createElement('select');
  sel.className = 'cons-in';
  var current = step[key] == null ? fallback : String(step[key]);
  options.forEach(function (pair) {
    var opt = document.createElement('option');
    opt.value = pair[0];
    opt.textContent = pair[1];
    if (pair[0] === current) opt.selected = true;
    sel.appendChild(opt);
  });
  sel.addEventListener('change', function () {
    if (onPick) onPick(sel.value);
    else step[key] = sel.value;
  });
  return sel;
}

function stepToggle(step, key, label) {
  var wrap = document.createElement('label');
  wrap.className = 'settings-toggle';
  wrap.title = label;
  var cb = document.createElement('input');
  cb.type = 'checkbox';
  cb.checked = step[key] === true;
  cb.addEventListener('change', function () { step[key] = cb.checked; });
  var track = document.createElement('span');
  track.className = 'track';
  var thumb = document.createElement('span');
  thumb.className = 'thumb';
  wrap.appendChild(cb);
  wrap.appendChild(track);
  wrap.appendChild(thumb);
  return wrap;
}

/// 参数 / 表情都用一个「原生 select + 展示名」的轻量选择器：候选可能几十个，
/// `pet-select` 那种自定义下拉在弹层里会跟滚动打架，原生 select 反而更好用。
function stepPick(options, current, onPick) {
  var sel = document.createElement('select');
  sel.className = 'cons-in';
  var seen = {};
  var all = [];
  (options || []).forEach(function (id) {
    var text = String(id == null ? '' : id);
    if (!text || seen[text]) return;
    seen[text] = 1;
    all.push(text);
  });
  if (current && !seen[current]) all.unshift(current);
  if (!current) {
    var blank = document.createElement('option');
    blank.value = '';
    blank.textContent = '（未选择）';
    blank.selected = true;
    sel.appendChild(blank);
  }
  all.forEach(function (id) {
    var opt = document.createElement('option');
    opt.value = id;
    // 参数显示「自定义别名 (ParamId)」，表情就是名字本身。
    opt.textContent = id.indexOf('Param') === 0 ? paramLabel(id) : id;
    if (id === current) opt.selected = true;
    sel.appendChild(opt);
  });
  sel.addEventListener('change', function () {
    if (sel.value) onPick(sel.value);
  });
  return sel;
}

/// 参数下拉的候选：引擎报上来的参数表 + 别名表里出现过的 id。
function paramOptionList() {
  var seen = {};
  var out = [];
  ((CONS.coreIds && CONS.coreIds.parameters) || []).forEach(function (p) {
    var id = String((p && p.id) || '');
    if (!id || seen[id]) return;
    seen[id] = 1;
    out.push(id);
  });
  var aliases = (CONS.paramAliases && CONS.paramAliases.aliases) || {};
  Object.keys(aliases).forEach(function (id) {
    if (!seen[id]) { seen[id] = 1; out.push(id); }
  });
  return out;
}

/// 参数 id → 「自定义别名 (ParamId)」的展示名（与调试页同一份数据）。
function paramLabel(id) {
  var alias = ((CONS.paramAliases && CONS.paramAliases.aliases) || {})[id] || null;
  var name = alias && alias.alias ? String(alias.alias) : '';
  return name ? (name + ' (' + id + ')') : id;
}

function expressionOptionList() {
  var out = [];
  ((CONS.coreIds && CONS.coreIds.expressions) || []).forEach(function (item) {
    var name = typeof item === 'string' ? item : String((item && (item.name || item.id)) || '');
    if (name && out.indexOf(name) < 0) out.push(name);
  });
  // CMD-060 Item 1：模型目录里独立的 `*.exp3.json`（模型自己没登记）也要能选。
  ((CONS.config && CONS.config.extraExpressions) || []).forEach(function (item) {
    var name = typeof item === 'string' ? item : String((item && (item.name || item.id)) || '');
    if (name && out.indexOf(name) < 0) out.push(name);
  });
  return out;
}

$('btnStepAddParam').addEventListener('click', function () {
  if (!MOTION_DRAFT) return;
  var first = paramOptionList()[0] || '';
  MOTION_DRAFT.steps.push({
    kind: 'param', paramId: first, targetValue: 0,
    durationMs: 400, delayMs: 0, easing: 'smooth', resetAfter: false
  });
  renderMotionSteps();
});
$('btnStepAddExpr').addEventListener('click', function () {
  if (!MOTION_DRAFT) return;
  MOTION_DRAFT.steps.push({
    kind: 'expression', name: expressionOptionList()[0] || '',
    enabled: true, durationMs: 0, delayMs: 0
  });
  renderMotionSteps();
});
$('btnStepPlay').addEventListener('click', function () {
  var motion = (MOTION_DRAFT_AT >= 0 && CONS.motions[MOTION_DRAFT_AT]) || null;
  if (!motion || !MOTION_DRAFT) return;
  playMotionChain(motion, MOTION_DRAFT, false, ++chainToken);
});
$('btnStepStop').addEventListener('click', function () { stopMotionChain(); });

// ── 调试参数别名（CMD-061 Item 3）──
// 落点在模型目录的 `lunac-live2d/lunac.param-aliases.json`：AI 走 `PetModelConfig`
// 读写的也是这一份，所以页面上写过的名字模型立刻能用。
function openParamAlias(paramId) {
  var entry = ((CONS.paramAliases && CONS.paramAliases.aliases) || {})[paramId] || null;
  $('hmAliasTitle').textContent = '参数别名 — ' + paramId;
  $('inAliasParam').value = paramId;
  $('inAliasName').value = entry && entry.alias ? String(entry.alias) : '';
  $('inAliasDesc').value = entry && entry.description ? String(entry.description) : '';
  openModal('paramAliasModal');
  $('inAliasName').focus();
}

function saveParamAlias(paramId, alias, description) {
  var table = (CONS.paramAliases && CONS.paramAliases.aliases) || {};
  var next = {};
  Object.keys(table).forEach(function (id) { next[id] = table[id]; });
  var name = String(alias || '').trim();
  var desc = String(description || '').trim();
  if (!name && !desc) delete next[paramId];
  else next[paramId] = { alias: name, description: desc };
  CONS.paramAliases = { aliases: next, updatedAt: Date.now() };
  consPost({ type: 'param-aliases-save', paramAliases: CONS.paramAliases });
}

$('btnAliasSave').addEventListener('click', function () {
  var paramId = $('inAliasParam').value;
  if (!paramId) { closeModal('paramAliasModal'); return; }
  saveParamAlias(paramId, $('inAliasName').value, $('inAliasDesc').value);
  closeModal('paramAliasModal');
  renderModelMeta(lastModelMeta);
});
$('btnAliasClear').addEventListener('click', function () {
  var paramId = $('inAliasParam').value;
  if (!paramId) { closeModal('paramAliasModal'); return; }
  $('inAliasName').value = '';
  $('inAliasDesc').value = '';
  saveParamAlias(paramId, '', '');
  closeModal('paramAliasModal');
  renderModelMeta(lastModelMeta);
});
$('btnAliasCancel').addEventListener('click', function () { closeModal('paramAliasModal'); });
$('hmAliasClose').addEventListener('click', function () { closeModal('paramAliasModal'); });

// CMD-061：重命名入口挪进 `#motionEditModal`（改名同时搬走参数链 / 常驻循环的键）。
function renameMotionKeys(fromFile, toFile) {
  var from = String(fromFile || '').replace(/\.motion3\.json$/, '');
  var to = String(toFile || '').replace(/\.motion3\.json$/, '');
  if (!from || !to || from === to) return;
  var idle = (CONS.idleMotions || []).slice();
  var at = idle.indexOf(from);
  if (at >= 0) {
    idle[at] = to;
    CONS.idleMotions = idle;
    consPost({ type: 'idle-motion', name: to, on: true });
  }
  var table = (CONS.motionChains && CONS.motionChains.motions) || null;
  if (table && table[from]) {
    table[to] = table[from];
    delete table[from];
    consPost({ type: 'motion-chains-save', motionChains: CONS.motionChains });
  }
}
$('btnMotionEditSave').addEventListener('click', function () {
  var index = MOTION_DRAFT_AT;
  var motion = (index >= 0 && CONS.motions[index]) || null;
  if (!motion || !MOTION_DRAFT) { closeModal('motionEditModal'); return; }
  // 改名（输入框里换了名字就先搬文件，再存参数链 —— 键跟着新名字走）。
  var wantName = ($('inMotionRename').value || '').trim();
  var current = String(motion.name || '');
  if (wantName && wantName.replace(/\.motion3\.json$/, '') !== current.replace(/\.motion3\.json$/, '')) {
    var from = (current + '.motion3.json').replace(/\.motion3\.json\.motion3\.json$/, '.motion3.json');
    var to = wantName.indexOf('.motion3.json') >= 0 ? wantName : (wantName + '.motion3.json');
    consPost({ type: 'motions-rename', from: from, to: to });
    renameMotionKeys(from, to);
  }
  var keyName = wantName ? wantName.replace(/\.motion3\.json$/, '') : current.replace(/\.motion3\.json$/, '');
  MOTION_DRAFT.loop = !!$('ckMotionEditLoop').checked;
  CONS.motionChains = CONS.motionChains || { motions: {} };
  CONS.motionChains.motions = CONS.motionChains.motions || {};
  CONS.motionChains.motions[keyName] = {
    loop: !!MOTION_DRAFT.loop,
    steps: MOTION_DRAFT.steps || []
  };
  // 循环状态与「常驻循环」清单保持一致（行内只有一个循环图标）。
  setMotionLoop(keyName, !!MOTION_DRAFT.loop);
  consPost({ type: 'motion-chains-save', motionChains: CONS.motionChains });
  closeModal('motionEditModal');
  renderMotions();
  $('motionHint').textContent = '已保存「' + keyName + '」的参数链（' +
    (MOTION_DRAFT.steps || []).length + ' 步）';
});
$('btnMotionEditCancel').addEventListener('click', function () {
  MOTION_DRAFT = null;
  closeModal('motionEditModal');
});
$('hmMotionEditClose').addEventListener('click', function () {
  MOTION_DRAFT = null;
  closeModal('motionEditModal');
});
$('btnMotionEditDelete').addEventListener('click', function () {
  var motion = (MOTION_DRAFT_AT >= 0 && CONS.motions[MOTION_DRAFT_AT]) || null;
  if (!motion) { closeModal('motionEditModal'); return; }
  consPost({ type: 'motions-delete', name: motion.name + '.motion3.json' });
  closeModal('motionEditModal');
  $('motionHint').textContent = '正在删除 ' + motion.name + '…';
});
