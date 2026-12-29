// ── 动作链编辑器（CMD-061 Item 2：列表页只剩图标，编辑收进 `#chainEditModal`）──
// 草稿态：与上一次的 `CONS.chains` 解耦，保存才写回并落盘。
var CHAIN_DRAFT = null;
var CHAIN_DRAFT_AT = -1;
var CHAIN_STEP_PICK = '';

function openChainEdit(index) {
  var chain = CONS.chains[index];
  if (!chain) return;
  CHAIN_DRAFT_AT = index;
  CHAIN_DRAFT = {
    name: String(chain.name || ('动作链 ' + (index + 1))),
    loop: !!chain.loop,
    steps: JSON.parse(JSON.stringify(chain.steps || []))
  };
  CHAIN_STEP_PICK = '';
  $('hmChainEditTitle').textContent = '动作链编辑器 — ' + CHAIN_DRAFT.name;
  $('inChainRename').value = CHAIN_DRAFT.name;
  $('ckChainEditLoop').checked = CHAIN_DRAFT.loop;
  $('inChainDelay').value = '1200';
  fillPetSelect('selChainStepMotion', (CONS.motions || []).map(function (m) { return m.name; }),
    function (name) { return name; }, function (name) { CHAIN_STEP_PICK = name; });
  $('selChainStepMotion').setAttribute('data-value', '');
  $('selChainStepMotion').querySelector('.pet-select-btn').textContent = '（选动作）';
  renderChainSteps();
  openModal('chainEditModal');
}

$('btnOpenChainCreate').addEventListener('click', function () {
  var name = '动作链 ' + (CONS.chains.length + 1);
  CONS.chains.push({ name: name, loop: false, steps: [] });
  saveChains();
  renderChains();
  openChainEdit(CONS.chains.length - 1);
});

function renderChainSteps() {
  var box = $('chainSteps');
  if (!box) return;
  box.innerHTML = '';
  var steps = (CHAIN_DRAFT && CHAIN_DRAFT.steps) || [];
  if (!steps.length) {
    box.innerHTML = '<div class="cons-empty">这条链还没有步骤：选个动作，点「+ 添加动作步骤」</div>';
    return;
  }
  steps.forEach(function (step, index) {
    var row = document.createElement('div');
    row.className = 'cons-item';
    var label = document.createElement('span');
    label.className = 'grow';
    var named = String(step.motion || '');
    var motion = named ? findMotionByName(named) : (CONS.motions[Number(step.index)] || null);
    var shown = (motion && motion.name) || named || ('动作 ' + (Number(step.index) || 0));
    label.textContent = '#' + (index + 1) + '  ' + shown;
    var delay = Number(step.delayMs) || 1200;
    label.title = '停留 ' + delay + 'ms';
    var sub = document.createElement('span');
    sub.className = 'sub';
    sub.textContent = delay + 'ms';
    var actions = document.createElement('div');
    actions.className = 'row-actions';
    var up = iconBtn(ICON_UP, '上移');
    var down = iconBtn(ICON_DOWN, '下移');
    var del = iconBtn(ICON_STOP, '移除这一步', 'danger');
    up.addEventListener('click', function () { moveChainStep(index, -1); });
    down.addEventListener('click', function () { moveChainStep(index, 1); });
    del.addEventListener('click', function () {
      CHAIN_DRAFT.steps.splice(index, 1);
      renderChainSteps();
    });
    actions.appendChild(up);
    actions.appendChild(down);
    actions.appendChild(del);
    row.appendChild(label);
    row.appendChild(sub);
    row.appendChild(actions);
    box.appendChild(row);
  });
}

function moveChainStep(index, delta) {
  if (!CHAIN_DRAFT) return;
  var to = index + delta;
  if (to < 0 || to >= CHAIN_DRAFT.steps.length) return;
  var moved = CHAIN_DRAFT.steps.splice(index, 1)[0];
  CHAIN_DRAFT.steps.splice(to, 0, moved);
  renderChainSteps();
}

