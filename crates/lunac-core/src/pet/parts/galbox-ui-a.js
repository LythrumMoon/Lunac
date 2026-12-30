// ── 波次 2：朗读文本清洗 `ttsSanitize()` ──────────────────────────
// 朗读只该念「人话」：Markdown 符号 / 代码块 / URL / 图片语法 / 括号旁白念出来都是
// 噪音，全在这一道清掉。表演标签（`[motion:...]` / `[hotkey:...]` / `[param:...]`）
// 照旧先剥离 —— 它们的解析与触发仍由 `petExtractAndRunPerformance()` 负责，本函数
// 只保证一个字都不念。纯函数，便于单测。
function ttsSanitize(text) {
  var s = petStripPerformanceTags(text);
  if (!s) return '';
  // 整轮只有 `[SKIP]` ⇒ 一个字都不念。
  if (/^\[\s*skip\s*\]$/i.test(s.trim())) return '';
  // 围栏代码块整段不要（里面的 `#` / `*` / 缩进更是噪音）。
  s = s.replace(/```[\s\S]*?```/g, ' ');
  s = s.replace(/~~~[\s\S]*?~~~/g, ' ');
  // 图片语法 `![alt](url)`：alt 与 URL 都不念。
  s = s.replace(/!\[[^\]\n]*\]\([^)\n]*\)/g, ' ');
  // 链接 `[文字](url)`：只留文字。
  s = s.replace(/\[([^\]\n]*)\]\([^)\n]*\)/g, '$1');
  // 裸 URL。
  s = s.replace(/https?:\/\/[^\s，。！？；、）】》"'<>]+/gi, ' ');
  s = s.replace(/\bwww\.[^\s，。！？；、）】》"'<>]+/gi, ' ');
  // 括号旁白：全角 / 半角都丢。
  s = s.replace(/（[^（）]*）/g, ' ');
  s = s.replace(/\([^()]*\)/g, ' ');
  // Markdown 行内符号：反引号 / 星号（含 `**` 加粗）。
  s = s.replace(/`+/g, '');
  s = s.replace(/\*+/g, '');
  // 行首语法：标题井号 / 引用 / 列表符。
  s = s.replace(/^[ \t]*#{1,6}[ \t]*/gm, '');
  s = s.replace(/^[ \t]*>[ \t]*/gm, '');
  s = s.replace(/^[ \t]*[-+][ \t]+/gm, '');
  return s
    .replace(/[ \t]{2,}/g, ' ')
    .replace(/[ \t]+\n/g, '\n')
    .replace(/\n{2,}/g, '\n')
    .trim();
}
/// 首句切分（波次 2）：以第一个 `。` / `！` / `？` / 换行为界。返回
/// `[首句, 余下]` 或 `[整段]`：首句先送合成，首音延迟最短。
///
/// Track A（短句整段 + 残句清洗）：
///   · 总长 ≤ [`TTS_WHOLE_TEXT_MAX`]（Galgame 的 1–2 句短回复）**整段直接合成**：
///     不再在第一个 `？` / `。` / `！` 处硬劈成两段 —— 半句截断与句间 2–4 秒的
///     合成停顿就此消失；
///   · 长文切出后半段时剔除段首残留的纯标点 / 省略号（`^[…\.。，,、；;：:！？!?\s]+`）——
///     否则 ZipVoice 收到以 `……` 开头的残句会静音或合成失败。
var TTS_WHOLE_TEXT_MAX = 90;
function ttsSplitFirstSentence(text) {
  var s = String(text == null ? '' : text).trim();
  if (!s) return [];
  if (s.length <= TTS_WHOLE_TEXT_MAX) return [s];
  for (var i = 0; i < s.length; i++) {
    var ch = s.charAt(i);
    if (ch !== '。' && ch !== '！' && ch !== '？' && ch !== '!' && ch !== '?' && ch !== '\n') continue;
    var head = s.slice(0, i + 1).trim();
    if (!head) continue;
    var tail = s.slice(i + 1).replace(/^[…\.。，,、；;：:！？!?\s]+/, '').trim();
    return tail ? [head, tail] : [head];
  }
  return [s];
}

// ── Batch R3: 桌宠 5 大创意交互原型（纯线性 SVG、零 Emoji、失焦低功耗） ──
(function initLunacPetV3() {
  if (IS_CONSOLE) return;
  var style = document.createElement('style');
  style.textContent = [
    '.lp3-subtitle{position:fixed;left:50%;bottom:18px;transform:translateX(-50%);max-width:86%;padding:6px 12px;border-radius:12px;background:rgba(16,17,22,0.52);backdrop-filter:blur(10px);color:#f3f2ee;font-size:13px;line-height:1.45;text-align:center;display:-webkit-box;-webkit-line-clamp:2;-webkit-box-orient:vertical;overflow:hidden;cursor:pointer;opacity:0;pointer-events:none;transition:opacity 260ms ease,transform 260ms ease;z-index:42;border:1px solid rgba(255,255,255,0.12);}',
    '.lp3-subtitle.show{opacity:1;pointer-events:auto;}',
    '.lp3-subtitle.expanded{-webkit-line-clamp:unset;max-height:220px;overflow-y:auto;text-align:left;padding:10px 14px;background:rgba(16,17,22,0.82);}',
    '.lp3-capsule{position:fixed;left:50%;bottom:64px;transform:translateX(-50%);display:none;gap:6px;z-index:44;}',
    '.lp3-capsule.show{display:inline-flex;}',
    '.lp3-capsule button{padding:4px 10px;border-radius:999px;border:1px solid rgba(255,255,255,0.18);background:rgba(20,22,28,0.82);color:#f3f2ee;font-size:11.5px;cursor:pointer;backdrop-filter:blur(10px);}',
    '.lp3-capsule button:hover{border-color:#7ea8ff;background:rgba(36,42,56,0.92);}',
    '.lp3-radial{position:fixed;width:168px;height:168px;margin:-84px 0 0 -84px;pointer-events:none;opacity:0;transform:scale(0.86);transition:opacity 180ms ease,transform 180ms ease;z-index:95;}',
    '.lp3-radial.open{opacity:1;transform:scale(1);pointer-events:auto;}',
    // Slice H2：收起态彻底退出合成（不再挂一层透明元素与毛玻璃），只有 `.open` 才上屏。
    '.lp3-radial:not(.open){display:none;backdrop-filter:none;-webkit-backdrop-filter:none;}',
    '.lp3-radial-btn{position:absolute;width:44px;height:44px;margin:-22px 0 0 -22px;border-radius:50%;border:1px solid rgba(255,255,255,0.2);background:rgba(18,20,26,0.86);color:#f3f2ee;display:flex;flex-direction:column;align-items:center;justify-content:center;gap:2px;font-size:9.5px;cursor:pointer;pointer-events:auto;backdrop-filter:blur(12px);transition:transform 140ms ease,border-color 140ms ease;}',
    '.lp3-radial-btn svg,.lp3-radial-btn span{pointer-events:none;}',
    '.lp3-radial-btn:hover{transform:scale(1.1);border-color:#7ea8ff;}',
    '.lp3-radial-btn--hide{border:1.5px solid rgba(224,108,108,0.85);color:#f28b8b;background:rgba(36,18,22,0.88);}',
    '.lp3-radial-btn--hide:hover{transform:scale(1.1);border-color:#ff6b6b;background:rgba(56,22,28,0.95);color:#ffd6d6;}',
    // Slice P1：中心取消键（收起菜单，防误隐藏）与「对话」打开态徽标。
    '.lp3-radial-btn--cancel{border-color:rgba(255,255,255,0.26);background:rgba(24,26,34,0.94);color:#f3f2ee;}',
    '.lp3-radial-btn--cancel:hover{transform:scale(1.1);border-color:#7ea8ff;}',
    '.lp3-radial-btn.is-on{border-color:#7ea8ff;color:#bcd2ff;background:rgba(28,40,68,0.92);}',
    '.lp3-filament{position:fixed;inset:0;width:100%;height:100%;pointer-events:none;z-index:41;}',
    '.lp3-aura{position:fixed;left:50%;bottom:10px;width:120px;height:12px;margin-left:-60px;border-radius:999px;pointer-events:none;opacity:0;transition:opacity 300ms ease;z-index:5;background:radial-gradient(ellipse at center,rgba(126,168,255,0.45),transparent 72%);}',
    '.lp3-aura[data-mode="music"],.lp3-aura[data-mode="thinking"],.lp3-aura[data-mode="done"]{opacity:1;animation:lp3Pulse 2.4s ease-in-out infinite;}',
    // Slice H2：待机态的氛围光带整块隐藏，空闲时不占任何额外 DWM 合成层。
    '.lp3-aura[data-mode="idle"]{display:none;backdrop-filter:none;-webkit-backdrop-filter:none;}',
    '@keyframes lp3Pulse{0%,100%{transform:scaleX(0.92);opacity:0.55;}50%{transform:scaleX(1.12);opacity:1;}}',
    'body[data-lp3-peek="true"] #stage{transform:translateX(62%);opacity:0.78;transition:transform 260ms ease,opacity 260ms ease;}',
    'body[data-lp3-peek="true"]:hover #stage{transform:translateX(0);opacity:1;}',
    // Pet V5 切片 3：唯一对话盒 `#galBox` 包住「名牌 + 分级滚动正文 + 内嵌输入栏」，
    // 自定义皮肤整块盖住它；顶部旧气泡不再参与任何布局。
    // 切片 W3：`#galBox` / `#chatbar` / `#stickerPop` 三框共用 `--pet-surface-*` 变量。
    '#galBox{position:fixed;left:8px;right:8px;bottom:8px;display:none;z-index:30;flex-direction:column;gap:0;padding:8px 10px 9px;background:var(--pet-surface-bg);border:1px solid var(--pet-surface-border);border-radius:var(--pet-surface-radius);-webkit-backdrop-filter:var(--pet-surface-blur);backdrop-filter:var(--pet-surface-blur);font:12.5px/1.65 system-ui,"Microsoft YaHei",sans-serif;color:var(--pet-surface-text);box-shadow:var(--pet-surface-shadow);opacity:1;transition:opacity 240ms ease;}',
    '#galBox.on{display:flex;}',
    // 柔和淡出（唯一隐藏状态机到期时与 `#stickerPop` 同步挂上）。
    '#galBox.gal-fade{opacity:0;}',
    // 1.5px 极淡倒计时微线：只在隐藏倒计时里由 `galMeterTick` 推进；悬停即归零暂停。
    '#galMeter{position:absolute;left:0;bottom:0;height:1.5px;width:0;border-radius:2px;background:var(--pet-surface-name);opacity:0.26;pointer-events:none;}',
    // 独立侧边浮泡 `#stickerPop`（3 态互斥：hidden / thinking / sticker）。
    '#stickerPop{position:fixed;top:16px;right:12px;max-width:136px;z-index:46;padding:6px;border-radius:var(--pet-surface-radius);background:var(--pet-surface-bg);border:1px solid var(--pet-surface-border);-webkit-backdrop-filter:var(--pet-surface-blur);backdrop-filter:var(--pet-surface-blur);box-shadow:var(--pet-surface-shadow);color:var(--pet-surface-text);display:flex;align-items:center;justify-content:center;cursor:pointer;opacity:1;transition:opacity 240ms ease;}',
    // hidden 态彻底退出合成（0 空闲 GPU）。
    '#stickerPop[data-state="hidden"]{display:none;backdrop-filter:none;-webkit-backdrop-filter:none;}',
    '#stickerPop.gal-fade{opacity:0;}',
    // thinking 态：极简纯线性旋转 SVG（22×22，颜色 var(--pet-surface-name)）。
    '#stickerPop[data-state="thinking"] svg{display:block;color:var(--pet-surface-name);animation:stickerSpin 1.1s linear infinite;}',
    '@keyframes stickerSpin{from{transform:rotate(0deg);}to{transform:rotate(360deg);}}',
    '#stickerPop[data-state="sticker"] img{max-width:100%;max-height:140px;border-radius:8px;object-fit:contain;display:block;}',
    // Slice H2：回答框关闭态连毛玻璃一起撤掉（`#galBox` 基线的 blur(14px) 只在 `.on` 生效），
    // 透明窗空闲时不再为 `#galBox` 单独保留一层 backdrop-filter 合成。
    '#galBox:not(.on){display:none;backdrop-filter:none;-webkit-backdrop-filter:none;}',
    '#galHead{display:flex;align-items:center;gap:6px;margin-bottom:6px;}',
    '#galName{flex:1;min-width:0;font-size:11.5px;font-weight:600;letter-spacing:0.02em;color:var(--pet-surface-name);overflow:hidden;text-overflow:ellipsis;white-space:nowrap;}',
    '#galHead button{appearance:none;flex:none;height:20px;padding:0 8px;border-radius:999px;border:1px solid rgba(255,255,255,0.18);background:rgba(255,255,255,0.06);color:rgba(243,240,234,0.9);font:11px/1 system-ui,"Microsoft YaHei",sans-serif;cursor:pointer;display:inline-flex;align-items:center;justify-content:center;width:auto;}',
    '#galHead button:hover{background:rgba(255,255,255,0.16);border-color:rgba(207,200,187,0.55);}',
    '#galClose{width:22px;padding:0;font-size:13px;}',
    // 分级滚动：默认 112px（1-4 行紧凑贴合，绝不挡脸），点「展开」切 240px 阅读态。
    '#galExpand{width:22px;padding:0;}',
    '#galExpand svg{transition:transform 180ms ease;}',
    '#galBox.expanded #galExpand svg{transform:rotate(180deg);}',
    '#galText{max-height:112px;overflow-y:auto;white-space:pre-wrap;word-break:break-word;color:var(--pet-surface-text);transition:max-height 180ms ease;}',
    '#galBox.expanded #galText{max-height:240px;}',
    '#galText.gal-more{-webkit-mask-image:linear-gradient(to bottom,rgba(0,0,0,1) calc(100% - 22px),rgba(0,0,0,0));mask-image:linear-gradient(to bottom,rgba(0,0,0,1) calc(100% - 22px),rgba(0,0,0,0));}',
    // 切片 S2：内嵌表情包区（`#galMedia`）—— 没图时完全不占位，有图就是一张柔和圆角贴纸。
    '#galMedia:empty{display:none;}',
    '#galMedia img{max-width:100%;max-height:140px;border-radius:8px;object-fit:contain;display:block;margin-top:6px;}',
    '#galFoot{flex:none;}',
    '#galDivider{height:0;background:rgba(255,255,255,0.1);transition:height 180ms ease;}',
    '#galBox.chat-open #galDivider{height:1px;}',
    // 切片 W3：「思考中…」文字占位彻底移除 —— 思考只由 `#stickerPop` 的旋转 SVG 表达。
    '#galBox.err #galText{color:rgba(255,154,154,0.96);}',
    // Slice P1：输入栏展开时顶栏「回复」变多余，直接收起来；展开箭头只在正文
    // 真的溢出多行时出现（`galSyncFade` 挂 `.gal-overflow`），收起态永不占位。
    '#galBox.chat-open #galReply{display:none;}',
    '#galHead #galExpand{display:none;}',
    '#galBox.gal-overflow #galHead #galExpand{display:inline-flex;}',
    // Slice P1：浅色皮肤文字适配（`textTone` 采样选区平均亮度 > 0.58 或显式 dark）。
    '#galBox.tone-dark #galName{color:rgba(26,24,22,0.92);}',
    '#galBox.tone-dark #galText{color:rgba(22,20,18,0.96);}',
    '#galBox.tone-dark #galHead button{border-color:rgba(24,22,20,0.26);background:rgba(24,22,20,0.12);color:rgba(24,22,20,0.9);}',
    '#galBox.tone-dark #galHead button:hover{background:rgba(24,22,20,0.22);border-color:rgba(24,22,20,0.45);}',
    '#galBox.tone-dark #galDivider{background:rgba(24,22,20,0.16);}',
    '#galBox.tone-dark #chatIn{background:rgba(255,255,255,0.55);color:rgba(22,20,18,0.95);border-color:rgba(24,22,20,0.2);}',
    '#galBox.tone-dark #chatIn::placeholder{color:rgba(28,26,22,0.45);}',
    '#galBox.tone-dark #chatbar button{background:rgba(255,255,255,0.45);color:rgba(24,22,20,0.86);}',
    '#galBox.tone-dark.err #galText{color:rgba(170,38,38,0.95);}',
    // Slice P1：只配了回答框皮肤（未单独配输入框）时，输入栏切通透轻量融合态。
    '#chatbar.blend #chatIn{background:transparent;border-color:rgba(255,255,255,0.14);}',
    '#chatbar.blend button{background:transparent;color:rgba(243,240,234,0.78);}',
    '#chatbar.blend button:hover{background:rgba(255,255,255,0.14);}',
    '#chatbar.blend button.on{background:rgba(255,120,120,0.24);color:#ffd6d6;}',
    // 切片 W4：Galgame 分支选择条 `#galBranchBar` —— 锚在 `#galBox` 正上方 8px
    // （`bottom` 由 `galBranchAnchor()` 实测写入），居中堆叠；隐藏态 display:none 零开销。
    '#galBranchBar{position:fixed;left:8px;right:8px;bottom:8px;display:none;flex-direction:column;align-items:stretch;gap:6px;z-index:34;padding:8px 10px;border-radius:var(--pet-surface-radius);background:var(--pet-surface-bg);border:1px solid var(--pet-surface-border);-webkit-backdrop-filter:var(--pet-surface-blur);backdrop-filter:var(--pet-surface-blur);box-shadow:var(--pet-surface-shadow);color:var(--pet-surface-text);font:12px/1.5 system-ui,"Microsoft YaHei",sans-serif;}',
    '#galBranchBar.on{display:flex;}',
    '#galBranchBar:not(.on){backdrop-filter:none;-webkit-backdrop-filter:none;}',
    '#galBranchAsk{max-width:100%;text-align:center;color:var(--pet-surface-text);word-break:break-word;}',
    '#galBranchList{display:flex;flex-direction:column;gap:6px;}',
    '#galBranchList button{appearance:none;display:flex;align-items:flex-start;gap:8px;width:100%;padding:6px 10px;border-radius:999px;border:1px solid var(--pet-surface-border);background:rgba(255,255,255,0.06);color:var(--pet-surface-text);font:12px/1.4 system-ui,"Microsoft YaHei",sans-serif;cursor:pointer;text-align:left;}',
    '#galBranchList button:hover{background:rgba(255,255,255,0.16);border-color:var(--pet-surface-name);}',
    '#galBranchList button.gal-branch-custom{justify-content:center;align-items:center;color:var(--pet-surface-name);opacity:0.88;}',
    '#galBranchList .gal-branch-key{flex:none;width:16px;height:16px;border-radius:50%;border:1px solid var(--pet-surface-border);display:inline-flex;align-items:center;justify-content:center;font-size:10px;color:var(--pet-surface-name);}',
    '#galBranchList .gal-branch-label{flex:1;min-width:0;word-break:break-word;}',
    '#galBranchList .gal-branch-desc{display:block;font-size:11px;opacity:0.68;}',
    // 切片 W4：`SendUserFile` 紧凑文件胶囊（`#galFileBox`，正文下方），同一套皮肤变量。
    '#galFileBox{display:none;margin-top:6px;padding:6px 8px;border-radius:10px;border:1px solid var(--pet-surface-border);background:rgba(255,255,255,0.06);}',
    '#galFileBox.on{display:flex;align-items:center;gap:8px;}',
    '#galFileIcon{flex:none;display:inline-flex;color:var(--pet-surface-name);}',
    '#galFileIcon svg{display:block;}',
    '#galFileMeta{flex:1;min-width:0;overflow:hidden;}',
    '#galFileName{font-size:11.5px;color:var(--pet-surface-text);overflow:hidden;text-overflow:ellipsis;white-space:nowrap;}',
    '#galFileNote{font-size:10.5px;color:var(--pet-surface-text);opacity:0.68;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;}',
    '#galFileBox button{appearance:none;flex:none;height:20px;padding:0 8px;border-radius:999px;border:1px solid var(--pet-surface-border);background:rgba(255,255,255,0.06);color:var(--pet-surface-text);font:11px/1 system-ui,"Microsoft YaHei",sans-serif;cursor:pointer;}',
    '#galFileBox button:hover{background:rgba(255,255,255,0.16);border-color:var(--pet-surface-name);}'
  ].join('');
  document.head.appendChild(style);

  // 原型 1：视线光丝 SVG 层 + 行动胶囊
  var filamentSvg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  filamentSvg.setAttribute('class', 'lp3-filament');
  document.body.appendChild(filamentSvg);

  var capsule = document.createElement('div');
  capsule.className = 'lp3-capsule';
  capsule.innerHTML = '<button type="button" data-act="analyze">帮我分析</button><button type="button" data-act="dismiss">知道了</button>';
  document.body.appendChild(capsule);
  capsule.addEventListener('click', function (ev) {
    var btn = ev.target && ev.target.closest ? ev.target.closest('button') : null;
    if (!btn) return;
    capsule.classList.remove('show');
    if (btn.getAttribute('data-act') === 'analyze') {
      post({ type: 'chat-open', prompt: '请分析刚才屏幕上的高亮区域' });
    }
  });

  // 原型 2：无框呼吸字幕 <-> 毛玻璃气泡双态
  var subtitle = document.createElement('div');
  subtitle.className = 'lp3-subtitle';
  subtitle.setAttribute('role', 'status');
  document.body.appendChild(subtitle);
  var subTimer = null;
  subtitle.addEventListener('click', function () {
    subtitle.classList.toggle('expanded');
    if (subTimer) { clearTimeout(subTimer); subTimer = null; }
  });

  window.__lunacPetSubtitle = function (text, ttlMs) {
    var msg = String(text || '').trim();
    if (!msg) { subtitle.classList.remove('show', 'expanded'); return; }
    subtitle.textContent = msg;
    subtitle.classList.remove('expanded');
    subtitle.classList.add('show');
    if (subTimer) clearTimeout(subTimer);
    subTimer = setTimeout(function () {
      if (!subtitle.classList.contains('expanded')) subtitle.classList.remove('show');
    }, ttlMs || 5200);
  };

  window.__lunacPetPointAt = function (tx, ty, label) {
    var cx = window.innerWidth * 0.5;
    var cy = window.innerHeight * 0.48;
    var dx = Math.max(-1, Math.min(1, (tx - cx) / Math.max(120, window.innerWidth * 0.5)));
    var dy = Math.max(-1, Math.min(1, (cy - ty) / Math.max(120, window.innerHeight * 0.5)));
    if (typeof window.__lunacSetParam === 'function') {
      try {
        window.__lunacSetParam('ParamEyeBallX', dx);
        window.__lunacSetParam('ParamEyeBallY', dy);
        window.__lunacSetParam('ParamAngleX', dx * 18);
        window.__lunacSetParam('ParamAngleY', dy * 14);
      } catch (e) {}
    }
    var mx = (cx + tx) * 0.5;
    var my = Math.min(cy, ty) - 36;
    filamentSvg.innerHTML = '<path d="M ' + cx + ' ' + cy + ' Q ' + mx + ' ' + my + ' ' + tx + ' ' + ty + '" fill="none" stroke="rgba(126,168,255,0.85)" stroke-width="1.6" stroke-dasharray="5 5" stroke-linecap="round"/>';
    if (label) window.__lunacPetSubtitle(label, 6000);
    capsule.classList.add('show');
    setTimeout(function () { filamentSvg.innerHTML = ''; }, 1300);
  };

  // 原型 3：屏幕边缘磁吸探头模式
  window.__lunacPetTogglePeek = function (force) {
    var cur = document.body.getAttribute('data-lp3-peek') === 'true';
    var next = typeof force === 'boolean' ? force : !cur;
    document.body.setAttribute('data-lp3-peek', next ? 'true' : 'false');
    window.__lunacPetSubtitle(next ? '已贴边待命，鼠标移近即可探头' : '已回到桌面工作台', 2600);
  };

  // ── Slice B2：活体视线轻瞥 `window.__lunacPetGlance(nx, ny)` ──
  // 主进程在跨阈值主动事件 / 0 Token 瞥视时调它。`nx` / `ny` 是归一化 `[0,1]`，
  // 这里只把方向记进游标状态并「踢」一下**已有**的每帧循环（`tapEnsureLoop`），
  // 不新建任何 requestAnimationFrame 循环 ⇒ 额外 GPU 开销 0，也不弹气泡。
  window.__lunacPetGlanceState = window.__lunacPetGlanceState ||
    { on: false, t0: 0, x: 0, y: 0, last: {}, addLast: {} };
  window.__lunacPetGlance = function (nx, ny) {
    var x = Number(nx), y = Number(ny);
    if (!isFinite(x)) x = 0.5;
    if (!isFinite(y)) y = 0.5;
    x = x < 0 ? 0 : (x > 1 ? 1 : x);
    y = y < 0 ? 0 : (y > 1 ? 1 : y);
    var st = window.__lunacPetGlanceState;
    st.x = x * 2 - 1;
    st.y = y * 2 - 1;
    st.t0 = 0;
    st.on = true;
    if (typeof window.__lunacPetGlanceKick === 'function') {
      try { window.__lunacPetGlanceKick(); } catch (e) {}
    }
  };

  // 原型 4：纯线性 SVG 6 键环状轮盘（X1：6 键对称，每 60° 一格，从 -90° 起）
  //   12 点 对话（状态切换）· 2 点 看屏幕 · 4 点 静音
  //   6 点 隐藏（语义红）· 8 点 穿透（Slice H2 起取代旧的「贴边」）· 10 点 控制台；
  //   中心永远是「取消（×）」。
  var radial = document.createElement('div');
  radial.className = 'lp3-radial';
  var radialItems = [
    { id: 'chat', label: '对话', svg: '<path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z"/>' },
    { id: 'vision', label: '看屏幕', svg: '<rect x="2" y="3" width="20" height="14" rx="2"/><path d="M8 21h8M12 17v4"/>' },
    { id: 'mute', label: '静音', svg: '<path d="M11 5L6 9H2v6h4l5 4V5z"/><path d="M23 9l-6 6M17 9l6 6"/>' },
    { id: 'hide', label: '隐藏', svg: '<path d="M17.94 17.94A10.07 10.07 0 0 1 12 20c-7 0-11-8-11-8a18.45 18.45 0 0 1 5.06-5.94"/><path d="M9.9 4.24A9.12 9.12 0 0 1 12 4c7 0 11 8 11 8a18.5 18.5 0 0 1-2.16 3.19"/><path d="M1 1l22 22"/>' },
    { id: 'through', label: '穿透', svg: '<path d="M4 4l7.07 17 2.51-7.39L21 11.07z"/><path d="M13 13l6 6" stroke-dasharray="2 2"/>' },
    { id: 'console', label: '控制台', svg: '<circle cx="12" cy="12" r="3"/><path d="M12 2v3M12 19v3M4.9 4.9l2.1 2.1M17 17l2.1 2.1M2 12h3M19 12h3"/>' }
  ];
  // 环形菜单里的「对话」按钮句柄（打开菜单时要按当前状态打 `.is-on` 高亮）。
  var radialChatBtn = null;
  // 「穿透」按钮句柄（Slice H2）：打开菜单时按 `cfg.clickThrough` 打 `.is-on` 高亮。
  var radialThroughBtn = null;
  /// 「对话」的状态：回答框已打开（`.on`）或输入栏已展开 ⇒ 高亮 + 再点是收起。
  function galChatShown() {
    try {
      if (galBox && galBox.classList && galBox.classList.contains('on')) return true;
      var bar = $('chatbar');
      return !!(bar && bar.classList && bar.classList.contains('on'));
    } catch (e) { return false; }
  }
  radialItems.forEach(function (item, idx) {
    var angle = (-Math.PI / 2) + (idx * 2 * Math.PI / radialItems.length);
    var rx = 84 + Math.cos(angle) * 62;
    var ry = 84 + Math.sin(angle) * 62;
    var b = document.createElement('button');
    b.type = 'button';
    b.setAttribute('data-action', item.id);
    // 6 点正下方的「隐藏」才是语义红边界按钮，其余一律默认样式。
    b.className = 'lp3-radial-btn' + (item.id === 'hide' ? ' lp3-radial-btn--hide' : '');
    b.style.left = rx + 'px';
    b.style.top = ry + 'px';
    if (item.id === 'chat') radialChatBtn = b;
    if (item.id === 'through') radialThroughBtn = b;
    b.innerHTML = '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round">' + item.svg + '</svg><span>' + item.label + '</span>';
    // 交互修复：无边框透明窗 / `focusable: false` / 按住 `Alt + 左键` 时浏览器常吞掉 `click`，
    // 所以动作统一落到 `mousedown`（不区分 `altKey`），`click` 只做兜底并阻断冒泡。
    var lastRunAt = 0;
    function runAction(ev) {
      if (ev) {
        if (typeof ev.button === 'number' && ev.button !== 0) return;
        ev.preventDefault();
        ev.stopPropagation();
      }
      var now = Date.now();
      if (now - lastRunAt < 350) return;
      lastRunAt = now;
      radialClose();
      if (item.id === 'chat') {
        // 状态切换：已经开着就收（对话框 + 输入栏一起关），没开才拉起来。
        if (galChatShown()) {
          try { galClose(); } catch (e) {}
        } else {
          if (typeof openChatBar === 'function') openChatBar();
          post({ type: 'chat-open' });
        }
      } else if (item.id === 'vision') {
        window.__lunacPetSubtitle('正在查看当前屏幕窗口…', 3200);
        post({ type: 'skydive-look-screen' });
      } else if (item.id === 'mute') {
        // 切片 W3：静音指令立即释放朗读锁（`ttsSpeaking = false`），隐藏状态机随即恢复。
        try { galReleaseTts(); } catch (e) {}
        post({ type: 'voice-mute-toggle' });
        window.__lunacPetSubtitle('已切换语音静音状态', 2200);
      } else if (item.id === 'hide') {
        post({ type: 'hide-pet' });
      } else if (item.id === 'through') {
        // Slice H2：环形菜单里的「穿透」直接切鼠标穿透，**绝不弹 window.confirm**
        // （原生确认框在透明 WebGL 窗上是 DWM 崩溃红线）。页面先在本地把
        // `cfg.clickThrough` 同步过来（边缘抓取区当场跟着撤/回），再交给宿主落盘。
        var nextThrough = !(cfg && cfg.clickThrough);
        if (cfg) { cfg.clickThrough = nextThrough; syncResizeEdges(); }
        post({ type: 'through', value: nextThrough, persist: true });
        if (radialThroughBtn) radialThroughBtn.classList.toggle('is-on', nextThrough);
        window.__lunacPetSubtitle(nextThrough ? '已开启鼠标穿透（按住 Alt + 右键可再次呼出菜单）' : '已关闭鼠标穿透', 2600);
      } else if (item.id === 'console') post({ type: 'open-console' });
    }
    b.addEventListener('mousedown', runAction);
    b.addEventListener('click', runAction);
    radial.appendChild(b);
  });
  // 轮盘正中心：同款圆形「取消（×）」—— 点击只收菜单，绝不隐藏桌宠（防误触）。
  var cancelBtn = document.createElement('button');
  cancelBtn.type = 'button';
  cancelBtn.className = 'lp3-radial-btn lp3-radial-btn--cancel';
  cancelBtn.style.left = '84px';
  cancelBtn.style.top = '84px';
  cancelBtn.title = '收起菜单';
  cancelBtn.innerHTML = '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M6 6l12 12M18 6L6 18"/></svg><span>取消</span>';
  var cancelLastRun = 0;
  function runCancel(ev) {
    if (ev) {
      if (typeof ev.button === 'number' && ev.button !== 0) return;
      ev.preventDefault();
      ev.stopPropagation();
    }
    var now = Date.now();
    if (now - cancelLastRun < 350) return;
    cancelLastRun = now;
    radialClose();
  }
  cancelBtn.addEventListener('mousedown', runCancel);
  cancelBtn.addEventListener('click', runCancel);
  radial.appendChild(cancelBtn);
  document.body.appendChild(radial);

  /// 收起环形菜单的唯一关闭口：任何方式关闭都要向宿主上报 `radial-state`。
  function radialClose() {
    if (!radial.classList.contains('open')) return;
    radial.classList.remove('open');
    post({ type: 'radial-state', open: false });
  }
  window.__lunacPetOpenRadial = function (x, y, forceOpen) {
    var px = Math.max(92, Math.min(window.innerWidth - 92, x || window.innerWidth * 0.5));
    var py = Math.max(92, Math.min(window.innerHeight - 92, y || window.innerHeight * 0.5));
    radial.style.left = px + 'px';
    radial.style.top = py + 'px';
    var wasOpen = radial.classList.contains('open');
    // 切片 2：`forceOpen === true`（鼠标钩子派发的 `open-radial`）表示「只许打开」：
    // 菜单已经开着时只更新位置，不再 toggle 成关闭。
    if (forceOpen === true && wasOpen) return;
    var opening = !wasOpen;
    radial.classList.toggle('open');
    if (opening) {
      if (radialChatBtn) radialChatBtn.classList.toggle('is-on', galChatShown());
      if (radialThroughBtn) radialThroughBtn.classList.toggle('is-on', !!(cfg && cfg.clickThrough));
      post({ type: 'radial-state', open: true });
    } else {
      post({ type: 'radial-state', open: false });
    }
  };
  document.addEventListener('dblclick', function (ev) {
    if (ev.target && ev.target.closest && ev.target.closest('.lp3-radial,.lp3-subtitle,.lp3-capsule')) return;
    window.__lunacPetOpenRadial(ev.clientX, ev.clientY);
  });
  document.addEventListener('click', function (ev) {
    if (ev.target && ev.target.closest && ev.target.closest('.lp3-radial')) return;
    if (radial.classList.contains('open') && (!ev.target || !ev.target.closest || !ev.target.closest('.lp3-radial'))) {
      radialClose();
    }
  });

  // 原型 5：桌面生态氛围联动（呼吸声纹/思考光带）
  var aura = document.createElement('div');
  aura.className = 'lp3-aura';
  aura.setAttribute('data-mode', 'idle');
  document.body.appendChild(aura);
  window.__lunacPetSetAmbiance = function (mode) {
    aura.setAttribute('data-mode', mode || 'idle');
  };

  // ── Pet V4 切片 B：Galgame 风格底部回答框（`#galBox`）──────────────
  // 固定在桌宠下半身、`#chatbar` 正上方：名牌 + 「回复 / ×」线性按钮 + 正文。
  // 所有发言（say / say-delta / say-done / say-media / say-error 与 bubbleShow 占位）
  // 都同步渲染到这里，每轮发言结束再把 `{ personaId, user, answer }` 落盘到会话文件。
  var galBox = document.createElement('div');
  galBox.id = 'galBox';
  galBox.setAttribute('role', 'status');
  galBox.setAttribute('aria-live', 'polite');
  galBox.innerHTML = '<div id="galHead">' +
    '<span id="galName">桌宠</span>' +
    '<button id="galExpand" type="button" title="展开 / 收起阅读区" aria-label="展开 / 收起阅读区" aria-pressed="false">' +
    '<svg viewBox="0 0 16 16" width="12" height="12" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">' +
    '<path d="M4 6.5 8 10.5 12 6.5"/></svg></button>' +
    '<button id="galReply" type="button" title="展开 / 收起输入框">回复</button>' +
    '<button id="galClose" type="button" title="关闭回答框" aria-label="关闭回答框">×</button>' +
    '</div><div id="galText"></div><div id="galMedia"></div><div id="galFoot"><div id="galDivider"></div></div>' +
    '<div id="galMeter" aria-hidden="true"></div>';
  document.body.appendChild(galBox);
  var galNameEl = galBox.querySelector('#galName');
  var galTextEl = galBox.querySelector('#galText');
  var galMediaEl = galBox.querySelector('#galMedia');
  var galExpandBtn = galBox.querySelector('#galExpand');
  var galReplyBtn = galBox.querySelector('#galReply');
  var galCloseBtn = galBox.querySelector('#galClose');
  var galFootEl = galBox.querySelector('#galFoot');
  // 切片 W4：`SendUserFile` 紧凑文件胶囊 —— 紧贴正文 / 表情包下方、`#galFoot` 上方。
  var galFileEl = document.createElement('div');
  galFileEl.id = 'galFileBox';
  if (galFootEl && galFootEl.parentNode) galFootEl.parentNode.insertBefore(galFileEl, galFootEl);
  else galBox.appendChild(galFileEl);
  // V5 切片 3：输入栏整块嵌进 `#galBox` 最底端（divider 已在它上方），皮肤自然包住输入栏。
  var galChatBar = $('chatbar');
  if (galChatBar && galFootEl) { galFootEl.appendChild(galChatBar); }
  // 切片 W3：隐藏状态机的 6 把锁字段（typing / streaming、ttsSpeaking、hoverGal /
  // hoverSticker、chatOpen / inputFocused、expanded、hasPendingCard）与静默思考标记。
  var galState = {
    timer: 0, round: { user: '', answer: '', source: '' }, pinned: true, expanded: false,
    chatOpen: false, persona: '', typing: null, ttsSpeaking: false, streaming: false,
    hoverGal: false, hoverSticker: false, inputFocused: false, hasPendingCard: false,
    silentThinking: false
  };
  /// Slice P1 遗留的浅色文字标记（`galClass` 会读它挂 `.tone-dark`）。
  /// CSS-2 起配色全由纯 CSS 皮肤的内联色决定，这里只声明、不再置 'dark'，
  /// 免得 `.tone-dark` 的固定深色把皮肤配好的浅底深字冲掉。
  var uiSkinTone = '';

  function galPersonaId() {
    var fromCfg = cfg && (cfg.personaId || cfg.activePetPersonaId);
    return String(fromCfg || galState.persona || 'gentle');
  }
  // Slice S3：把人格 ID 取法导出到 `window`，供顶层 `petChatStart` 随请求带上。
  window.__lunacPetGalPersonaId = galPersonaId;
  /// 带 `Authorization: Bearer` 的请求头（daemon 的回环接口一律要令牌）。
  function galAuthHeaders() {
    var headers = { 'Content-Type': 'application/json' };
    var token = String(window.__lunacDaemonToken || '');
    if (!token) {
      try { token = uiSkinToken(); } catch (e) {}
    }
    if (token) headers.Authorization = 'Bearer ' + token;
    return headers;
  }
  /// 块 ⑤：当前回合号 —— 唯一来源是 `chat-bridge-a.js` 的 `petTurnSeq`
  /// （`window.__lunacPetCurrentTurnSeq`），拿不到时按 0 处理。
  function galCurrentTurnSeq() {
    try {
      if (typeof window.__lunacPetCurrentTurnSeq === 'function') {
        var seq = Number(window.__lunacPetCurrentTurnSeq());
        if (isFinite(seq) && seq > 0) return seq;
      }
    } catch (e) {}
    return 0;
  }
  /// 块 ⑤：立刻把 `galState.ttsSpeaking` 放掉，再异步补一刀 `POST /api/pet/voice/stop`
  /// （失败静默忽略）停掉正在播放的 ZipVoice。超时 / 手动停止 / Esc 收起时由
  /// `petChatAbortAndCleanup` 调用，保证旧语音绝不盖到下一轮。
  function galStopVoice() {
    galState.ttsSpeaking = false;
    if (typeof galReleaseTts === 'function') galReleaseTts();
    try {
      fetch(petChatUrl('/api/pet/voice/stop'), {
        method: 'POST',
        headers: galAuthHeaders(),
        body: '{}'
      }).catch(function () {});
    } catch (e) {}
  }
  window.__lunacPetStopVoice = galStopVoice;
  /// 块 ⑤：新回合启动（`petTurnSeq` 已递增）—— 旧回合残留的表情包自动收起，
  /// 免得盖住新一轮的思考旋转 SVG / 新回复。
  window.__lunacPetGalBeginTurn = function () {
    stickerPopClearSticker();
  };
  /// Slice H2：把一段话交给后端朗读（`/api/pet/voice/speak`）。后端按用户的
  /// 「朗读回复」开关决定要不要真出声 —— 关掉时直接 `{ ok: false }`，这里静默
  /// 忽略，绝不弹错。真的出声时拿回音频时长，转手喂给打字机
  /// （`__lunacPetSyncVoiceDuration`），逐字节奏自动贴合语音语速。
  // 单源去重：同一条发言即使同时经过 `say` 与 `say-done` 两条链路，也只播一次。
  var lastSpokenText = '';
  var lastSpokenAt = 0;
  // 波次 2：首句先行合成的接力队 —— 后端是「新语音顶掉旧语音」，所以后半段必须
  // 等前一句播完（`tts-done` 或兜底定时器）再送，绝不并发抢麦。
  var ttsTailParts = [];
  var ttsTailTimer = 0;
  /// 把一段话交给后端朗读。`first` = 本轮首句（只有它同步打字机语速）。
  function galSpeakPost(part, seq, first) {
    if (!part) return;
    var textLen = String(part).length;
    try {
      fetch(petChatUrl('/api/pet/voice/speak'), {
        method: 'POST',
        headers: galAuthHeaders(),
        body: JSON.stringify({ text: part })
      }).then(function (res) { return res && res.ok ? res.json() : null; })
        .then(function (data) {
          // 请求回来时回合已经换了 ⇒ 这段语音属于旧回合，时长直接丢弃。
          if (seq !== galCurrentTurnSeq()) return;
          if (!data || data.ok !== true) return;
          // 排队成功即上锁：ZipVoice/GSV 合成要好几百毫秒到几秒，合成期间就先把
          // `ttsSpeaking` 立起来冻住隐藏倒计时，兜底超时放宽到覆盖合成耗时。
          if (data.queued === true) {
            galState.ttsSpeaking = true;
            galArmTtsCap(textLen);
            galReconcileHide();
          }
          var ms = Number(data.durationMs);
          if (!(ms > 0)) return;
          if (first && typeof window.__lunacPetSyncVoiceDuration === 'function') {
            window.__lunacPetSyncVoiceDuration(ms);
          }
        }).catch(function () {});
    } catch (e) {}
  }
  /// 后半段的兜底定时器：从收到 `tts-start`（真正开口）起算 `durationMs + 1.2s`，
  /// 还等不到 `tts-done` 就自己发下一段；合成期间绝不抢麦。
  function galArmTtsTail(seq, durationMs) {
    if (ttsTailTimer) { clearTimeout(ttsTailTimer); ttsTailTimer = 0; }
    var ms = Number(durationMs);
    if (!isFinite(ms) || ms <= 0) ms = 2800;
    var wait = Math.max(1500, Math.min(60000, Math.round(ms + 1200)));
    ttsTailTimer = setTimeout(function () {
      ttsTailTimer = 0;
      galSpeakTail(seq);
    }, wait);
  }
  /// 送下一段（`tts-done` 与兜底定时器共用；只有一个能赢，赢了就清空队列）。
  function galSpeakTail(seq) {
    if (ttsTailTimer) { clearTimeout(ttsTailTimer); ttsTailTimer = 0; }
    var next = ttsTailParts.shift();
    if (!next) return;
    var turn = Number(seq);
    if (!isFinite(turn) || turn <= 0) turn = galCurrentTurnSeq();
    if (turn !== galCurrentTurnSeq()) { ttsTailParts = []; return; }
    galSpeakPost(next, turn, false);
    // 下一段的接力兜底等它自己的 `tts-start` 到达后再起算（见 `bubbleOn`）。
  }
  // 宿主收到 `tts-done`（一句播完）时由 `chat-bridge-a.js` 回调这里。
  window.__lunacPetGalTtsDone = function () { galSpeakTail(galCurrentTurnSeq()); };
  /// 块 ⑤：`turnSeq` 把这次朗读钉在发起时的回合上 —— 迟到的 `durationMs` 绝不
  /// 串到新一轮的打字机里。缺省取当前回合号。
  function galSpeakText(text, turnSeq) {
    // 波次 2：先清洗（表演标签 / Markdown / 代码块 / URL / 图片语法 / 括号旁白）。
    var clean = ttsSanitize(text);
    if (!clean) return;
    var seq = Number(turnSeq);
    if (!isFinite(seq) || seq <= 0) seq = galCurrentTurnSeq();
    var now = Date.now();
    if (clean === lastSpokenText && now - lastSpokenAt < 2500) return;
    lastSpokenText = clean;
    lastSpokenAt = now;
    // 波次 2：首句先行触发合成，降低首音延迟（余下的等第一句播完再送）。
    var parts = ttsSplitFirstSentence(clean);
    if (!parts.length) return;
    if (ttsTailTimer) { clearTimeout(ttsTailTimer); ttsTailTimer = 0; }
    ttsTailParts = parts.slice(1);
    galSpeakPost(parts[0], seq, true);
  }
  /// `#galName` 回读 `/api/pet/personas`：显示当前人格名，拉不到就保留「桌宠」。
  function galLoadPersona() {
    try {
      fetch(petChatUrl('/api/pet/personas'), { headers: galAuthHeaders(), cache: 'no-store' })
        .then(function (res) { return res && res.ok ? res.json() : null; })
        .then(function (data) {
          if (!data || data.ok === false) return;
          var activeId = String(data.activeId || galState.persona || '');
          if (activeId) galState.persona = activeId;
          var list = Array.isArray(data.personas) ? data.personas : [];
          for (var i = 0; i < list.length; i++) {
            var item = list[i] || {};
            if (String(item.id || '') !== activeId) continue;
            var label = String(item.name || '').trim();
            if (label) galNameEl.textContent = label;
            return;
          }
        })
        .catch(function () {});
    } catch (e) {}
  }
  galLoadPersona();
  function galAtBottom() {
    return galTextEl.scrollHeight - galTextEl.scrollTop - galTextEl.clientHeight <= 8;
  }
  /// 底部极淡渐变提示：还有下文可滚时才挂上，滚到底自动摘掉。
  function galSyncFade() {
    galTextEl.classList.toggle('gal-more', galTextEl.scrollHeight - galTextEl.scrollTop - galTextEl.clientHeight > 6);
    // Slice P1：只有正文真的溢出多行（`scrollHeight > clientHeight + 2`）才给展开
    // 箭头；已经展开时始终保留，否则点开之后就没有键能收回去了。
    var overflowing = galTextEl.scrollHeight > galTextEl.clientHeight + 2;
    galBox.classList.toggle('gal-overflow', overflowing || galState.expanded);
  }
  galTextEl.addEventListener('scroll', function () {
    // 用户手动上翻阅读时暂停自动滚底；滚回底部再恢复。
    galState.pinned = galAtBottom();
    galSyncFade();
    // 切片 W3：锁 5 —— 正文滚动即重置隐藏倒计时（展开态 / 阅读中绝不消失）。
    galReconcileHide();
  });
  function galScrollEnd() {
    if (galState.pinned) galTextEl.scrollTop = galTextEl.scrollHeight;
    galSyncFade();
  }
  function galOpen() {
    galBox.classList.add('on');
  }
  function galCancelType() {
    if (galState.timer) { clearTimeout(galState.timer); galState.timer = 0; }
    galState.typing = null;
  }
  /// 盒子的类名统一从这里出（thinking / err / 展开态 / 输入栏展开态）。
  function galClass(cls) {
    var names = ['on'];
    if (cls) names.push(cls);
    if (galState.expanded) names.push('expanded');
    if (galState.chatOpen) names.push('chat-open');
    // 皮肤采样出来的浅色文字样式也要跟着类名一起重写（`galPaint` 是整体赋值）。
    if (uiSkinTone === 'dark') names.push('tone-dark');
    return names.join(' ');
  }
  // ── 切片 W3：独立侧边浮泡 `#stickerPop`（3 态互斥：hidden / thinking / sticker） ──
  // 表情包与「思考」旋转 SVG 都不再往 `#galBox` / `#galMedia` 里塞。浮泡自己挂在
  // `document.body` 上，皮肤走同一套 `--pet-surface-*` 变量；`hidden` 态直接
  // `display:none; backdrop-filter:none;`（空闲 0 GPU）。
  var stickerPop = document.createElement('div');
  stickerPop.id = 'stickerPop';
  stickerPop.setAttribute('data-state', 'hidden');
  stickerPop.title = '点击收起';
  document.body.appendChild(stickerPop);
  // 块 ⑤：`#stickerPop` 不再写死 6 秒独立倒计时 —— 表情包改由 `galReconcileHide()`
  // 的 6 把锁托管。这个常量只为兼容 `galbox-ui-b.js` 里既有的三参调用而保留：
  // 它是 `stickerPopSticker(url, alt, turnSeq)` 第三参位上的**中性值 0**（0 表示
  // 「取当前回合」），不再是毫秒数，也不驱动任何定时器。
  var STICKER_TTL_MS = 0;
  var STICKER_SPIN_SVG = '<svg width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" aria-hidden="true"><path d="M12 3a9 9 0 1 0 9 9"/></svg>';
  var stickerTimer = 0;
  function stickerPopClearTimer() {
    if (stickerTimer) { clearTimeout(stickerTimer); stickerTimer = 0; }
  }
  function stickerPopState() {
    return String(stickerPop.getAttribute('data-state') || 'hidden');
  }
  function stickerPopClearBody() {
    while (stickerPop.firstChild) stickerPop.removeChild(stickerPop.firstChild);
  }
  function stickerPopHide() {
    stickerPopClearTimer();
    stickerPopClearBody();
    stickerPop.classList.remove('gal-fade');
    stickerPop.setAttribute('data-state', 'hidden');
  }
  /// `thinking` 态：极简纯线性旋转 SVG（22×22，颜色 `var(--pet-surface-name)`）。
  /// 只由用户手动输入 / 触摸互动触发；主动反应（silentThinking）永不调用它。
  function stickerPopThinking(on) {
    if (!on) { if (stickerPopState() === 'thinking') stickerPopHide(); return; }
    stickerPopClearTimer();
    stickerPopClearBody();
    stickerPop.innerHTML = STICKER_SPIN_SVG;
    stickerPop.setAttribute('data-state', 'thinking');
  }
  /// `sticker` 态：URL 白名单复用 `bubbleUrlAllowed`（https / 本机 loopback /
  /// lunac-asset）；外链图 `referrerPolicy = 'no-referrer'`，加载失败静默收起。
  /// 块 ⑤：不再启动任何独立倒计时 —— 展示后立刻交给统一隐藏状态机
  /// `galReconcileHide()`：语音还在播（`ttsSpeaking`）或文字还在打（`typing` /
  /// `streaming`）时表情包常驻，等锁全部释放再与 `#galBox` 同步淡出。
  /// `turnSeq` 与当前回合不符（迟到的旧回合贴纸）直接丢弃。
  function stickerPopSticker(url, alt, turnSeq) {
    if (!bubbleUrlAllowed(url)) return false;
    var seq = Number(turnSeq);
    if (!isFinite(seq) || seq <= 0) seq = galCurrentTurnSeq();
    if (seq !== galCurrentTurnSeq()) return false;
    stickerPopClearTimer();
    stickerPopClearBody();
    var img = document.createElement('img');
    img.alt = String(alt == null ? '' : alt).trim();
    img.decoding = 'async';
    img.loading = 'eager';
    try { img.referrerPolicy = 'no-referrer'; } catch (e) {}
    img.onerror = function () { stickerPopHide(); };
    // 波次 2：外网贴纸走本机代理（Magic Bytes / SSRF 校验），本机资源直连。
    img.src = bubbleImageSrc(url);
    stickerPop.appendChild(img);
    stickerPop.classList.remove('gal-fade');
    stickerPop.setAttribute('data-state', 'sticker');
    // 6 把锁任意一把还握着 ⇒ 定时器不会真的跑完；全释放后与 `#galBox` 一起淡出。
    galReconcileHide();
    return true;
  }
  /// 只收「表情包」态，不动正在转的思考 SVG。
  function stickerPopClearSticker() {
    if (stickerPopState() === 'sticker') stickerPopHide();
  }
  // 锁 3：`#galBox` 与 `#stickerPop` 共享悬停锁（鼠标停在任一泡上都不许消失）。
  stickerPop.addEventListener('mouseenter', function () {
    galState.hoverSticker = true;
    galReconcileHide();
  });
  stickerPop.addEventListener('mouseleave', function () {
    galState.hoverSticker = false;
    galReconcileHide(2500);
  });
  // 点一下独立浮泡只收起它自己；`#galBox` 交给统一状态机继续走。
  stickerPop.addEventListener('click', function () {
    stickerPopHide();
    galReconcileHide();
  });
  /// 切片 W3：表情包统一落到 `#stickerPop`；`#galMedia` 永远留空（`:empty` 不占位）。
  function galSetMedia(mediaList) {
    var box = galMediaEl || $('galMedia');
    if (box) { while (box.firstChild) box.removeChild(box.firstChild); }
    var list = mediaList || [];
    if (!list.length) { stickerPopClearSticker(); return; }
    stickerPopSticker(list[0].url, list[0].alt);
  }
  function galPaint(text, cls) {
    var value = String(text == null ? '' : text);
    // 正文被清空 = 新一轮发言开始：恢复自动滚底，旧贴纸一并清掉。
    if (!value) { galState.pinned = true; galSetMedia([]); }
    galTextEl.textContent = value;
    galBox.className = galClass(cls);
    galScrollEnd();
  }
  function galClose() {
    galCancelType();
    galClearFade();
    galState.expanded = false;
    galState.streaming = false;
    galState.hasPendingCard = false;
    if (galState.chatOpen) closeChatBar();
    galState.chatOpen = false;
    galState.inputFocused = false;
    galBox.className = '';
    galTextEl.textContent = '';
    galSetMedia([]);
    galFileClear();
    stickerPopHide();
    galState.round.user = '';
    galState.round.answer = '';
  }
  /// 波次 2：`[SKIP]` 静默轮 —— 模型只回一个 `[SKIP]` 时一声不响地收摊：
  /// 不写正文、不弹 `#stickerPop`、不留可见历史。`turnSeq` 不符（迟到的旧回合）
  /// 直接返回 false，续不动新一轮的界面。
  window.__lunacPetGalSkipTurn = function (turnSeq) {
    var seq = Number(turnSeq);
    if (isFinite(seq) && seq > 0 && seq !== galCurrentTurnSeq()) return false;
    galState.streaming = false;
    galState.silentThinking = false;
    galState.round.answer = '';
    galState.round.user = '';
    galState.round.source = '';
    ttsTailParts = [];
    if (ttsTailTimer) { clearTimeout(ttsTailTimer); ttsTailTimer = 0; }
    stickerPopThinking(false);
    galClose();
    stickerPopHide();
    return true;
  };
  /// Slice Z2：标点微停顿系数（句末 1.8x，句中 1.4x），给 Galgame 一点呼吸感。
  function galTypePause(ch) {
    if (!ch) return 1;
    if ('。．.？！?!…'.indexOf(ch) >= 0) return 1.8;
    if ('，,、；;：:—'.indexOf(ch) >= 0) return 1.4;
    return 1;
  }
  /// Slice Z2：单字间隔。优先贴合语音时长，其次按控制台「打字速度」（字/秒）。
  function galTypeDelay(fullText, opts) {
    var len = String(fullText == null ? '' : fullText).length;
    var durationMs = opts && Number(opts.durationMs);
    if (isFinite(durationMs) && durationMs > 0 && len > 0) {
      // 切片 W3：单字间隔钳制在 45ms ~ 180ms（太快看不清、太慢像卡住）。
      return Math.max(45, Math.min(180, Math.round(durationMs / len)));
    }
    var charsPerSec = Number(cfg && cfg.speechRate);
    // 老滑杆（v1）是 1..4 档、默认 2 档：按 `4 × rate` 折算成字/秒（默认 2 档 = 8 字/秒）。
    if (isFinite(charsPerSec) && charsPerSec > 0 && charsPerSec <= 4) charsPerSec = charsPerSec * 4;
    if (!isFinite(charsPerSec) || charsPerSec <= 0) {
      var voiceSpeed = Number(cfg && cfg.voiceSpeed);
      if (cfg && cfg.voiceEnabled && isFinite(voiceSpeed) && voiceSpeed > 0) {
        charsPerSec = Math.round(165 / voiceSpeed);
      } else {
        charsPerSec = 8;
      }
    }
    if (!isFinite(charsPerSec) || charsPerSec <= 0) charsPerSec = 8;
    charsPerSec = Math.max(1, Math.min(16, charsPerSec));
    return Math.max(45, Math.min(180, Math.round(1000 / charsPerSec)));
  }
  /// 整段发言：逐字吐到回答框里；`opts.durationMs` 能让节奏严格贴合语音时长。
  function galType(text, opts, onDone) {
    galCancelType();
    var full = String(text == null ? '' : text);
    if (!full) {
      galPaint('', '');
      if (typeof onDone === 'function') onDone();
      return;
    }
    var delayMs = galTypeDelay(full, opts);
    galPaint('', '');
    galState.typing = {
      full: full, at: 0, delayMs: delayMs, startedAt: Date.now(),
      onDone: typeof onDone === 'function' ? onDone : null
    };
    (function tick() {
      var t = galState.typing;
      if (!t) { galState.timer = 0; return; }
      if (t.at >= t.full.length) {
        galState.timer = 0;
        galState.typing = null;
        galScrollEnd();
        if (t.onDone) t.onDone();
        return;
      }
      var ch = t.full.charAt(t.at);
      t.at += 1;
      galTextEl.textContent = t.full.slice(0, t.at);
      galScrollEnd();
      if (t.at >= t.full.length) {
        galState.timer = 0;
        galState.typing = null;
        if (t.onDone) t.onDone();
        return;
      }
      galState.timer = setTimeout(tick, Math.max(45, Math.min(180, Math.round(t.delayMs * galTypePause(ch)))));
    })();
  }
  /// Slice Z2：语音音频时长在打字途中才到达时，动态重算剩余字符的单字间隔。
  window.__lunacPetSyncVoiceDuration = function (durationMs) {
    var d = Number(durationMs);
    var t = galState.typing;
    if (!t || !galState.timer) return;
    if (!isFinite(d) || d <= 0) return;
    var remain = t.full.length - t.at;
    if (remain <= 0) return;
    var elapsed = Math.max(0, Date.now() - t.startedAt);
    var left = Math.max(0, d - elapsed);
    t.delayMs = Math.max(45, Math.min(180, Math.round((left || d) / remain)));
  };
  /// 经典 Galgame 点击快进：正在打字时点正文，立刻整句显示并触发 `onDone`。
  galTextEl.addEventListener('click', function () {
    var t = galState.typing;
    if (!t) return;
    galCancelType();
    galTextEl.textContent = t.full;
    galScrollEnd();
    if (t.onDone) t.onDone();
    // 切片 W3：补全全文后立刻进入统一隐藏状态机。
    galReconcileHide();
  });
  /// 一轮发言收尾：把 `{ personaId, user, answer }` 追加进该人格的会话文件。
  function galAppendSession() {
    var answer = String(galState.round.answer || '').trim();
    if (!answer) { return; }
    var body = { personaId: galPersonaId(), user: galState.round.user, answer: answer };
    galState.round.user = '';
    galState.round.answer = '';
    galState.round.source = '';
    try {
      fetch(petChatUrl('/api/pet/sessions/append'), {
        method: 'POST',
        headers: galAuthHeaders(),
        body: JSON.stringify(body)
      }).catch(function () {});
    } catch (e) {}
  }

  // ── Slice P1：主动反应统一入口 `galSay` ──────────────────────────────────
  // 无论「测试主动搭话」、真实主动事件，还是宿主发来的 `say` 消息，收到的文本
  // 都从这一条链路走：强制拉起 `#galBox`（旧顶部 `#bubble` 已经 `display:none`）、
  // 立刻写正文、轻微点头 + 眨眼微动作，10 秒后自动淡出。
  // 鼠标停在 `#galBox` 上时暂停倒计时，移出后重新开始。