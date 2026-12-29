// ── 控制台模式（Item 5）：同一个页面的 `?mode=console` 分支 ──
// `IS_CONSOLE` 在脚本第一行就已求值（见文件头），这里只做分支副作用。
var CONS = { config: null, motions: [], chains: [], hotkeys: [], params: [], idleMotions: [],
  voice: null, hotkeyStates: {}, files: null, progress: null,
  personaPresets: [], activePetPersonaId: '', personaMaxChars: 8000,
  // CMD-055 Item 3.2：用户拖过的参数值按 id 缓存。`model-meta` 会重复到达
  // （重载模型 / 切页 / 宿主补发），每次都从 `value` / `def` 重铺的话，用户刚调的
  // 滑条会被弹回 0 —— 这里以缓存为准。
  coreIds: null, liveParams: {} };

if (IS_CONSOLE) {
  // **控制台不挂 Live2D**：`applyConfig` 里也拦了一道，这里再把舞台藏掉，
  // 免得控制台窗口自己跑一套 WebGL 引擎。
  var st = $('stage');
  if (st) st.style.display = 'none';
  document.body.classList.add('console-mode');
  $('console').classList.add('on');
  startConsole();
}

function consPost(o) { post(o); }

/// 模型元数据 → 调试页的参数滑条（CMD-055 Item 3：表情 / 置顶参数卡片已从调试页删掉，
/// 这里只留干净的参数调节表；`CONS.coreIds` 同时被热键目标下拉复用）。
///
/// 元数据由**显示窗**生成（只有它有引擎实例）：`parameters` 带 min/max/def，
/// `expressions` 是 model3.json 里的表情清单，`parts` / `hasPhysics` 用来说明「影响范围」。
/// 控制台自己**不挂引擎**，所以这里只渲染 + 回发指令（`debug-param`）。
// 最近一次的 `model-meta`（改别名后就地重铺，不必等宿主重发）。
var lastModelMeta = null;

function renderModelMeta(meta) {
  var pWrap = $('paramWrap');
  if (!pWrap) return;
  // 留一份最近一次的 `model-meta`：改别名后要就地重铺这张参数表（不重挂模型）。
  if (meta && meta.model) lastModelMeta = meta;
  pWrap.innerHTML = '';
  if (!meta || !meta.model) {
    pWrap.innerHTML = '<span class="dbg-empty">模型载入后这里有它的参数滑条</span>';
    setHint('paramHint', '');
    return;
  }
  // 物理输出参数每帧被物理写值：拖滑条看不到效果，所以默认跳过并给出提示。
  // 清单来自配置（`physics_output_ids`），控制台不必自己去读 physics3.json。
  var skip = {};
  ((CONS.config && CONS.config.physicsOutputs) || []).forEach(function (id) { skip[id] = 1; });
  var params = meta.parameters || [];
  var pinned = (CONS.config && CONS.config.debugPins &&
    CONS.config.debugPins[meta.model]) || {};
  var shown = 0;
  params.forEach(function (p, i) {
    if (!p || !p.id) return;
    if (skip[p.id]) return;
    // 只给「有意义」的参数：范围退化 / 明显是内部量的（介于 min==max）跳过。
    var min = Number(p.min);
    var max = Number(p.max);
    if (!isFinite(min) || !isFinite(max) || min === max) return;
    var row = document.createElement('div');
    row.className = 'dbg-row';
    var name = document.createElement('span');
    name.className = 'dbg-name';
    // CMD-061 Item 3：有自定义别名就显示「别名 (ParamId)」，没有就只显示 id。
    var aliasEntry = ((CONS.paramAliases && CONS.paramAliases.aliases) || {})[p.id] || null;
    var aliasText = aliasEntry && aliasEntry.alias ? String(aliasEntry.alias) : '';
    name.textContent = aliasText ? (aliasText + ' (' + p.id + ')') : p.id;
    name.title = p.id + '（双击恢复默认 ' + fmt(Number(p.def) || 0, 2) + '）' +
      (aliasEntry && aliasEntry.description ? '\n' + aliasEntry.description : '');
    // 铅笔：给这个参数写别名 / 说明（落到模型目录的 lunac.param-aliases.json）。
    var aliasBtn = iconBtn(ICON_EDIT, '编辑这个参数的别名 / 说明', 'dbg-alias-btn');
    if (aliasText) aliasBtn.classList.add('on');
    aliasBtn.addEventListener('click', function (ev) {
      ev.stopPropagation();
      openParamAlias(p.id);
    });
    var range = document.createElement('input');
    range.type = 'range';
    range.className = 'pet-range';
    range.min = String(min);
    range.max = String(max);
    var span = max - min;
    range.step = String(span > 4 ? 0.01 : (span > 0.4 ? 0.001 : 0.0001));
    // 值来源优先级：用户拖过的缓存 > 置顶值 > 模型当前值 > 默认值。
    // （CMD-055 Item 3.2：缺了第一档的话 `model-meta` 每次重铺都把用户调的值抹掉。）
    var cur = CONS.liveParams[p.id] != null ? Number(CONS.liveParams[p.id])
      : (pinned[p.id] != null ? Number(pinned[p.id])
        : (isFinite(Number(p.value)) ? Number(p.value) : (Number(p.def) || 0)));
    if (!isFinite(cur)) cur = Number(p.def) || 0;
    range.value = String(cur);
    CONS.liveParams[p.id] = cur;
    // 数字框：与滑条同一个值的两种输入方式，框后面不再挂读数。
    var box = document.createElement('input');
    box.type = 'number';
    box.className = 'cons-in';
    box.min = String(min);
    box.max = String(max);
    box.step = range.step;
    box.value = fmt(cur, 2);
    // `echo` 为 false 时不动 `box.value`：打字过程中回写会重置光标、吞掉
    // 还没打完的 `-` / `.` / 末尾小数点（CMD-055R）。
    function push(v, echo) {
      var clamped = Math.min(max, Math.max(min, Number(v)));
      if (!isFinite(clamped)) clamped = Number(p.def) || 0;
      CONS.liveParams[p.id] = clamped;
      range.value = String(clamped);
      syncRangeFill(range);
      if (echo !== false) box.value = fmt(clamped, 2);
      consPost({ type: 'debug-param', id: p.id, value: clamped });
    }
    range.addEventListener('input', function () { push(range.value); });
    box.addEventListener('change', function () { push(box.value); });
    box.addEventListener('blur', function () {
      if (isPartialNumber(box.value) || !isFinite(Number(box.value))) {
        box.value = fmt(Number(range.value), 2);
      }
    });
    box.addEventListener('input', function () {
      if (isPartialNumber(box.value)) return;
      if (String(box.value).trim() === '') return;
      push(box.value, false);
    });
    name.addEventListener('dblclick', function () { push(Number(p.def) || 0); });
    row.appendChild(aliasBtn);
    row.appendChild(name);
    row.appendChild(range);
    row.appendChild(box);
    pWrap.appendChild(row);
    // `--fill` 必须在进 DOM 之后再刷一次：Blink 插入子树时会按初始值重排滑条。
    syncRangeFill(range);
    shown += 1;
  });
  if (!shown) {
    pWrap.innerHTML = '<span class="dbg-empty">这个模型没有可拖动调试的参数</span>';
    setHint('paramHint', '');
  } else {
    setHint('paramHint', Object.keys(skip).length
      ? ('已跳过 ' + Object.keys(skip).length +
        ' 个物理输出参数（每帧由物理写值，拖动无效）')
      : '双击参数名恢复它的默认值。');
  }
  // CMD-055 Item 4：`model-meta` 一到就填 `CONS.coreIds`，热键目标下拉与动作目标
  // 下拉立刻重建 —— 不填的话「表情 / 参数」类热键的目标永远是空的。
  if (meta && meta.model) {
    CONS.coreIds = {
      parameters: (meta.parameters || []).map(function (p) { return { id: p.id }; }),
      expressions: meta.expressions || [],
      motions: CONS.coreIds && CONS.coreIds.motions ? CONS.coreIds.motions : null
    };
    renderHotkeyTargets(
      ($('selHotkeyAction') && $('selHotkeyAction').getAttribute('data-value')) || 'motion',
      null);
  }
}