function saveChains() {
  consPost({ type: 'chains-save', chains: CONS.chains });
}
$('btnChainAddStep').addEventListener('click', function () {
  if (!CHAIN_DRAFT) return;
  var named = CHAIN_STEP_PICK || '';
  var motion = findMotionByName(named);
  if (!motion) { $('chainHint').textContent = '先在下拉里选一个动作'; return; }
  var index = CONS.motions.indexOf(motion);
  CHAIN_DRAFT.steps.push({
    // 名字 + 下标都写：名字抗重排（动作插队后下标会变），下标留给老引擎兜底。
    motion: motion.name,
    group: 'Lunac',
    index: index,
    delayMs: Math.max(80, Number($('inChainDelay').value) || 1200)
  });
  renderChainSteps();
});
// 动作链编辑器：保存 / 取消 / 删除 / 试播。
$('btnChainEditSave').addEventListener('click', function () {
  var index = CHAIN_DRAFT_AT;
  var chain = (index >= 0 && CONS.chains[index]) || null;
  if (!chain || !CHAIN_DRAFT) { closeModal('chainEditModal'); return; }
  var name = ($('inChainRename').value || '').trim() || chain.name;
  chain.name = name;
  chain.loop = !!$('ckChainEditLoop').checked;
  chain.steps = CHAIN_DRAFT.steps || [];
  saveChains();
  renderChains();
  closeModal('chainEditModal');
  $('chainHint').textContent = '已保存「' + name + '」（' + chain.steps.length + ' 步）';
});
$('btnChainEditCancel').addEventListener('click', function () {
  CHAIN_DRAFT = null;
  closeModal('chainEditModal');
});
$('hmChainEditClose').addEventListener('click', function () {
  CHAIN_DRAFT = null;
  closeModal('chainEditModal');
});
$('btnChainEditDelete').addEventListener('click', function () {
  var index = CHAIN_DRAFT_AT;
  if (index < 0 || !CONS.chains[index]) { closeModal('chainEditModal'); return; }
  CONS.chains.splice(index, 1);
  selectedChain = -1;
  saveChains();
  renderChains();
  closeModal('chainEditModal');
  $('chainHint').textContent = '已删除这条动作链';
});
// 试播：草稿也播（不必先存盘）——走的是显示窗里那条 `chains-play-steps`。
$('btnChainPreview').addEventListener('click', function () {
  if (!CHAIN_DRAFT) return;
  consPost({
    type: 'chains-play-steps',
    steps: CHAIN_DRAFT.steps || [],
    loop: !!$('ckChainEditLoop').checked
  });
});
$('btnChainPreviewStop').addEventListener('click', function () { consPost({ type: 'chains-stop' }); });

// ── 语音页：完整控制（CMD-035 Item 4）──
function voicePatch() {
  return {
    enabled: $('ckVoice').checked,
    engine: $('selVoiceEngine').dataset.value || 'gpt_sovits',
    serverUrl: $('inVoiceServer').value.trim(),
    referenceAudio: $('inVoiceRefAudio').value.trim(),
    referenceText: $('inVoiceRefText').value.trim(),
    sampleSteps: Number($('inVoiceSteps').value) || 4,
    textLang: $('inVoiceLang').value.trim() || 'all_zh',
    device: $('inVoiceDevice').value.trim(),
    autoStart: $('ckVoiceAutoStart').checked,
    speed: Number($('rgVoiceSpeed').value) || 1,
    volume: Number($('rgVoiceVolume').value) || 1
  };
}
$('btnVoiceSave').addEventListener('click', function () {
  consPost({ type: 'voice-set', patch: voicePatch() });
  $('voiceHint').textContent = '已保存语音设置。';
});
$('btnVoiceStart').addEventListener('click', function () {
  consPost({ type: 'voice-start' });
  $('voiceHint').textContent = '正在拉起 GPT-SoVITS 服务…';
});
$('btnVoiceStop').addEventListener('click', function () {
  consPost({ type: 'voice-stop' });
  $('voiceHint').textContent = '已请求停止服务。';
});
$('btnPickVoiceAudio').addEventListener('click', function () {
  consPost({ type: 'voice-pick-audio' });
});

// ── GPT-SoVITS 运行包：状态徽标 / 一键下载 / 手动链接（CMD-060 Item 7）──
/// 下载进度条：`state` 就是 `plugin_market::InstallState`（camelCase）。
function renderVoiceDownload(state) {
  var bar = $('voiceDownloadBar');
  var hint = $('voiceDownloadHint');
  var cancel = $('btnVoiceDownloadCancel');
  var start = $('btnVoiceDownload');
  var active = !!(state && state.active);
  if (bar) {
    var total = Number(state && state.total) || 0;
    var done = Number(state && state.downloaded) || 0;
    bar.classList.toggle('on', active);
    var span = bar.querySelector('span');
    if (span) span.style.width = total > 0 ? Math.min(100, Math.round(done * 100 / total)) + '%' : '0%';
  }
  if (cancel) cancel.style.display = active ? '' : 'none';
  if (start) start.disabled = active;
  if (hint && state) {
    if (active) {
      var pct = Number(state.total) > 0
        ? Math.round(Number(state.downloaded) * 100 / Number(state.total)) + '%'
        : '…';
      hint.textContent = (state.phase === 'deps' ? '下载依赖 ' + (state.index || 1) + '/' + (state.count || 1)
        : '下载中') + '：' + pct + (state.paused ? '（已暂停）' : '');
    }
  }
}
/// 运行包体检结果 → 徽标（`assetsReady` 决定能不能朗读）。
function renderVoiceAssets(status) {
  if (!status) return;
  var badge = $('voiceModelState');
  var dir = $('voiceModelDir');
  var ready = status.assetsReady === true;
  if (badge) {
    badge.textContent = ready ? '已就绪' : '缺少运行包 / 模型';
    badge.classList.toggle('ok', ready);
    badge.classList.toggle('miss', !ready);
  }
  if (dir) dir.textContent = String(status.assetDir || '');
}
if ($('btnVoiceDownload')) {
  $('btnVoiceDownload').addEventListener('click', function () {
    consPost({ type: 'voice-download' });
    setHint('voiceDownloadHint', '已开始下载；关掉控制台不会中断。');
    renderVoiceDownload({ active: true, phase: 'deps', index: 1, count: 1, downloaded: 0, total: 0 });
  });
}
if ($('btnVoiceDownloadCancel')) {
  $('btnVoiceDownloadCancel').addEventListener('click', function () {
    consPost({ type: 'voice-download-cancel' });
    setHint('voiceDownloadHint', '已请求取消；半截文件保留，下次可以续传。');
  });
}
// 手动下载入口：只发 https 链接给宿主（`voice-open-url` 会再校验一次）。
if ($('btnVoiceGithub')) {
  $('btnVoiceGithub').addEventListener('click', function () {
    consPost({ type: 'voice-open-url', url: 'https://github.com/RVC-Boss/GPT-SoVITS' });
  });
}
if ($('btnVoiceHf')) {
  $('btnVoiceHf').addEventListener('click', function () {
    consPost({ type: 'voice-open-url', url: 'https://huggingface.co/lj1995/GPT-SoVITS' });
  });
}
// 滑条实时回填 + 落盘（打字速度走配置，语速 / 音量走语音设置）。
$('rgSpeechRate').addEventListener('input', function () {
  $('rgSpeechRateVal').textContent = $('rgSpeechRate').value;
});
$('rgSpeechRate').addEventListener('change', function () {
  consPost({ type: 'speech-rate', value: Number($('rgSpeechRate').value) || 2 });
});
['rgVoiceSpeed', 'rgVoiceVolume'].forEach(function (id) {
  var el = $(id);
  if (!el) return;
  el.addEventListener('input', function () {
    var val = $(id + 'Val');
    if (val) val.textContent = Number(el.value).toFixed(id === 'rgVoiceVolume' ? 2 : 1);
  });
  el.addEventListener('change', function () {
    var patch = {};
    patch[id === 'rgVoiceSpeed' ? 'speed' : 'volume'] = Number(el.value);
    consPost({ type: 'voice-set', patch: patch });
  });
});