function fmt(v, digits) { return Number(v).toFixed(digits == null ? 2 : digits); }

/// CMD-055R：数字框在「还没打完」的中间态要放行，不能当成非法值弹回去。
/// `""` / `"-"` / `"."` / `"-."` / 以 `"."` 结尾的串都算中间态。
function isPartialNumber(text) {
  var t = String(text == null ? '' : text).trim();
  return t === '' || t === '-' || t === '.' || t === '-.' || /[.eE]$/.test(t);
}

/// 安全写一行提示（控制台删掉的卡片留下了历史引用，缺元素时不许炸掉整段脚本）。
function setHint(id, text) {
  var el = $(id);
  if (el) el.textContent = String(text == null ? '' : text);
}

/// 控制台侧记一份「形象怎么摆」的当前值（滑条 / 数字框都从它派生）。
/// 偏移滑条没有配对的数字框，所以单独存，`应用` 时一起提交。
var SHAPE = { scale: 1, rotation: 0, ox: 0, oy: 0 };

/// 把配置里的形象四件套回填到滑条 + 数字框 + 读数（控制台是唯一入口，写一处即可）。
/// 缩放滑条用**百分比**（40..800 = 配置的 0.4..8），与 v1 的拉条手感一致。
function fillShapeControls(c) {
  var scale = Number(c.scale) || 1;
  var rot = Number(c.rotation) || 0;
  var ox = Number(c.offsetX) || 0;
  var oy = Number(c.offsetY) || 0;
  SHAPE = { scale: scale, rotation: rot, ox: ox, oy: oy };
  // 拖动中的本地编辑不能被迟到的 `apply` 拽回去：只在没人在拖的时候回填。
  if ($('rgScale')) { $('rgScale').value = String(Math.round(scale * 100)); syncRangeFill($('rgScale')); }
  if ($('inScale')) $('inScale').value = fmt(scale, 2);
  if ($('rgRotation')) { $('rgRotation').value = String(Math.round(rot)); syncRangeFill($('rgRotation')); }
  if ($('inRotation')) $('inRotation').value = String(Math.round(rot));
  if ($('rgOffsetX')) { $('rgOffsetX').value = String(Math.round(ox)); syncRangeFill($('rgOffsetX')); }
  if ($('inOffsetX')) $('inOffsetX').value = String(Math.round(ox));
  if ($('rgOffsetY')) { $('rgOffsetY').value = String(Math.round(oy)); syncRangeFill($('rgOffsetY')); }
  if ($('inOffsetY')) $('inOffsetY').value = String(Math.round(oy));
}

/// CMD-055 Item 3.1：给**滑条元素本身**刷「已填充」比例。
///
/// 直接收元素（不是 id）：参数滑条在 `appendChild` 之前就要算一次 `--fill`，
/// 那时候 `$('dbg_x')` 还查不到。`min`/`max` 用 `Number.isFinite` 判定 ——
/// 旧写法 `Number(el.max) || 100` 在 `max === 0` 时会错把上限当成 100。
function syncRangeFill(el) {
  if (!el) return;
  var min = Number(el.min);
  var max = Number(el.max);
  if (!Number.isFinite(min)) min = 0;
  if (!Number.isFinite(max) || max === min) {
    el.style.setProperty('--fill', '0%');
    return;
  }
  var v = Number(el.value);
  if (!Number.isFinite(v)) v = min;
  var pct = ((v - min) / (max - min)) * 100;
  pct = Math.max(0, Math.min(100, pct));
  el.style.setProperty('--fill', Math.round(pct) + '%');
}