// ── 人格页：成长建议两步走 + 重启 AI（CMD-035 Item 4）──
var growthArmed = false;
$('btnGrowthSuggest').addEventListener('click', function () {
  growthArmed = false;
  $('btnGrowthAccept').textContent = '接受并入人格';
  $('growthHint').textContent = '正在生成建议…';
  consPost({ type: 'growth-suggest', topic: ($('inGrowthTopic').value || '').trim() });
});
$('btnGrowthAccept').addEventListener('click', function () {
  var text = ($('tAreaGrowth').value || '').trim();
  if (!text) { $('growthHint').textContent = '还没有建议内容'; return; }
  // 两步确认：第一次点击只提示，第二次才真写人格文件。
  if (!growthArmed) {
    growthArmed = true;
    $('btnGrowthAccept').textContent = '确认并入？';
    $('growthHint').textContent = '会把上面这段并进 pet-persona.md（可撤销 = 改回原样）。';
    setTimeout(function () {
      if (!growthArmed) return;
      growthArmed = false;
      $('btnGrowthAccept').textContent = '接受并入人格';
      $('growthHint').textContent = '';
    }, 10000);
    return;
  }
  growthArmed = false;
  $('btnGrowthAccept').textContent = '接受并入人格';
  consPost({ type: 'persona-merge', suggestion: text });
});
$('btnGrowthDiscard').addEventListener('click', function () {
  growthArmed = false;
  $('tAreaGrowth').value = '';
  $('btnGrowthAccept').textContent = '接受并入人格';
  $('growthHint').textContent = '已丢弃这条建议，人格文件没有改动。';
});
$('btnRestartAi').addEventListener('click', function () {
  consPost({ type: 'restart-ai' });
  $('personaHint').textContent = '正在重启 AI…';
});