/// 给滑条赋值并刷新「已填充」比例与读数（`--fill` 驱动轨道渐变）。
function setRange(id, value) {
  var el = $(id);
  if (!el) return;
  var min = Number(el.min);
  var max = Number(el.max);
  if (!Number.isFinite(min)) min = 0;
  if (!Number.isFinite(max)) max = 100;
  var v = Math.min(max, Math.max(min, Number(value) || 0));
  el.value = String(v);
  syncRangeFill(el);
  var label = $(id + 'Val');
  if (label) {
    if (id === 'rgSpeechRate') label.textContent = fmt(v, v % 1 ? 1 : 0);
    else if (id === 'rgVoiceSpeed') label.textContent = fmt(v, 1);
    else if (id === 'rgVoiceVolume') label.textContent = fmt(v, 2);
    else label.textContent = String(Math.round(v));
  }
}

// 按「值 → 显示名」填一个自定义下拉，并在选中时回调。
// `selOptions` 只管画一遍；这里把「回填 + 回调」也收进来，页面里就不必各写一套。
function fillPetSelect(id, values, labelOf, onPick, pickFirst) {
  var sel = $(id);
  if (!sel) return;
  var items = values.map(function (value) {
    return { value: value, label: labelOf ? labelOf(value) : String(value) };
  });
  var current = sel.getAttribute('data-value');
  if (!current && pickFirst && items.length) {
    current = items[0].value;
    selSet(sel, current, items[0].label);
  }
  items.forEach(function (item) {
    if (String(item.value) === String(current)) selSet(sel, item.value, item.label);
  });
  selOptions(sel, items, function (value) {
    if (typeof onPick === 'function') onPick(value);
  });
}

// ── 自定义下拉（零原生 select 控件）──
function selSet(sel, value, label) {
  sel.setAttribute('data-value', value == null ? '' : String(value));
  sel.querySelector('.pet-select-btn').textContent = label || '（无）';
}
/// 把展开的菜单摆到按钮下方（CMD-060 Item 4）。
///
/// `position:fixed` + `getBoundingClientRect()`：这样菜单**脱离** `.cons-list`
/// 的 `overflow:auto` 裁剪区，热键只有一条时也不会被切掉半截。
/// 下方放不下就向上翻（`rect.bottom + 菜单高 > window.innerHeight - 8`）。
function placePetSelect(sel) {
  var btn = sel.querySelector('.pet-select-btn');
  var menu = sel.querySelector('.pet-select-menu');
  if (!btn || !menu) return;
  var rect = btn.getBoundingClientRect();
  menu.style.position = 'fixed';
  menu.style.minWidth = Math.round(rect.width) + 'px';
  menu.style.maxHeight = '220px';
  var menuHeight = Math.min(menu.scrollHeight || 0, 220);
  var top = rect.bottom + 4;
  if (rect.bottom + menuHeight > window.innerHeight - 8 && menuHeight > 0) {
    top = Math.max(8, rect.top - 4 - menuHeight);
  }
  menu.style.left = Math.round(rect.left) + 'px';
  menu.style.width = Math.round(rect.width) + 'px';
  menu.style.top = Math.round(top) + 'px';
}
function closePetSelects() {
  Array.prototype.forEach.call(document.querySelectorAll('.pet-select.open'), function (o) {
    o.classList.remove('open');
  });
}
function selOptions(sel, items, onPick) {
  var menu = sel.querySelector('.pet-select-menu');
  menu.innerHTML = '';
  items.forEach(function (it) {
    var row = document.createElement('div');
    row.className = 'pet-select-opt' + (String(it.value) === sel.getAttribute('data-value') ? ' sel' : '');
    row.textContent = it.label;
    row.addEventListener('click', function () {
      selSet(sel, it.value, it.label);
      sel.classList.remove('open');
      onPick(it.value);
    });
    menu.appendChild(row);
  });
}
Array.prototype.forEach.call(document.querySelectorAll('.pet-select'), function (sel) {
  sel.querySelector('.pet-select-btn').addEventListener('click', function (ev) {
    ev.stopPropagation();
    var open = sel.classList.contains('open');
    closePetSelects();
    if (!open) {
      sel.classList.add('open');
      placePetSelect(sel);
    }
  });
});
document.addEventListener('click', closePetSelects);
// 滚动 / 改窗口尺寸：`fixed` 的菜单不跟按钮走，直接收起来最省事。
window.addEventListener('scroll', closePetSelects, true);
window.addEventListener('resize', closePetSelects);

// ── 页签 ──
// CMD-055 Item 3.3：切回「调试」页时把每条滑条的 `value` 与 `--fill` 从
// `CONS.liveParams` 重刷一遍。CSS 已经改成 visibility 叠放（布局树不再被拆），
// 这一层是兜底：Blink 在某些合成路径下仍会把滑块的绘制位置算错。
function resyncDebugRanges() {
  var wrap = $('paramWrap');
  if (!wrap) return;
  Array.prototype.forEach.call(wrap.querySelectorAll('.dbg-row'), function (row) {
    var range = row.querySelector('input[type="range"]');
    var box = row.querySelector('input[type="number"]');
    var label = row.querySelector('.dbg-name');
    if (!range || !label) return;
    var id = label.textContent;
    var v = CONS.liveParams[id];
    if (v != null && Number.isFinite(Number(v))) range.value = String(Number(v));
    syncRangeFill(range);
    if (box && document.activeElement !== box) box.value = fmt(Number(range.value), 2);
  });
}
Array.prototype.forEach.call(document.querySelectorAll('.cons-tab'), function (tab) {
  tab.addEventListener('click', function () {
    var name = tab.getAttribute('data-tab');
    Array.prototype.forEach.call(document.querySelectorAll('.cons-tab'), function (t) {
      t.classList.toggle('on', t === tab);
    });
    Array.prototype.forEach.call(document.querySelectorAll('.cons-page'), function (p) {
      p.classList.toggle('on', p.getAttribute('data-page') === name);
    });
    if (name === 'debug') {
      // 等一帧：页签刚可见时 offsetWidth 才是最终值。
      requestAnimationFrame(resyncDebugRanges);
    }
  });
});

// ── 顶部：模型 / 缩放 / 位置 ──
// CMD-055 Item 1：「浏览」和「导入」合成一个按钮 —— 点它先开应用内选择器，
// 选完确认就立刻导入；输入框里手打过路径时按 Enter 直接导入那一条。
function importFolder(dir) {
  var text = String(dir || '').trim();
  if (!text) { setHint('importHint', '先选一个模型文件夹'); return; }
  $('inFolder').value = text;
  setHint('importHint', '正在导入…');
  consPost({ type: 'import-model-dir', dir: text });
}
$('btnImport').addEventListener('click', function () { pkOpen($('inFolder').value.trim()); });
$('inFolder').addEventListener('keydown', function (ev) {
  if (ev.key !== 'Enter') return;
  ev.preventDefault();
  importFolder($('inFolder').value);
});

// ── 缩放 / 旋转 / 水平偏移 / 垂直偏移 ──
// CMD-055 Item 2：四个控件统一成「标签 + 拉条 + 数字文本框」，框后面不再挂读数
// （`#rgScaleVal` 那四个已被删掉，数字框本身就是读数）。
// 拖动 = 即时预览（不落盘），松手 / 改完数字框 = `set-config` 落盘。
// 每次发出的 patch 都带**全部四个**当前值：只发一个字段的话，显示窗那边会把
// 没带的字段当成缺省值，模型会被拽回原位（这就是之前 `shape-preview` 的 clobber）。
function shapePatch(extra) {
  var patch = {
    scale: Math.round(SHAPE.scale * 100) / 100,
    rotation: Math.round(SHAPE.rotation),
    offsetX: Math.round(SHAPE.ox),
    offsetY: Math.round(SHAPE.oy)
  };
  if (extra) for (var k in extra) if (Object.prototype.hasOwnProperty.call(extra, k)) patch[k] = extra[k];
  return patch;
}
function postShape(persist) {
  if (persist) consPost({ type: 'set-config', patch: shapePatch() });
  else postShapeLive();
}
function postShapeLive() {
  consPost({ type: 'shape-preview', shape: shapePatch() });
}
// 数字框 ↔ 滑条 ↔ SHAPE 三者同步的唯一入口。
// `echo === false`：正在数字框里打字，不许回写 `box.value`（会重置光标、吞掉 `-`）。
function applyShape(field, value, echo) {
  var back = echo !== false;
  if (field === 'scale') {
    var s = Number(value);
    if (!isFinite(s)) return;
    SHAPE.scale = Math.round(Math.min(8, Math.max(0.4, s)) * 100) / 100;
    $('rgScale').value = String(Math.round(SHAPE.scale * 100));
    syncRangeFill($('rgScale'));
    if (back) $('inScale').value = fmt(SHAPE.scale, 2);
  } else if (field === 'rotation') {
    var r = Number(value);
    if (!isFinite(r)) return;
    SHAPE.rotation = Math.round(Math.min(180, Math.max(-180, r)));
    $('rgRotation').value = String(SHAPE.rotation);
    syncRangeFill($('rgRotation'));
    if (back) $('inRotation').value = String(SHAPE.rotation);
  } else if (field === 'offsetX') {
    var x = Number(value);
    if (!isFinite(x)) return;
    SHAPE.ox = Math.round(Math.min(400, Math.max(-400, x)));
    $('rgOffsetX').value = String(SHAPE.ox);
    syncRangeFill($('rgOffsetX'));
    if (back) $('inOffsetX').value = String(SHAPE.ox);
  } else if (field === 'offsetY') {
    var y = Number(value);
    if (!isFinite(y)) return;
    SHAPE.oy = Math.round(Math.min(400, Math.max(-400, y)));
    $('rgOffsetY').value = String(SHAPE.oy);
    syncRangeFill($('rgOffsetY'));
    if (back) $('inOffsetY').value = String(SHAPE.oy);
  }
}
function bindShapeRange(id, field) {
  var el = $(id);
  if (!el) return;
  el.addEventListener('input', function () {
    applyShape(field, Number(el.value));
    postShapeLive();
  });
  el.addEventListener('change', function () {
    applyShape(field, Number(el.value));
    postShape(true);
  });
}
bindShapeRange('rgScale', 'scale');
bindShapeRange('rgRotation', 'rotation');
bindShapeRange('rgOffsetX', 'offsetX');
bindShapeRange('rgOffsetY', 'offsetY');