// ── 宿主 → 控制台 ──
function consoleOn(m) {
  if (m.type === 'apply') {
    CONS.config = m.config || {};
    var c = CONS.config;
    // 滑条 / 数字框统一由 `fillShapeControls` 回填，避免两处各写一套。
    fillShapeControls(c);
    if (c.model) {
      setHint('importHint', c.model + '   缩放 ' + fmt(Number(c.scale) || 1, 2) +
        '   旋转 ' + Math.round(Number(c.rotation) || 0) + '°');
    } else if (c.image) {
      setHint('importHint', '图片形象：' + c.image);
    } else {
      setHint('importHint', '还没有形象：点「导入」选一个模型文件夹');
    }
    var p = (c.proactive && typeof c.proactive === 'object') ? c.proactive : {};
    $('ckProactive').checked = !!p.enabled;
    // CMD-062 Item 2：模型文件夹路径要回填。之前重开控制台这个框总是空的，用户
    // 以为「配置丢了」。正在编辑这个框时不覆盖（否则会打断用户打字）。
    var folderBox = $('inFolder');
    if (folderBox && document.activeElement !== folderBox) {
      var modelText = String(c.model || '').trim();
      if (modelText) {
        folderBox.value = modelText.replace(/[\\/][^\\/]+$/, '');
      } else if (c.image) {
        folderBox.value = String(c.image).replace(/[\\/][^\\/]+$/, '');
      }
    }
    // 打字速度（`speechRate` 落在配置的 `extra` 里，v1 同名字段）。
    if (c.speechRate != null) setRange('rgSpeechRate', Number(c.speechRate));
    return;
  }
  if (m.type === 'shape-reset') {
    fillShapeControls(m);
    return;
  }
  // 显示窗的「更换形象」把用户送到这里：滚到模型输入框、选中内容、抢焦点。
  // 不抢焦点用户就得自己再点一次输入框 ——「打开并聚焦」才是这个入口的语义。
  if (m.type === 'focus-model') {
    var folder = $('inFolder');
    if (!folder) return;
    try { folder.scrollIntoView({ block: 'center' }); } catch (e) {}
    try { folder.focus(); folder.select(); } catch (e) {}
    folder.classList.add('pulse');
    setTimeout(function () { folder.classList.remove('pulse'); }, 900);
    return;
  }
  if (m.type === 'model-meta') {
    renderModelMeta(m.meta);
    return;
  }
  if (m.type === 'console-state' || m.type === 'console-init') {
    // 宿主一次性推的整包：拆成页面内部认的那几种 type 各走一遍。
    consoleOn({ type: 'apply', config: m.config || {} });
    consoleOn({ type: 'motions', files: m.motions || [] });
    consoleOn({ type: 'chains', chains: m.chains || [] });
    // CMD-061：动作参数链 + 调试参数别名（同一包里推过来）。
    CONS.motionChains = m.motionChains || { motions: {}, updatedAt: 0 };
    CONS.paramAliases = m.paramAliases || { aliases: {}, updatedAt: 0 };
    // CMD-061：控制台也要有动作 / 动作链的清单（它自己播不了，但「播放」消息是按
    // 下标发的，得先在本地把清单铺好）。之前 `console-state` 里没有这两份。
    if (Array.isArray(m.motionList) && !(m.motions || []).length) CONS.motions = m.motionList;
    consoleOn({ type: 'hotkeys', hotkeys: m.hotkeys || [] });
    consoleOn({ type: 'voice', status: m.voice || {} });
    consoleOn({ type: 'persona', text: m.persona || '', maxChars: m.personaMaxChars || 8000,
      presets: m.personaPresets || [], activePetId: m.activePetPersonaId || '' });
    var mem = m.memory;
    var entries = (mem && (mem.entries || mem.memories)) || [];
    consoleOn({ type: 'memory', entries: Array.isArray(entries) ? entries : [] });
    // 主动反应 / 配额 / 参数置顶 / 常驻循环 都在同一包里（CMD-035）。
    if (m.proactive) renderProactive(m.proactive);
    if (m.params) CONS.params = m.params;
    if (m.idleMotions) CONS.idleMotions = m.idleMotions;
    if (m.hotkeyStates) CONS.hotkeyStates = m.hotkeyStates;
    return;
  }
  if (m.type === 'proactive') { renderProactive(m.proactive || m); return; }
  if (m.type === 'pin-param') {
    // 置顶参数立即生效（CMD-035）：显示窗已经按 `applyPins` 铺过了，这里只留最新值。
    if (Array.isArray(m.params)) CONS.params = m.params;
    setHint('paramHint', m.ok === false
      ? String(m.error || '置顶失败')
      : ('已置顶 ' + (m.param || '') + ' = ' + (m.value == null ? 0 : m.value)));
    return;
  }
  if (m.type === 'params-saved') {
    if (Array.isArray(m.params)) CONS.params = m.params;
    return;
  }
  if (m.type === 'idle-motions') {
    CONS.idleMotions = m.idleMotions || [];
    renderMotions();
    return;
  }
  // CMD-061：宿主回执（保存动过盘的那两份旁挂文件）。
  if (m.type === 'motion-chains') {
    CONS.motionChains = m.motionChains || CONS.motionChains;
    if (m.saved === false) setHint('motionHint', '参数链没写进模型目录（模型可能没加载）');
    renderMotions();
    return;
  }
  if (m.type === 'param-aliases') {
    CONS.paramAliases = m.paramAliases || CONS.paramAliases;
    if (m.saved === false) setHint('paramHint', '别名没写进模型目录（模型可能没加载）');
    else if (lastModelMeta) renderModelMeta(lastModelMeta);
    return;
  }
  if (m.type === 'motion-created') {
    var created = m.result || {};
    $('motionHint').textContent = created.ok
      ? ('已新建动作（' + (created.curves || 0) + ' 条曲线，跳过物理参数 ' +
        (created.skipped || 0) + ' 个）')
      : ('新建失败：' + (created.error || '未知原因'));
    return;
  }
  if (m.type === 'motion-renamed') {
    var renamed = m.result || {};
    $('motionHint').textContent = renamed.ok ? '已重命名' : ('重命名失败：' + (renamed.error || ''));
    return;
  }
  if (m.type === 'debug-files') {
    CONS.files = m.files || {};
    var extra = [];
    ((CONS.files.expression || []).length || 0) && extra.push('表情 ' + CONS.files.expression.length);
    ((CONS.files.physics || []).length || 0) && extra.push('物理 ' + CONS.files.physics.length);
    $('paramHint').textContent = extra.length
      ? ('模型旁挂文件：' + extra.join('，'))
      : '模型旁挂文件：没有 exp3 / cdi3';
    return;
  }
  if (m.type === 'growth-suggest') {
    // 第 1 步：把待处理的建议填进文本框（**不落盘**）。用户看完再点「接受并入人格」。
    if (typeof m.suggestion === 'string' && m.suggestion.trim()) {
      $('tAreaGrowth').value = m.suggestion;
    }
    $('growthHint').textContent = m.hint || '建议已就绪：看过没问题再点「接受并入人格」。';
    return;
  }
  if (m.type === 'ai-restarted') {
    $('personaHint').textContent = m.ok ? 'AI 已重启' : ('重启失败：' + (m.error || ''));
    return;
  }
  if (m.type === 'hotkey-states') {
    if (m.states) CONS.hotkeyStates = m.states;
    return;
  }
  if (m.type === 'motion-progress') {
    renderMotionProgress(m.progress || m);
    return;
  }
  if (m.type === 'picked-dir') {
    $('inFolder').value = m.dir || '';
    return;
  }
  if (m.type === 'motions') {
    CONS.motions = m.files || [];
    if (selectedMotion >= CONS.motions.length) selectedMotion = -1;
    renderMotions();
    return;
  }
  if (m.type === 'chains') {
    CONS.chains = m.chains || [];
    if (selectedChain >= CONS.chains.length) selectedChain = -1;
    renderChains();
    return;
  }
  if (m.type === 'hotkeys') {
    // 只有真的带了表才替换本地表：`hotkeys-set-enabled` 失败时的回执没有 `hotkeys`，
    // 无脑 `= m.hotkeys || []` 会把列表清空。
    if (Array.isArray(m.hotkeys)) CONS.hotkeys = m.hotkeys;
    if (m.error) setHint('hotkeyHint', '热键没存上：' + String(m.error));
    renderHotkeys();
    return;
  }
  if (m.type === 'voice') {
    var st = m.status || {};
    var picked = m.picked || {};
    CONS.voice = st;
    $('ckVoice').checked = !!st.enabled;
    // 三条滑条跟着宿主状态回填（速度 / 音量是 voice 的，打字速度是本插件配置）。
    if (st.speed != null) setRange('rgVoiceSpeed', Number(st.speed));
    if (st.volume != null) setRange('rgVoiceVolume', Number(st.volume));
    // 引擎 / 服务地址 / 参考音频 / 参考文本 / 步数 / 语言 / 设备 / 自动拉起（CMD-035）。
    // 只有一个引擎（CMD-052A 之后旧引擎整条下线），标签恒定 ——
    // 留一条判断旧引擎名的分支只会显示一句永远不可能成真的文案。
    if (st.engine) selSet($('selVoiceEngine'), st.engine, 'GPT-SoVITS');
    if (st.serverUrl != null) $('inVoiceServer').value = st.serverUrl;
    if (st.referenceAudio != null) $('inVoiceRefAudio').value = st.referenceAudio;
    if (st.referenceText != null) $('inVoiceRefText').value = st.referenceText;
    if (st.sampleSteps != null) $('inVoiceSteps').value = st.sampleSteps;
    if (st.textLang != null) $('inVoiceLang').value = st.textLang;
    if (st.device != null) $('inVoiceDevice').value = st.device;
    if (st.autoStart != null) $('ckVoiceAutoStart').checked = !!st.autoStart;
    if (picked.ok && picked.path) {
      $('inVoiceRefAudio').value = picked.path;
      $('voiceHint').textContent = '已选参考音频，记得点「保存语音设置」。';
      return;
    }
    var started = m.started || null;
    var stopped = m.stopped || null;
    if (started) {
      $('voiceHint').textContent = started.ok
        ? '服务已拉起：' + (st.serverUrl || '')
        : ('拉起失败：' + (started.error || '未知原因'));
      return;
    }
    if (stopped) {
      $('voiceHint').textContent = stopped.ok ? '服务已停止。' : ('停止失败：' + (stopped.error || ''));
      return;
    }
    $('voiceHint').textContent = m.hint || st.reasonText || st.reason || '语音已就绪';
    // 每条 `voice` 都顺手刷新运行包徽标（状态来自 `pet_voice::status_json`）。
    renderVoiceAssets(st);
    return;
  }
  if (m.type === 'voice-download-progress') {
    renderVoiceDownload(m.state || {});
    return;
  }
  if (m.type === 'voice-download-done') {
    renderVoiceDownload({ active: false });
    if ($('btnVoiceDownload')) $('btnVoiceDownload').disabled = false;
    var dlHint = $('voiceDownloadHint');
    if (dlHint) {
      dlHint.textContent = m.ok
        ? '下载完成：可以点「启动服务」了。'
        : ('下载失败：' + String(m.error || '未知原因'));
    }
    return;
  }
  if (m.type === 'voice-download-cancelled') {
    renderVoiceDownload({ active: false });
    if ($('btnVoiceDownload')) $('btnVoiceDownload').disabled = false;
    setHint('voiceDownloadHint', '已取消。');
    return;
  }
  if (m.type === 'voice-open-url-done') {
    if (!m.ok) setHint('voiceDownloadHint', String(m.error || '打不开链接'));
    return;
  }
  if (m.type === 'persona') {
    if (m.maxChars) CONS.personaMaxChars = Number(m.maxChars) || 8000;
    renderPersonaPresets(m);
    $('tAreaPersona').value = m.text || '';
    personaCountText();
    return;
  }
  if (m.type === 'memory') {
    var list = $('memoryList');
    list.innerHTML = '';
    var entries = m.entries || [];
    if (!entries.length) {
      list.innerHTML = '<div class="cons-empty">还没有记忆</div>';
      return;
    }
    entries.forEach(function (entry) {
      var row = document.createElement('div');
      row.className = 'cons-item';
      var text = document.createElement('span');
      text.className = 'grow';
      text.textContent = entry;
      var del = document.createElement('button');
      del.className = 'cons-btn danger';
      del.type = 'button';
      del.textContent = '删除';
      del.addEventListener('click', function () {
        consPost({ type: 'memory-delete', kind: 'memory', text: entry });
      });
      row.appendChild(text);
      row.appendChild(del);
      list.appendChild(row);
    });
    return;
  }
  if (m.type === 'coreIds') {
    // CMD-055 Item 4：把显示窗报上来的参数 / 表情 / 动作清单缓存下来，
    // 热键「目标」下拉与动作目标下拉立刻据此重建（之前没人填这个缓存，
    // 表情 / 参数类热键的目标下拉永远是空的）。
    var ids = m.ids || {};
    CONS.coreIds = {
      parameters: ids.parameters || [],
      expressions: ids.expressions || [],
      motions: ids.motions || []
    };
    renderHotkeyTargets($('selHotkeyAction').getAttribute('data-value') || 'motion', null);
    return;
  }
  if (m.type === 'motion-created' || m.type === 'motion-renamed' || m.type === 'motion-deleted') {
    // 动作清单变了：下一次 `apply` 要重挂模型（宿主那边也会带 `reloadModel`，双保险）。
    reloadPending = true;
    if (m.result && m.result.ok === false && m.result.error) {
      setHint('motionHint', '操作失败：' + m.result.error);
    }
    return;
  }
  if (m.type === 'motions') {
    // 恢复默认动作的回执：清单变了，同样要重挂。
    if (m.files && m.files.restored) reloadPending = true;
    return;
  }
  if (m.type === 'say' || m.type === 'say-delta' || m.type === 'say-done' || m.type === 'say-error'
      || m.type === 'say-media') {
    bubbleOn(m);
    return;
  }
  if (m.type === 'error') { setHint('importHint', String(m.message || '出错')); return; }
  if (m.type === 'imported') {
    setHint('importHint', m.ok ? ('已导入：' + m.model) : ('导入失败：' + (m.error || '')));
    // CMD-060 Item 1：导入时文件夹里自带的 VTS 热键表已经落盘（`imported.hotkeys`
    // 是条数）。顺手把热键页的列表补齐，不必等下一次 `hotkeys` 消息。
    if (m.ok && m.hotkeys != null) {
      consPost({ type: 'hotkeys-load' });
      setHint('hotkeyHint', Number(m.hotkeys) > 0
        ? ('已从文件夹的 .vtube.json 自动导入 ' + m.hotkeys + ' 条热键')
        : '这个文件夹里没有 .vtube.json，热键表是空的');
    }
    return;
  }
  // 应用内选择器的目录列表：交给 picker 自己渲染。
  if (pkOn(m)) return;
}

// ── 应用内目录选择器（#picker）：替代原生选目录框 ──
var PK = { open: false, path: '', parent: '', quick: [], drives: [], dirs: [], models: [],
  error: '', active: '', activeDir: false, history: [], forward: [] };

function pkEsc(text) {
  return String(text == null ? '' : text)
    .replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');
}

function pkOpen(startPath) {
  PK.open = true;
  PK.active = '';
  PK.activeDir = false;
  PK.history = [];
  PK.forward = [];
  $('pkSearch').value = '';
  $('picker').classList.add('on');
  consPost({ type: 'list-dir', path: startPath || '' });
}

function pkClose() {
  PK.open = false;
  $('picker').classList.remove('on');
}

function pkAsk(path) { consPost({ type: 'list-dir', path: path || '' }); }

// 跳转并记历史（与资源管理器一致：新跳转截断前进栈）。
function pkGoTo(path) {
  var next = String(path || '');
  if (next && next !== PK.path) {
    if (PK.path) PK.history.push(PK.path);
    PK.forward = [];
  }
  pkAsk(next);
}

function pkBack() {
  if (!PK.history.length) return;
  var prev = PK.history.pop();
  if (PK.path) PK.forward.push(PK.path);
  pkAsk(prev);
}

function pkForward() {
  if (!PK.forward.length) return;
  var next = PK.forward.pop();
  if (PK.path) PK.history.push(PK.path);
  pkAsk(next);
}