// 数字框：输入时（防抖）预览，`change`（失焦 / 回车）立刻落盘。
function bindShapeBox(id, field) {
  var el = $(id);
  if (!el) return;
  var timer = 0;
  el.addEventListener('input', function () {
    if (timer) clearTimeout(timer);
    // 中间态（`""` / `"-"` / 末尾小数点）只等，不提交、不回写，让用户把数字打完。
    if (isPartialNumber(el.value)) return;
    applyShape(field, el.value, false);
    timer = setTimeout(function () { timer = 0; postShapeLive(); }, 120);
  });
  el.addEventListener('change', function () {
    if (timer) { clearTimeout(timer); timer = 0; }
    // 中间态（例如清空后直接失焦）不要当 0 写进模型，恢复到当前生效值。
    if (isPartialNumber(el.value)) { el.value = shapeText(field); return; }
    applyShape(field, el.value);
    postShape(true);
  });
  el.addEventListener('blur', function () {
    if (isPartialNumber(el.value) || !isFinite(Number(el.value))) {
      el.value = shapeText(field);
    }
  });
}
// 数字框该显示的干净文本（`change` / `blur` 落盘后用它格式化）。
function shapeText(field) {
  if (field === 'scale') return fmt(SHAPE.scale, 2);
  if (field === 'rotation') return String(SHAPE.rotation);
  if (field === 'offsetX') return String(SHAPE.ox);
  return String(SHAPE.oy);
}
bindShapeBox('inScale', 'scale');
bindShapeBox('inRotation', 'rotation');
bindShapeBox('inOffsetX', 'offsetX');
bindShapeBox('inOffsetY', 'offsetY');

// ── 语音滑条：打字速度走 `set-config`（本插件配置），语速 / 音量走 `voice-set` ──
function bindVoiceRange(id, patchOf, kind) {
  var el = $(id);
  if (!el) return;
  el.addEventListener('input', function () { setRange(id, Number(el.value)); });
  el.addEventListener('change', function () {
    var v = Number(el.value);
    setRange(id, v);
    if (kind === 'config') consPost({ type: 'set-config', patch: patchOf(v) });
    else consPost({ type: 'voice-set', patch: patchOf(v) });
  });
}
bindVoiceRange('rgSpeechRate', function (v) { return { speechRate: v }; }, 'config');
bindVoiceRange('rgVoiceSpeed', function (v) { return { speed: v }; }, 'voice');
bindVoiceRange('rgVoiceVolume', function (v) { return { volume: v }; }, 'voice');
$('consClose').addEventListener('click', function () { consPost({ type: 'close-console' }); });
// 标题栏拖动 = 只拖控制台窗自己（v1 同语义：拖动期间不写桌宠位置）。
(function () {
  var bar = $('consTitle');
  if (!bar) return;
  var down = false;
  bar.addEventListener('mousedown', function (ev) {
    if (ev.button !== 0 || ev.target === $('consClose')) return;
    down = true;
  });
  window.addEventListener('mousemove', function (ev) {
    if (!down) return;
    if (Math.abs(ev.movementX) + Math.abs(ev.movementY) < 1) return;
    // CMD-055 Item 1：**先把 down 落回 false 再发消息**。宿主收到 `console-drag`
    // 就 `ReleaseCapture` + `WM_NCLBUTTONDOWN(HTCAPTION)`，鼠标捕获被系统接管，
    // 页面再也收不到 mouseup —— 之前 down 卡在 true，之后随便动鼠标都在拖窗口。
    down = false;
    consPost({ type: 'console-drag' });
  });
  window.addEventListener('mouseup', function () { down = false; });
  window.addEventListener('blur', function () { down = false; });
})();

// ── 调试页 ──
// 「置顶参数」卡片已按 CMD-055 Item 3 从调试页移除：参数置顶仍由配置里的
// `debugPins`（双击参数名 / 宿主侧 lunac.params.json）维护，页面不再有这条入口。