function pkRowHtml(label, sub, badge) {
  return '<div class="nm">' + pkEsc(label) + '</div>' +
    (sub ? '<span class="sub">' + pkEsc(sub) + '</span>' : '') +
    (badge ? '<span class="badge">' + pkEsc(badge) + '</span>' : '');
}

function pkRender() {
  // 左栏：快速访问 + 盘符。
  var side = '';
  var quick = PK.quick || [];
  if (quick.length) {
    side += '<h5>快速访问</h5>';
    quick.forEach(function (item) {
      var on = item.path === PK.path ? ' on' : '';
      side += '<div class="pk-side-row' + on + '" data-quick="' + pkEsc(item.path) + '">' +
        pkEsc(item.label) + '</div>';
    });
  }
  if (PK.drives && PK.drives.length) {
    side += '<h5>此电脑</h5>';
    PK.drives.forEach(function (root) {
      var on = root === PK.path ? ' on' : '';
      side += '<div class="pk-side-row' + on + '" data-quick="' + pkEsc(root) + '">' +
        pkEsc(root) + '</div>';
    });
  }
  $('pkSide').innerHTML = side;
  Array.prototype.forEach.call($('pkSide').querySelectorAll('[data-quick]'), function (row) {
    row.addEventListener('click', function () { pkGoTo(row.getAttribute('data-quick')); });
  });

  // 中栏：子文件夹（按筛选词过滤）。
  var query = $('pkSearch').value.trim().toLowerCase();
  var dirs = (PK.dirs || []).filter(function (item) {
    return !query || String(item.name).toLowerCase().indexOf(query) >= 0;
  });
  var list = '';
  if (PK.error) {
    list += '<div class="pk-empty">' + pkEsc(PK.error) + '</div>';
  } else if (!dirs.length) {
    list += '<div class="pk-empty">' +
      (query ? '没有匹配的文件夹' : '没有子文件夹') + '</div>';
  } else {
    dirs.forEach(function (item) {
      var on = item.path === PK.active ? ' on' : '';
      var sub = item.itemCount ? (item.itemCount + ' 项') : '';
      list += '<div class="pk-row' + on + '" data-dir="' + pkEsc(item.path) + '">' +
        pkRowHtml(item.name, sub, item.hasModel ? '模型' : '') + '</div>';
    });
  }
  (PK.models || []).forEach(function (name) {
    list += '<div class="pk-row" data-model="' + pkEsc(name) + '">' +
      pkRowHtml(name, '', '模型') + '</div>';
  });
  $('pkList').innerHTML = list;

  function highlight(row, path, isDir, label) {
    PK.active = path;
    PK.activeDir = isDir;
    Array.prototype.forEach.call($('pkList').querySelectorAll('.pk-row'), function (other) {
      other.classList.remove('on');
    });
    row.classList.add('on');
    var count = 0;
    var hasModel = false;
    if (isDir) {
      (PK.dirs || []).forEach(function (item) {
        if (item.path === path) { count = item.itemCount || 0; hasModel = !!item.hasModel; }
      });
    }
    $('pkPreview').innerHTML = '<h6>' + pkEsc(label) + '</h6>' +
      '<div class="pv-line">' + (isDir ? ('文件夹 · ' + count + ' 项') : '模型文件') + '</div>' +
      '<div class="pv-line">' + pkEsc(path) + '</div>' +
      (hasModel || !isDir ? '<div class="pv-badge">.model3.json</div>' : '');
    pkUpdateFoot();
  }
  Array.prototype.forEach.call($('pkList').querySelectorAll('[data-dir]'), function (row) {
    row.addEventListener('click', function () {
      highlight(row, row.getAttribute('data-dir'), true,
        row.querySelector('.nm').textContent);
    });
    row.addEventListener('dblclick', function () {
      pkGoTo(row.getAttribute('data-dir'));
    });
  });
  Array.prototype.forEach.call($('pkList').querySelectorAll('[data-model]'), function (row) {
    row.addEventListener('click', function () {
      // 模型文件本身选不了（只能选文件夹），高亮它所在的当前目录。
      highlight(row, PK.path, false, row.querySelector('.nm').textContent);
    });
  });

  $('pkPath').value = PK.path || '';
  pkUpdateFoot();
}