// ── 热键页：录制 ──
var recording = null; // { row, hotkey }
// 选中项 / 两步确认的临时态（CMD-035）：都是页面内状态，不落盘。
var selectedHotkey = -1;
var clearMemoryArmed = false;
var MOD_ORDER = ['Ctrl', 'Shift', 'Alt'];
function mainKeyOf(ev) {
  var code = ev.code || '';
  if (/^Key[A-Z]$/.test(code)) return code.slice(3);
  if (/^Digit[0-9]$/.test(code)) return code.slice(5);
  if (/^Numpad[0-9]$/.test(code)) return code.slice(6);
  if (/^F[0-9]{1,2}$/.test(code)) return code;
  var map = {
    Space: 'Space', Enter: 'Enter', Tab: 'Tab', Backspace: 'Backspace', Delete: 'Delete',
    Insert: 'Insert', Home: 'Home', End: 'End', PageUp: 'PageUp', PageDown: 'PageDown',
    ArrowUp: 'Up', ArrowDown: 'Down', ArrowLeft: 'Left', ArrowRight: 'Right',
    Minus: 'Minus', Equal: 'Equal', BracketLeft: 'BracketLeft', BracketRight: 'BracketRight',
    Semicolon: 'Semicolon', Quote: 'Quote', Comma: 'Comma', Period: 'Period', Slash: 'Slash',
    Backslash: 'Backslash', Backquote: 'Backquote'
  };
  return map[code] || '';
}
/// 把一次 keydown 折成 v1 的规范化按键串（`Ctrl+Shift+Numpad1`）。
/// 纯函数，宿主侧有一份同样的实现（`pet::hotkey_from_event`），两边必须一致。
function keysFromEvent(ev) {
  var main = mainKeyOf(ev);
  if (!main) return '';
  var mods = [];
  if (ev.ctrlKey) mods.push('Ctrl');
  if (ev.shiftKey) mods.push('Shift');
  if (ev.altKey) mods.push('Alt');
  mods.sort(function (a, b) { return MOD_ORDER.indexOf(a) - MOD_ORDER.indexOf(b); });
  return mods.concat([main]).join('+');
}
function renderHotkeys() {
  var list = $('hotkeyList');
  list.innerHTML = '';
  if (!CONS.hotkeys.length) {
    list.innerHTML = '<div class="cons-empty">还没有热键</div>';
    return;
  }
  CONS.hotkeys.forEach(function (hk, index) {
    var row = document.createElement('div');
    row.className = 'cons-item' + (selectedHotkey === index ? ' sel' : '');
    row.addEventListener('click', function () {
      selectedHotkey = index;
      renderHotkeys();
      syncHotkeyEditor(hk);
    });
    var name = document.createElement('span');
    name.className = 'grow';
    name.textContent = hk.name || ('热键 ' + (index + 1));
    // 动作类型（8 种）：下拉直接改这一条，改完即存（v1 的编辑手感）。
    var kind = document.createElement('div');
    kind.className = 'pet-select';
    kind.setAttribute('data-value', hk.actionType || (hk.action && hk.action.type) || 'motion');
    var kindBtn = document.createElement('button');
    kindBtn.className = 'pet-select-btn';
    kindBtn.type = 'button';
    kindBtn.textContent = HOTKEY_ACTION_LABELS[kind.getAttribute('data-value')] ||
      kind.getAttribute('data-value');
    var kindMenu = document.createElement('div');
    kindMenu.className = 'pet-select-menu';
    HOTKEY_ACTION_KEYS.forEach(function (key) {
      var opt = document.createElement('div');
      opt.className = 'pet-select-opt' + (key === kind.getAttribute('data-value') ? ' sel' : '');
      opt.textContent = HOTKEY_ACTION_LABELS[key];
      opt.addEventListener('click', function (ev) {
        ev.stopPropagation();
        hk.actionType = key;
        hk.action = hotkeyActionFor(key);
        kind.classList.remove('open');
        renderHotkeys();
        saveHotkeys();
      });
      kindMenu.appendChild(opt);
    });
    kindBtn.addEventListener('click', function (ev) {
      ev.stopPropagation();
      var open = kind.classList.contains('open');
      closePetSelects();
      if (!open) {
        kind.classList.add('open');
        placePetSelect(kind);
      }
    });
    kind.appendChild(kindBtn);
    kind.appendChild(kindMenu);
    var keys = document.createElement('button');
    keys.className = 'cons-btn keys';
    keys.type = 'button';
    keys.setAttribute('data-hk-index', String(index));
    keys.textContent = recording && recording.index === index ? '按下快捷键…' : (hk.keys || '未选用');
    keys.addEventListener('click', function (ev) {
      ev.stopPropagation();
      // 录制：按钮进入「按下快捷键…」，下一次 keydown 填进去；Esc 取消。
      recording = { index: index, row: row };
      keys.textContent = '按下快捷键…';
      row.classList.add('recording');
    });
    var toggle = document.createElement('label');
    toggle.className = 'settings-toggle';
    // CMD-060 Item 3：开关的点击**不能**冒泡到 row 的 click（那个会 renderHotkeys()，
    // 把整个 list 重铺一遍 —— `change` 还没触发，行就被换掉了，开关永远点不动）。
    // label 和内部 input 都挡：WebView 里 label 转发点击时两处都会走到。
    toggle.addEventListener('click', function (ev) { ev.stopPropagation(); });
    var cb = document.createElement('input');
    cb.type = 'checkbox';
    // 缺 `enabled` 一律显示为**关**（用户 2026-12-01）：导入进来的热键默认关闭，
    // 开关只反映盘上那条的显式 `true`。
    cb.checked = hk.enabled === true;
    cb.addEventListener('click', function (ev) { ev.stopPropagation(); });
    cb.addEventListener('change', function () {
      hk.enabled = cb.checked;
      // 用户 2026-12-01：开关只发**这一条**的补丁，不再整表回写。
      //
      // 以前这里是 `saveHotkeys()`（整表覆盖 + 宿主回推整表），任何一次旧快照
      // 落盘都会把别条刚打开的开关抹掉 —— 表现就是「打开一个、另一个掉回去」。
      // 宿主按 `id` / `keys` 找到盘上那条改 `enabled`，互不影响。
      consPost({
        type: 'hotkeys-set-enabled',
        id: hk.id || '',
        keys: hk.keys || '',
        name: hk.name || '',
        enabled: cb.checked,
        action: hk.action || null
      });
    });
    var track = document.createElement('span');
    track.className = 'track';
    var thumb = document.createElement('span');
    thumb.className = 'thumb';
    toggle.appendChild(cb);
    toggle.appendChild(track);
    toggle.appendChild(thumb);
    var del = document.createElement('button');
    del.className = 'cons-btn danger';
    del.type = 'button';
    del.textContent = '删除';
    del.addEventListener('click', function (ev) {
      ev.stopPropagation();
      CONS.hotkeys.splice(index, 1);
      recording = null;
      if (selectedHotkey >= CONS.hotkeys.length) selectedHotkey = CONS.hotkeys.length - 1;
      renderHotkeys();
      saveHotkeys();
    });
    row.appendChild(name);
    row.appendChild(kind);
    row.appendChild(keys);
    row.appendChild(toggle);
    row.appendChild(del);
    list.appendChild(row);
  });
}

/// 换动作类型时给一条**合法**的 `action`（参数是对象，页面不能留半截）。
function hotkeyActionFor(kind) {
  if (kind === 'toggleThrough') return { type: 'toggleThrough' };
  if (kind === 'console') return { type: 'console' };
  if (kind === 'chat') return { type: 'chat', text: '' };
  if (kind === 'quit') return { type: 'quit' };
  if (kind === 'chain') return { type: 'chain', index: 0, loop: false };
  if (kind === 'expression') return { type: 'expression', name: '' };
  if (kind === 'param') return { type: 'param', id: '', value: 0 };
  return { type: 'motion', group: 'Lunac', index: 0, loop: false };
}

/// 选中一条热键后，把它的类型 / 目标同步到「新增」那一排编辑器上。
function syncHotkeyEditor(hk) {
  var kind = hk.actionType || (hk.action && hk.action.type) || 'motion';
  selSet($('selHotkeyAction'), kind, HOTKEY_ACTION_LABELS[kind] || kind);
  renderHotkeyTargets(kind, hk);
  $('inHotkeyName').value = hk.name || '';
}

/// 「目标」下拉随动作类型变：动作 / 表情 / 参数 / 动作链各有自己的取值空间。
function renderHotkeyTargets(kind, entry) {
  var sel = $('selHotkeyTarget');
  if (!sel) return;
  var items = [];
  var current = '';
  if (kind === 'motion') {
    (CONS.motions || []).forEach(function (m, index) {
      items.push({ value: String(index), label: '#' + index + ' ' + m.name });
    });
    var idx = entry && entry.action && entry.action.index;
    current = idx === undefined || idx === null ? '' : String(idx);
  } else if (kind === 'expression') {
    var exprs = (CONS.coreIds && CONS.coreIds.expressions) || [];
    var seen = {};
    exprs.forEach(function (e) {
      var v = typeof e === 'string' ? e : (e && (e.name || e.id)) || '';
      if (!v || seen[v]) return;
      seen[v] = true;
      items.push({ value: v, label: v });
    });
    // CMD-060 Item 1：模型目录里**独立**的 `*.exp3.json`（`extraExpressions`）
    // 模型自己没登记，也要能在这里选中。
    (((CONS.config && CONS.config.extraExpressions) || [])).forEach(function (e) {
      var v = (typeof e === 'string' ? e : (e && e.name) || '') || '';
      if (!v || seen[v]) return;
      seen[v] = true;
      items.push({ value: v, label: v });
    });
    if (entry && entry.action && entry.action.name) current = entry.action.name;
  } else if (kind === 'param') {
    var params = (CONS.coreIds && CONS.coreIds.parameters) || [];
    params.forEach(function (p) {
      if (!p || !p.id) return;
      items.push({ value: p.id, label: p.id });
    });
    if (entry && entry.action && entry.action.id) current = entry.action.id;
  } else if (kind === 'chain') {
    (CONS.chains || []).forEach(function (c, index) {
      items.push({ value: String(index), label: c.name || ('链 ' + (index + 1)) });
    });
    var cidx = entry && entry.action && entry.action.index;
    current = cidx === undefined || cidx === null ? '' : String(cidx);
  } else {
    items.push({ value: '', label: '（这一类不需要目标）' });
  }
  if (!items.length) items.push({ value: '', label: '（没有可选项）' });
  var hit = items.filter(function (it) { return String(it.value) === String(current); })[0];
  selSet(sel, hit ? hit.value : '', hit ? hit.label : (items[0] && items[0].label) || '（无）');
  // CMD-055 Item 4：**选中目标必须回写**到当前那条热键上并落盘。
  // 旧代码这里是空回调 `function () {}` —— 用户选了动作 / 表情 / 参数，
  // 界面看着选了，实际那条热键的 `action` 一点没变，按下去还是原样。
  selOptions(sel, items, function (value) {
    // 编辑器那一排的即时值（新增热键时 `selectedHotkeyAction` 会读它）。
    selSet(sel, value, (items.filter(function (it) {
      return String(it.value) === String(value);
    })[0] || {}).label || '（无）');
    // 没有选中行 ⇒ 只是给「新增」挑目标，不动任何已存的热键。
    if (selectedHotkey < 0 || !CONS.hotkeys[selectedHotkey]) return;
    var hk = CONS.hotkeys[selectedHotkey];
    var kind = $('selHotkeyAction').getAttribute('data-value') || 'motion';
    var action = (hk.action && typeof hk.action === 'object') ? hk.action : hotkeyActionFor(kind);
    action.type = kind;
    if (kind === 'motion' || kind === 'chain') {
      action.index = Number(value) || 0;
    } else if (kind === 'expression') {
      action.name = String(value || '');
    } else if (kind === 'param') {
      action.id = String(value || '');
      if (action.value == null) action.value = 0;
    }
    hk.action = action;
    hk.actionType = kind;
    CONS.hotkeys[selectedHotkey] = hk;
    renderHotkeys();
    saveHotkeys();
    setHint('hotkeyHint', '目标已改为 ' + (((items.filter(function (it) {
      return String(it.value) === String(value);
    })[0]) || {}).label || value || '（无）'));
  });
}
// 编辑器里的「新增」按选中的类型 / 目标建一条。
function selectedHotkeyAction() {
  var kind = $('selHotkeyAction').getAttribute('data-value') || 'motion';
  var target = $('selHotkeyTarget').getAttribute('data-value') || '';
  var action = hotkeyActionFor(kind);
  if (kind === 'motion' && target !== '') action.index = Number(target) || 0;
  if (kind === 'chain' && target !== '') action.index = Number(target) || 0;
  if (kind === 'expression' && target) action.name = target;
  if (kind === 'param' && target) action.id = target;
  return action;
}
function saveHotkeys() {
  consPost({ type: 'hotkeys-save', hotkeys: CONS.hotkeys });
}
// 用户 2026-12-01：一次把开关全关掉。修复前导入的模型会在盘上留下一排亮着的开关
// （那时候导入照搬 VTS 的 `IsActive`），一条条去关太难受。
(function () {
  var btn = $('btnHotkeysAllOff');
  if (!btn) return;
  btn.addEventListener('click', function () {
    if (!CONS.hotkeys.length) { setHint('hotkeyHint', '还没有热键'); return; }
    consPost({ type: 'hotkeys-set-all', enabled: false });
  });
})();
document.addEventListener('keydown', function (ev) {
  if (!IS_CONSOLE) return;
  // CMD-076 Item 2：Esc 把**当前**热键的按键清空（显示「未选用」），立刻落盘，
  // 宿主收到 `hotkeys-save` 后会投 `WM_PET_RELOAD_HOTKEYS` 注销旧的系统热键。
  // 特别注意：这条路径**不许关控制台**（Esc 在别处是关闭，热键页里不是）。
  if (recording) {
    ev.preventDefault();
    ev.stopPropagation();
    if (ev.key === 'Escape') {
      if (recording.modal) {
        MODAL_HOTKEY.keys = '';
        recording = { modal: true };
        var recBtn = $('btnHotkeyRecord');
        if (recBtn) recBtn.textContent = '未选用';
        setHint('hotkeyModalHint', '已清除按键（未选用）；点「添加」仍会创建一条无按键热键。');
        return;
      }
      clearHotkeyKeys(recording.index, '已清除这条热键的按键（未选用），旧热键已注销');
      return;
    }
    // 只按修饰键时先等着（用户还没按主键）。
    if (ev.key === 'Control' || ev.key === 'Shift' || ev.key === 'Alt' || ev.key === 'Meta') return;
    var keys = keysFromEvent(ev);
    if (!keys) return;
    // CMD-060 Item 3：录到就**立刻落盘**（旧代码只改内存，关掉控制台就丢）。
    if (recording.modal) {
      MODAL_HOTKEY.keys = keys;
      recording = { modal: true };
      $('btnHotkeyRecord').textContent = keys;
      setHint('hotkeyModalHint', '快捷键：' + keys + '（点「添加」才会生效）');
      return;
    }
    if (!CONS.hotkeys[recording.index]) { recording = null; return; }
    CONS.hotkeys[recording.index].keys = keys;
    recording = null;
    renderHotkeys();
    saveHotkeys();
    return;
  }
  if (ev.key !== 'Escape') return;
  // 没在录制时：焦点落在某条「按键」按钮上，或列表里选中了某条 —— Esc 同样清空它。
  var page = document.querySelector('.cons-page[data-page="hotkeys"]');
  if (!page || !page.classList.contains('on')) return;
  var active = document.activeElement;
  var tag = active && active.tagName ? String(active.tagName).toLowerCase() : '';
  if (active && (tag === 'input' || tag === 'textarea' || active.isContentEditable)) return;
  var index = -1;
  if (active && active.getAttribute) {
    var attr = active.getAttribute('data-hk-index');
    if (attr !== null && attr !== '') index = Number(attr);
  }
  if (index < 0) index = selectedHotkey;
  if (index < 0 || !CONS.hotkeys[index] || !CONS.hotkeys[index].keys) return;
  ev.preventDefault();
  ev.stopPropagation();
  clearHotkeyKeys(index, '已清除按键（未选用），旧热键已注销');
});