// 底部：待选目录 = 高亮的子文件夹优先，否则当前目录（与 Flutter 侧同口径）。
function pkTargetDir() {
  return (PK.active && PK.activeDir) ? PK.active : PK.path;
}

function pkUpdateFoot() {
  var target = pkTargetDir();
  $('pkTarget').textContent = '将选择：' + (target || '（无）');
  $('pkBack').disabled = !PK.history.length;
  $('pkFwd').disabled = !PK.forward.length;
  $('pkChoose').disabled = !target;
}

function pkOn(m) {
  if (m.type !== 'dir-list') return false;
  if (!PK.open) return true;
  PK.path = String(m.path || '');
  PK.parent = String(m.parent || '');
  PK.quick = Array.isArray(m.quick) ? m.quick : [];
  PK.drives = Array.isArray(m.drives) ? m.drives : [];
  PK.dirs = Array.isArray(m.dirs) ? m.dirs : [];
  PK.models = Array.isArray(m.models) ? m.models : [];
  PK.error = String(m.error || '');
  PK.active = '';
  PK.activeDir = false;
  $('pkPreview').innerHTML = '<div class="pv-line">选择一个文件夹以预览</div>';
  pkRender();
  return true;
}

// 上下键移动高亮：移动后预览跟着走，到边界夹住不回绕。
function pkMove(delta) {
  var rows = $('pkList').querySelectorAll('[data-dir]');
  if (!rows.length) return;
  var index = -1;
  for (var i = 0; i < rows.length; i++) {
    if (rows[i].classList.contains('on')) { index = i; break; }
  }
  var next = index < 0
    ? (delta > 0 ? 0 : rows.length - 1)
    : Math.max(0, Math.min(rows.length - 1, index + delta));
  rows[next].click();
  rows[next].scrollIntoView({ block: 'nearest' });
}