/// 清空第 `index` 条热键的按键并落盘。宿主 `hotkeys-save` 写完会重注册，
/// 旧组合因此被 `WM_PET_RELOAD_HOTKEYS` 注销 —— 不需要、也不许关控制台。
function clearHotkeyKeys(index, note) {
  if (index < 0 || !CONS.hotkeys[index]) { recording = null; return; }
  CONS.hotkeys[index].keys = '';
  recording = null;
  renderHotkeys();
  saveHotkeys();
  setHint('hotkeyHint', note || '已清除按键（未选用）');
}
// ── 新增热键弹层（CMD-060 Item 5）：对话框里挑类型 / 目标，添加后立刻落盘 ──
var MODAL_HOTKEY = { keys: '' };

function openHotkeyModal() {
  MODAL_HOTKEY = { keys: '' };
  recording = null;
  var name = $('inHotkeyName');
  if (name) name.value = '';
  var record = $('btnHotkeyRecord');
  if (record) record.textContent = '（可选）点一下再按键';
  selSet($('selHotkeyAction'), 'motion', HOTKEY_ACTION_LABELS.motion || '动作');
  selectedHotkey = -1;
  renderHotkeyTargets('motion', null);
  setHint('hotkeyModalHint', '快捷键留空也行：之后在列表里点一下补录。');
  var box = $('hotkeyModal');
  if (box) box.classList.add('on');
}

function closeHotkeyModal() {
  if (recording && recording.modal) recording = null;
  var box = $('hotkeyModal');
  if (box) box.classList.remove('on');
}

var btnOpenModal = $('btnOpenHotkeyModal');
if (btnOpenModal) btnOpenModal.addEventListener('click', openHotkeyModal);
var btnModalClose = $('hkModalClose');
if (btnModalClose) btnModalClose.addEventListener('click', closeHotkeyModal);
var btnModalCancel = $('btnHotkeyModalCancel');
if (btnModalCancel) btnModalCancel.addEventListener('click', closeHotkeyModal);
var btnRecord = $('btnHotkeyRecord');
if (btnRecord) {
  btnRecord.addEventListener('click', function () {
    recording = { modal: true };
    btnRecord.textContent = '按下快捷键…';
  });
}
var btnModalAdd = $('btnHotkeyModalAdd');
if (btnModalAdd) {
  btnModalAdd.addEventListener('click', function () {
    var nameEl = $('inHotkeyName');
    var name = nameEl ? nameEl.value.trim() : '';
    var kind = $('selHotkeyAction').getAttribute('data-value') || 'motion';
    CONS.hotkeys.push({
      id: 'hk' + Date.now().toString(36) + CONS.hotkeys.length,
      name: name || ('热键 ' + (CONS.hotkeys.length + 1)),
      keys: MODAL_HOTKEY.keys || '',
      actionType: kind,
      action: selectedHotkeyAction(),
      // 新建的条目也默认关（与导入同口径）：开关由用户在列表里自己打开。
      enabled: false
    });
    closeHotkeyModal();
    selectedHotkey = CONS.hotkeys.length - 1;
    renderHotkeys();
    saveHotkeys();
    setHint('hotkeyHint', '已加一条热键（列表里点快捷键可以补录 / 改）。');
  });
}