$('pkClose').addEventListener('click', pkClose);
$('pkCancel').addEventListener('click', pkClose);
$('pkBack').addEventListener('click', pkBack);
$('pkFwd').addEventListener('click', pkForward);
$('pkRefresh').addEventListener('click', function () { pkAsk(PK.path); });
$('pkGo').addEventListener('click', function () { pkGoTo($('pkPath').value.trim()); });
$('pkPath').addEventListener('keydown', function (ev) {
  if (ev.key === 'Enter') { ev.preventDefault(); pkGoTo($('pkPath').value.trim()); }
});
$('pkSearch').addEventListener('input', function () { pkRender(); });
$('pkChoose').addEventListener('click', function () {
  var chosen = pkTargetDir();
  if (!chosen) return;
  $('inFolder').value = chosen;
  pkClose();
  consPost({ type: 'import-model-dir', dir: chosen });
});

// 选择器打开时的资源管理器键位（捕获阶段，别被输入框吃掉）。
addEventListener('keydown', function (ev) {
  if (!PK.open) return;
  var typing = ev.target && (ev.target.id === 'pkPath' || ev.target.id === 'pkSearch');
  if (ev.key === 'Escape') {
    ev.preventDefault();
    if (typing && ev.target.value) { ev.target.value = ''; pkRender(); return; }
    pkClose();
    return;
  }
  if (ev.altKey && ev.key === 'ArrowLeft') { ev.preventDefault(); pkBack(); return; }
  if (ev.altKey && ev.key === 'ArrowRight') { ev.preventDefault(); pkForward(); return; }
  if (ev.altKey && ev.key === 'ArrowUp') {
    ev.preventDefault();
    if (PK.parent) pkGoTo(PK.parent);
    return;
  }
  if (ev.ctrlKey && (ev.key === 'f' || ev.key === 'F')) {
    ev.preventDefault();
    $('pkSearch').focus();
    $('pkSearch').select();
    return;
  }
  if (typing) return;
  if (ev.key === 'Backspace') {
    ev.preventDefault();
    if (PK.parent) pkGoTo(PK.parent);
    return;
  }
  // CMD-062 Item 5：F5 就地刷新当前目录（和 #pkRefresh 同一个动作）。
  if (ev.key === 'F5') {
    ev.preventDefault();
    pkAsk(PK.path);
    return;
  }
  if (ev.key === 'Enter') {
    ev.preventDefault();
    // Enter：高亮的子文件夹先进去，否则确认当前目录。
    if (PK.active && PK.activeDir) pkGoTo(PK.active);
    else $('pkChoose').click();
    return;
  }
  if (ev.key === 'ArrowDown') { ev.preventDefault(); pkMove(1); return; }
  if (ev.key === 'ArrowUp') { ev.preventDefault(); pkMove(-1); }
}, true);

// CMD-062 Item 5：鼠标侧键（后退 / 前进）。Chromium 把侧键报成 button 3 / 4，
// 但 `mouseup` 不一定到、`auxclick` 只在 1/2 号键上触发，所以两个都挂、各带一次节流。
var pkSideAt = 0;
function pkOnSideButton(ev) {
  if (!PK.open) return;
  if (ev.button !== 3 && ev.button !== 4) return;
  ev.preventDefault();
  var now = Date.now();
  if (now - pkSideAt < 250) return;
  pkSideAt = now;
  if (ev.button === 3) pkBack();
  else pkForward();
}
addEventListener('mouseup', pkOnSideButton, true);
addEventListener('auxclick', pkOnSideButton, true);

function startConsole() {
  // 控制台自己的页内窗口消息分发（与显示窗共用同一个 Rust handler）。
  window.chrome.webview.addEventListener('message', function (ev) {
    var m = ev.data;
    if (typeof m === 'string') { try { m = JSON.parse(m); } catch (e) { return; } }
    if (!m) return;
    consoleOn(m);
  });
  // 只发 `console-ready` 一次握手：显示窗那条路径发的是 `{type:'ready'}`（含「换形象」语义），
  // 控制台再发一遍会让宿主把它当成显示窗在申请配置回填 —— 两次 ready、两套回填。
  consPost({ type: 'console-ready' });
}

// 显示窗才需要握手；控制台由 `startConsole` 走自己的消息。
if (!IS_CONSOLE) post({ type: 'ready' });
