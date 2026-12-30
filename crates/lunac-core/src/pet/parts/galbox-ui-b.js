  // ── 切片 W3：唯一隐藏调度源 `galReconcileHide(minBufferMs)`（6 锁状态机） ──
  var GAL_HIDE_MIN_MS = 4500;
  var GAL_HIDE_MAX_MS = 18000;
  var galFadeTimer = 0;
  var galFadeAt = 0;
  var galFadeSpan = 0;
  var galMeterEl = galBox.querySelector ? galBox.querySelector('#galMeter') : null;
  var galMeterRaf = 0;
  var galTtsTimer = 0;

  function galClearFade() {
    if (galFadeTimer) { clearTimeout(galFadeTimer); galFadeTimer = 0; }
    galFadeSpan = 0;
    galMeterStop();
  }
  /// 6 把锁：任意一把为 true ⇒ 立刻清空定时器、绝不消失。
  function galHideLocked() {
    if (galState.typing || galState.streaming) return true;
    if (galState.ttsSpeaking) return true;
    if (galState.hoverGal || galState.hoverSticker) return true;
    if (galState.chatOpen || galState.inputFocused) return true;
    if (galState.expanded) return true;
    if (galState.hasPendingCard) return true;
    return false;
  }
  /// 动态阅读时长：4.5s 保底、18s 封顶（3500 + 字数 × 140），再取调用方给的最小缓冲。
  function galHideDelay(textLen, minBufferMs) {
    var len = Number(textLen) || 0;
    var dynamic = Math.min(GAL_HIDE_MAX_MS, Math.max(GAL_HIDE_MIN_MS, 3500 + len * 140));
    return Math.max(Number(minBufferMs) || 0, dynamic);
  }
  /// 唯一调度源：清旧定时器 → 看 6 把锁 → 全释放才按正文长度起唯一隐藏定时器。
  function galReconcileHide(minBufferMs) {
    galClearFade();
    if (galHideLocked()) return;
    var textLen = String(galState.round.answer || galTextEl.textContent || '').length;
    galFadeSpan = galHideDelay(textLen, minBufferMs);
    galFadeAt = Date.now();
    galFadeTimer = setTimeout(function () {
      galFadeTimer = 0;
      galFadeSpan = 0;
      galMeterStop();
      if (galHideLocked()) return;
      galFadeOut();
    }, galFadeSpan);
    galMeterStart();
  }
  /// 倒计时微线（`#galMeter`，1.5px 极淡）：只在隐藏倒计时里走动，悬停即归零暂停。
  function galMeterStop() {
    if (galMeterRaf) { cancelAnimationFrame(galMeterRaf); galMeterRaf = 0; }
    if (galMeterEl) galMeterEl.style.width = '0px';
  }
  function galMeterTick() {
    galMeterRaf = 0;
    if (!galFadeTimer || !(galFadeSpan > 0)) { galMeterStop(); return; }
    var p = (Date.now() - galFadeAt) / galFadeSpan;
    if (p < 0) p = 0; else if (p > 1) p = 1;
    if (galMeterEl) galMeterEl.style.width = (p * 100).toFixed(1) + '%';
    if (p < 1) galMeterRaf = requestAnimationFrame(galMeterTick);
  }
  function galMeterStart() {
    if (!galMeterEl || galMeterRaf) return;
    galMeterRaf = requestAnimationFrame(galMeterTick);
  }
  /// 锁 2 安全上限兜底：
  ///   · 排队成功、还没收到 `tts-start`：`max(20000, 字数 × 550 + 8000)`，覆盖
  ///     ZipVoice / GPT-SoVITS 的合成耗时；
  ///   · 收到 `tts-start` 拿到实测 `durationMs`：重算为 `durationMs + 4000`。
  /// 收到静音指令时 `galReleaseTts()` 立即释放。
  function galArmTtsCap(textLen, durationMs) {
    if (galTtsTimer) { clearTimeout(galTtsTimer); galTtsTimer = 0; }
    var real = Number(durationMs);
    var ms = (isFinite(real) && real > 0)
      ? Math.round(real + 4000)
      : Math.max(20000, Math.round((Number(textLen) || 0) * 550 + 8000));
    galTtsTimer = setTimeout(function () {
      galTtsTimer = 0;
      galState.ttsSpeaking = false;
      galReconcileHide();
    }, ms);
  }
  function galReleaseTts() {
    if (galTtsTimer) { clearTimeout(galTtsTimer); galTtsTimer = 0; }
    galState.ttsSpeaking = false;
  }
  /// 到期：`#galBox` 与 `#stickerPop` 同步柔和淡出，然后一起收起。
  function galFadeOut() {
    var popShown = stickerPopState() !== 'hidden';
    if (!galBox.classList.contains('on') && !popShown) return;
    galBox.classList.add('gal-fade');
    if (popShown) stickerPop.classList.add('gal-fade');
    setTimeout(function () {
      galBox.classList.remove('gal-fade');
      stickerPop.classList.remove('gal-fade');
      galClose();
      stickerPopHide();
    }, 240);
  }
  // 锁 3：两泡共享悬停锁；鼠标移出时给 2500ms 缓冲。
  galBox.addEventListener('mouseenter', function () {
    galState.hoverGal = true;
    galReconcileHide();
  });
  galBox.addEventListener('mouseleave', function () {
    galState.hoverGal = false;
    galReconcileHide(2500);
  });
  // 锁 4：输入框聚焦（或还有草稿文字）时绝不自己藏起来。
  var galChatInput = $('chatIn');
  if (galChatInput) {
    galChatInput.addEventListener('focus', function () {
      galState.inputFocused = true;
      galReconcileHide();
    });
    galChatInput.addEventListener('blur', function () {
      if (String(galChatInput.value || '').trim()) return;
      galState.inputFocused = false;
      galReconcileHide();
    });
  }
  /// 轻微点头 + 眨眼微动作：借已有的「活体视线轻瞥」增量通道（写完自动回正，
  /// 不与引擎自己的呼吸 / 眨眼 / 动作打架）；没有 Live2D 引擎时静默跳过。
  function galNod() {
    if (typeof window.__lunacPetGlance !== 'function') return;
    try { window.__lunacPetGlance(0.5, 0.36); } catch (e) {}
  }
  /// 主动开口说话的唯一入口：返回 `false` 表示这次没有可显示的正文。
  /// Slice Z2：走打字机逐字吐字，吐完才交给统一隐藏状态机。
  function galSay(text, opts) {
    // 切片 S2：同时拆出正文与表情包贴纸（`![alt](url)`）。
    var split = bubbleSplitMedia(String(text == null ? '' : text));
    // 先同步执行表演指令（动作 / 热键 / 参数）再拿干净正文渲染与朗读。
    var line = petExtractAndRunPerformance(split.text);
    if (!line && !split.media.length) return false;
    // Slice H2：发言期间保持互动帧率（60 FPS），打完字再回落。
    if (typeof window.__lunacPetMarkInteract === 'function') window.__lunacPetMarkInteract();
    // 切片 W3：模型只发了表情包、纯文本为空 ⇒ 短路不弹空 `#galBox`，
    // 只独立弹出 `#stickerPop` 6 秒。
    if (!line && split.media.length) {
      galCancelType();
      galState.round.user = '';
      galState.round.source = 'proactive';
      galState.round.answer = '';
      stickerPopSticker(split.media[0].url, split.media[0].alt, STICKER_TTL_MS);
      return true;
    }
    // 整段发言不会再有 `say-done` 收尾：上一轮先落盘，本轮立刻写进回答框。
    galAppendSession();
    galCancelType();
    galClearFade();
    galOpen();
    galState.round.user = '';
    galState.round.source = 'proactive';
    galState.round.answer = line;
    galNod();
    galType(line, opts, function () { galReconcileHide(); });
    // 切片 W3：贴纸落到独立浮泡 `#stickerPop`（须在 `galType` 的 `galPaint('')` 之后）。
    galSetMedia(split.media);
    // 切片 S2：主动反应 / 兜底台词 100% 立刻落盘进当前人格会话历史。
    galAppendSession();
    // Slice H2：主动搭话 / 整句发言也自动朗读（后端按开关决定是否出声）。
    galSpeakText(line);
    return true;
  }

  // 钩住 `bubbleShow`：占位 / 报错 / 直接展示的文字也同步进回答框。
  var galBaseBubbleShow = bubbleShow;
  bubbleShow = function (text, cls) {
    galBaseBubbleShow(text, cls);
    var value = String(text == null ? '' : text);
    if (cls === 'thinking') {
      // 切片 W3：「思考中…」文字占位彻底移除 —— `#galBox` 一个字都不写。
      // 思考只由独立浮泡 `#stickerPop` 的线性旋转 SVG 表达，且主动反应
      // （silentThinking）全程静默：既不弹文字，也不弹旋转 SVG。
      if (!galState.silentThinking) stickerPopThinking(true);
      return;
    }
    if (cls === 'err') { galCancelType(); galPaint(value, 'err'); return; }
    if (value) { galCancelType(); galPaint(value, ''); }
  };

  // 钩住 `bubbleOn`：say / say-delta / say-done / say-media / say-error 全走这里。
  // X1：`say` 直接短路进 `galSay`，不再先喂旧的顶部气泡（`bubbleOn` 已被改写成
  // 统一的 `#galBox` 通路），一条消息只走一遍。
  var galBaseBubbleOn = bubbleOn;
  bubbleOn = function (m) {
    // 切片 W4：本轮收尾（say-done / say-error）时清掉残留的分支选择条并解锁。
    if (m && typeof m === 'object') {
      var branchEndType = String(m.type || '');
      if (branchEndType === 'say-done' || branchEndType === 'say-error') galBranchDropPending();
    }
    if (m && typeof m === 'object' && String(m.type || '') === 'say') {
      // Slice P1：整句发言统一从 `galSay` 走（主动事件 / 测试主动搭话同一条链路）。
      // 切片 S2：原文直接交给 `galSay`，由它同时拆出正文与表情包。
      if (!galSay(String(m.text == null ? '' : m.text), { durationMs: m.durationMs })) {
        galOpen(); galCancelType(); galPaint('', '');
      }
      return;
    }
    if (m && typeof m === 'object' && String(m.type || '') === 'tts-start') {
      // Slice Z2：朗读开始 —— 正在打字的话贴合语音时长，并在朗读期间冻住自动隐藏。
      // 切片 W3：锁 2 按实测时长重算安全兜底 `durationMs + 4000`。
      var ttsRealMs = Number(m.durationMs);
      galState.ttsSpeaking = true;
      galArmTtsCap(
        galState.round.answer.length || String(galTextEl.textContent || '').length,
        ttsRealMs
      );
      if (typeof window.__lunacPetMarkInteract === 'function') window.__lunacPetMarkInteract();
      galReconcileHide();
      // 只有打字机还在推进时才需要按真实语音时长对齐语速。
      if (isFinite(ttsRealMs) && ttsRealMs > 0 && galState.typing && galState.timer
          && typeof window.__lunacPetSyncVoiceDuration === 'function') {
        window.__lunacPetSyncVoiceDuration(ttsRealMs);
      }
      // 首尾句接力兜底改为从 `tts-start` 收到后起算，避免合成期间误触发抢麦。
      if (ttsTailParts.length) {
        galArmTtsTail(galCurrentTurnSeq(), ttsRealMs);
      }
      return;
    }
    if (m && typeof m === 'object' && String(m.type || '') === 'tts-done') {
      if (ttsTailParts.length > 0) {
        // 还有后续段要接力：保持 `ttsSpeaking = true`，下一段由
        // `chat-bridge-a.js` 回调 `__lunacPetGalTtsDone` 送出。
        return;
      }
      galReleaseTts();
      galReconcileHide(2500);
      return;
    }
    galBaseBubbleOn(m);
    if (!m || typeof m !== 'object') { return; }
    var type = String(m.type || '');
    if (type === 'say-delta') {
      var delta = String(m.text == null ? '' : m.text);
      if (!delta) { return; }
      if (typeof window.__lunacPetMarkInteract === 'function') window.__lunacPetMarkInteract();
      galCancelType();
      // 锁 1：流式输出期间绝不自动隐藏；首字到达即撤掉思考旋转 SVG。
      galState.streaming = true;
      stickerPopThinking(false);
      galReconcileHide();
      galState.round.answer += delta;
      galOpen();
      // 流式输出期间隐藏表演标签（含尚未闭合的尾巴），收尾时再统一剥离。
      galPaint(petStripPerformanceTags(galState.round.answer), '');
      return;
    }
    if (type === 'say-done') {
      var rawAnswerText = String(galState.round.answer || '');
      galState.streaming = false;
      galState.silentThinking = false;
      if (!rawAnswerText.trim()) { galReconcileHide(); return; }
      // 切片 S2：收尾时把正文里的 `![alt](url)` 抽出来，正文进 `#galText`。
      var doneSplit = bubbleSplitMedia(rawAnswerText);
      var answerText = petExtractAndRunPerformance(doneSplit.text);
      galCancelType();
      // 切片 W3：只有表情包、正文为空 ⇒ 不弹空 `#galBox`，只独立弹出 `#stickerPop`。
      if (!answerText && doneSplit.media.length) {
        galClose();
        stickerPopSticker(doneSplit.media[0].url, doneSplit.media[0].alt, STICKER_TTL_MS);
        return;
      }
      galState.round.answer = answerText;
      galPaint(answerText, '');
      // 切片 W3：贴纸落到独立浮泡 `#stickerPop`（`#galMedia` 永久留空）。
      galSetMedia(doneSplit.media);
      // Slice H2：AI 对话回复收尾 ⇒ 自动朗读整段回答（须在 `galAppendSession`
      // 把 `round.answer` 清空之前取出来）。
      galSpeakText(answerText);
      galAppendSession();
      galReconcileHide();
      return;
    }
    if (type === 'say-media') {
      // 切片 S2：`say-media` 同时兼容结构化 `m.url` 与正文里的 `![alt](url)`。
      var mediaSplit = bubbleSplitMedia(String(m.text == null ? '' : m.text));
      var mediaText = mediaSplit.text;
      var mediaList = mediaSplit.media.slice();
      if (m.url) mediaList.unshift({ url: String(m.url), alt: String(m.alt == null ? '' : m.alt) });
      galCancelType();
      galState.streaming = false;
      // 切片 W3：只有表情包、纯文本为空 ⇒ 短路不弹空 `#galBox`，
      // 只独立弹出 `#stickerPop` 6 秒。
      if (!mediaText && mediaList.length) {
        galClearFade();
        galState.round.answer = '';
        stickerPopSticker(mediaList[0].url, mediaList[0].alt, STICKER_TTL_MS);
        return;
      }
      galClearFade();
      galOpen();
      galState.round.answer = mediaText;
      galAppendSession();
      galType(mediaText, { durationMs: m.durationMs }, function () { galReconcileHide(); });
      // 切片 W3：贴纸落到独立浮泡 `#stickerPop`（须在打字机清屏之后）。
      galSetMedia(mediaList);
      return;
    }
    if (type === 'say-error') {
      galCancelType();
      galState.streaming = false;
      galState.silentThinking = false;
      // 报错必须立即掐掉思考旋转 SVG，绝不让转圈卡死在屏幕上。
      stickerPopThinking(false);
      galOpen();
      galPaint(String(m.text == null ? '出错了' : m.text), 'err');
      galState.round.answer = '';
      galReconcileHide(6000);
      return;
    }
  };

  // ── 切片 W4：Galgame 分支选择条 `#galBranchBar`（`AskUserQuestion` 控制请求）──
  // `control_request` 一进来就弹出：题干 + 最多 4 个选项胶囊（`1`–`4` 序号徽标）+
  // 「自己输入…」。选择前 `galState.hasPendingCard = true` 锁死 6 锁状态机。
  var GAL_BRANCH_MAX = 4;
  var galBranchBar = document.createElement('div');
  galBranchBar.id = 'galBranchBar';
  galBranchBar.setAttribute('role', 'dialog');
  galBranchBar.setAttribute('aria-label', '选择一个回答');
  galBranchBar.innerHTML = '<div id="galBranchAsk"></div><div id="galBranchList"></div>';
  document.body.appendChild(galBranchBar);
  var galBranchAskEl = galBranchBar.querySelector('#galBranchAsk');
  var galBranchListEl = galBranchBar.querySelector('#galBranchList');
  var galBranch = {
    open: false, custom: false, focusAsked: false,
    requestId: '', questions: [], question: '', options: []
  };
  /// 清空 DOM 与状态，但不动焦点豁免（内部复位用）。
  function galBranchReset() {
    if (galBranchAskEl) { galBranchAskEl.textContent = ''; galBranchAskEl.style.display = ''; }
    if (galBranchListEl) {
      while (galBranchListEl.firstChild) galBranchListEl.removeChild(galBranchListEl.firstChild);
    }
    galBranchBar.classList.remove('on');
    galBranchBar.style.bottom = '';
    galBranch.open = false;
    galBranch.custom = false;
    galBranch.requestId = '';
    galBranch.questions = [];
    galBranch.question = '';
    galBranch.options = [];
  }
  /// 只回收我们自己借来的窗口焦点豁免：`#chatbar` 还开着时绝不动。
  function galBranchReleaseFocus() {
    if (!galBranch.focusAsked) return;
    galBranch.focusAsked = false;
    var bar = $('chatbar');
    if (bar && bar.classList.contains('on')) return;
    post({ type: 'chat-close' });
  }
  /// 关闭选择条：清 DOM + 归还焦点豁免（`hasPendingCard` 由调用方按语义释放）。
  function galBranchHide() {
    galBranchReset();
    galBranchReleaseFocus();
  }
  /// 本轮结束 / 出错 / 手动停止：清掉残留选择条并释放 `hasPendingCard`。
  function galBranchDropPending() {
    if (galBranch.open || galBranch.custom) galBranchHide();
    galState.hasPendingCard = false;
  }
  /// 锚定在 `#galBox` 正上方 8px：盒子高度随正文浮动，所以每次弹出都实测一次。
  function galBranchAnchor() {
    var rect = galBox.getBoundingClientRect();
    var bottom = window.innerHeight - rect.top + 8;
    if (!(bottom > 8)) bottom = 8;
    galBranchBar.style.bottom = Math.round(bottom) + 'px';
  }
  function galBranchPost(payload) {
    try {
      fetch(petChatUrl('/api/agent/pet/send'), {
        method: 'POST',
        headers: galAuthHeaders(),
        body: JSON.stringify(payload)
      }).catch(function () {});
    } catch (e) {}
  }
  /// 提交回答：`control_response` 的 `updatedInput.answers` 按题干回填所选 label。
  function galBranchSubmit(value) {
    var text = String(value == null ? '' : value).trim();
    if (!text) return;
    var requestId = galBranch.requestId;
    var questions = galBranch.questions.slice();
    var question = galBranch.question;
    galBranchHide();
    galState.hasPendingCard = false;
    galReconcileHide(2500);
    if (!requestId) return;
    var answers = {};
    if (question) answers[question] = text;
    galBranchPost({
      type: 'control_response',
      response: {
        subtype: 'success',
        request_id: requestId,
        response: { behavior: 'allow', updatedInput: { questions: questions, answers: answers } }
      }
    });
  }
  /// `Escape`：拒绝这次选择（同样回 `control_response`，模型可继续把话说完）。
  function galBranchReject() {
    var requestId = galBranch.requestId;
    galBranchHide();
    galState.hasPendingCard = false;
    galReconcileHide(2500);
    if (!requestId) return;
    galBranchPost({
      type: 'control_response',
      response: {
        subtype: 'success',
        request_id: requestId,
        response: { behavior: 'deny', message: '用户取消了这次选择' }
      }
    });
  }
  /// 「自己输入…」：收起选择条、展开 `#chatbar`，回车提交的文本算作自定义回答。
  function galBranchCustom() {
    if (!galBranch.open) return;
    galBranch.custom = true;
    galBranchBar.classList.remove('on');
    openChatBar();
    galReconcileHide();
  }
  function galBranchOptionButton(key, label, desc, custom) {
    var btn = document.createElement('button');
    btn.type = 'button';
    btn.setAttribute('data-branch-key', String(key == null ? '' : key));
    if (custom) btn.className = 'gal-branch-custom';
    if (key) {
      var badge = document.createElement('span');
      badge.className = 'gal-branch-key';
      badge.textContent = String(key);
      btn.appendChild(badge);
    }
    var body = document.createElement('span');
    body.className = 'gal-branch-label';
    body.textContent = String(label == null ? '' : label);
    if (desc) {
      var sub = document.createElement('span');
      sub.className = 'gal-branch-desc';
      sub.textContent = String(desc);
      body.appendChild(sub);
    }
    btn.appendChild(body);
    btn.addEventListener('click', function () {
      if (custom) { galBranchCustom(); return; }
      galBranchSubmit(label);
    });
    return btn;
  }
  /// 弹出选择条：`requestId` 与 `questions` 取自 `control_request` 帧。
  function galBranchOpen(requestId, questions) {
    galBranchHide();
    var src = Array.isArray(questions) ? questions : [];
    var list = [];
    for (var i = 0; i < src.length; i++) {
      if (src[i] && typeof src[i] === 'object') list.push(src[i]);
    }
    var q = list[0] || {};
    var ask = String(q.question == null ? '' : q.question).trim();
    var options = Array.isArray(q.options) ? q.options : [];
    galBranch.open = true;
    galBranch.custom = false;
    galBranch.requestId = String(requestId == null ? '' : requestId);
    galBranch.questions = src.slice();
    galBranch.question = ask;
    galBranchAskEl.textContent = ask;
    galBranchAskEl.style.display = ask ? '' : 'none';
    for (var j = 0; j < options.length && galBranch.options.length < GAL_BRANCH_MAX; j++) {
      var opt = options[j] || {};
      var label = String(opt.label == null ? '' : opt.label).trim();
      if (!label) continue;
      var desc = String(opt.description == null ? '' : opt.description).trim();
      galBranch.options.push({ label: label, description: desc });
      galBranchListEl.appendChild(galBranchOptionButton(String(galBranch.options.length), label, desc, false));
    }
    galBranchListEl.appendChild(galBranchOptionButton('', '自己输入…', '', true));
    galBranchAnchor();
    galBranchBar.classList.add('on');
    // 锁 6：选择条打开期间 `#galBox` 与选择条都绝不自动消失。
    galState.hasPendingCard = true;
    galReconcileHide();
    if (!galState.chatOpen && !galState.inputFocused) {
      // 穿透态下点不到：临时向宿主要一次窗口焦点 / 解除穿透，选完由 `galBranchReleaseFocus` 归还。
      galBranch.focusAsked = true;
      post({ type: 'chat-focus' });
    }
  }
  // 快捷键：数字 1–4 直接选中对应选项，`Escape` 取消（焦点在输入框里时让给输入框）。
  window.addEventListener('keydown', function (ev) {
    if (!galBranch.open) return;
    var target = ev.target;
    var tag = target && target.tagName ? String(target.tagName).toUpperCase() : '';
    if (tag === 'INPUT' || tag === 'TEXTAREA' || (target && target.isContentEditable)) return;
    var key = String(ev.key == null ? '' : ev.key);
    if (key === 'Escape') { ev.preventDefault(); galBranchReject(); return; }
    var idx = '1234'.indexOf(key);
    if (idx < 0 || idx >= galBranch.options.length) return;
    ev.preventDefault();
    galBranchSubmit(galBranch.options[idx].label);
  }, true);
  window.addEventListener('resize', function () {
    if (galBranch.open) galBranchAnchor();
  });
  // 自定义回答：`#chatbar` 回车提交的文本直接当成本次分支选择。
  var galBaseSendChatLine = sendChatLine;
  sendChatLine = function () {
    if (galBranch.open && galBranch.custom) {
      var input = $('chatIn');
      var value = input ? String(input.value || '').trim() : '';
      if (!value) return;
      if (input) input.value = '';
      galBranch.custom = false;
      var bar = $('chatbar');
      if (bar && bar.classList.contains('on')) closeChatBar();
      galBranchSubmit(value);
      return;
    }
    return galBaseSendChatLine.apply(this, arguments);
  };

  // ── 切片 W4：`SendUserFile` 紧凑文件胶囊（`#galFileBox`）──────────────────
  var GAL_FILE_ROUTE = { open: '/api/core/fs/open', reveal: '/api/core/fs/reveal' };
  var GAL_FILE_ICON_SVG = '<svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M4 1.8h5l3 3v9.4H4z"/><path d="M9 1.8V4.8h3"/></svg>';
  var galFileKey = '';
  function galFileClear() {
    galFileKey = '';
    if (!galFileEl) return;
    galFileEl.classList.remove('on');
    while (galFileEl.firstChild) galFileEl.removeChild(galFileEl.firstChild);
  }
  function galFileBaseName(path) {
    var text = String(path == null ? '' : path).replace(/[\\/]+$/, '');
    var cut = Math.max(text.lastIndexOf('/'), text.lastIndexOf('\\'));
    return cut >= 0 ? text.slice(cut + 1) : text;
  }
  function galFilePost(path, route) {
    try {
      fetch(petChatUrl(route), {
        method: 'POST',
        headers: galAuthHeaders(),
        body: JSON.stringify({ path: path })
      }).catch(function () {});
    } catch (e) {}
  }
  function galFileShow(path, note) {
    var key = String(path == null ? '' : path).trim();
    if (!key || !galFileEl) return;
    if (galFileKey === key && galFileEl.classList.contains('on')) return;
    galFileClear();
    galFileKey = key;
    var icon = document.createElement('span');
    icon.id = 'galFileIcon';
    icon.setAttribute('aria-hidden', 'true');
    icon.innerHTML = GAL_FILE_ICON_SVG;
    galFileEl.appendChild(icon);
    var meta = document.createElement('div');
    meta.id = 'galFileMeta';
    var nameEl = document.createElement('div');
    nameEl.id = 'galFileName';
    nameEl.textContent = galFileBaseName(key);
    nameEl.title = key;
    meta.appendChild(nameEl);
    if (note) {
      var noteEl = document.createElement('div');
      noteEl.id = 'galFileNote';
      noteEl.textContent = String(note);
      meta.appendChild(noteEl);
    }
    galFileEl.appendChild(meta);
    var openBtn = document.createElement('button');
    openBtn.type = 'button';
    openBtn.textContent = '打开';
    openBtn.title = '打开文件';
    openBtn.addEventListener('click', function () { galFilePost(key, GAL_FILE_ROUTE.open); });
    galFileEl.appendChild(openBtn);
    var revealBtn = document.createElement('button');
    revealBtn.type = 'button';
    revealBtn.textContent = '在文件夹中显示';
    revealBtn.title = '在文件夹中显示';
    revealBtn.addEventListener('click', function () { galFilePost(key, GAL_FILE_ROUTE.reveal); });
    galFileEl.appendChild(revealBtn);
    galFileEl.classList.add('on');
    galOpen();
    galState.pinned = true;
    galReconcileHide();
  }
  /// 从 `assistant` 帧里挑出 `SendUserFile` 工具调用（名字大小写不敏感）。
  function galFileScan(frame) {
    var content = (frame && frame.message && frame.message.content) || null;
    if (!content || !content.length) return;
    for (var i = 0; i < content.length; i++) {
      var block = content[i];
      if (!block || typeof block !== 'object') continue;
      if (String(block.type || '') !== 'tool_use') continue;
      if (String(block.name || '').toLowerCase() !== 'senduserfile') continue;
      var input = (block.input && typeof block.input === 'object') ? block.input : {};
      var path = String(input.path || input.file_path || input.filePath || '').trim();
      if (!path) continue;
      var note = String(input.label || input.title || input.description || '').trim();
      galFileShow(path, note);
    }
  }

  // 钩住 `petChatFrame`：`AskUserQuestion` 控制请求 → 分支选择条；`assistant` 里的
  // `SendUserFile` → 文件胶囊。其余帧原样交给原来的实现。
  var galBaseChatFrame = petChatFrame;
  petChatFrame = function (frame) {
    if (frame && typeof frame === 'object') {
      var frameType = String(frame.type || '');
      if (frameType === 'control_request') {
        var req = (frame.request && typeof frame.request === 'object') ? frame.request : {};
        if (String(req.tool_name || '') === 'AskUserQuestion') {
          // 首字超时立刻撤掉：这轮在等用户选择，不算「没回音」。
          petChatClearTimeout();
          var reqInput = (req.input && typeof req.input === 'object') ? req.input : {};
          galBranchOpen(frame.request_id, reqInput.questions || []);
          return;
        }
      } else if (frameType === 'assistant') {
        galFileScan(frame);
      }
    }
    return galBaseChatFrame.apply(this, arguments);
  };

  // 记下用户这一轮的提问，收尾时与回答一起落盘。
  var galBaseChat = window.__lunacPetAgentChat;
  if (typeof galBaseChat === 'function') {
    window.__lunacPetAgentChat = function (text, opts) {
      // 切片 W3：主动反应走 `silentThinking: true` —— 模型思考期间完全静默。
      galState.silentThinking = !!(opts && opts.silentThinking === true);
      galState.streaming = false;
      // 切片 W4：新一轮对话开始 ⇒ 上一轮的文件胶囊即时清空。
      galFileClear();
      if (opts && opts.internalUser === true) {
        // 切片 W4：结构化触碰事件绝不把原始 `[PET_EVENT]` JSON 写进用户对话历史。
        galState.round.user = '';
        galState.round.source = 'touch:' + String((opts && opts.touchZone) || '');
      } else if (opts && opts.internal === true) {
        // 切片 S2：内部结构化看屏提示词绝不作为「我」的用户消息写进历史。
        galState.round.user = '';
        galState.round.source = 'proactive';
      } else {
        galState.round.user = String(text == null ? '' : text).trim();
        galState.round.source = 'user';
      }
      galState.round.answer = '';
      return galBaseChat.apply(this, arguments);
    };
  }

  galReplyBtn.addEventListener('click', function () {
    var bar = $('chatbar');
    if (bar && bar.classList.contains('on')) closeChatBar();
    else openChatBar();
  });
  galExpandBtn.addEventListener('click', function () {
    galState.expanded = !galState.expanded;
    galBox.classList.toggle('expanded', galState.expanded);
    galExpandBtn.setAttribute('aria-pressed', galState.expanded ? 'true' : 'false');
    galExpandBtn.title = galState.expanded ? '收起阅读区' : '展开 / 收起阅读区';
    galSyncFade();
    // 锁 5：展开阅读区期间不隐藏（展开即清零倒计时）。
    galReconcileHide();
  });
  // 输入栏就住在 `#galBox` 里：开合时同步盒子的开合与那根 1px 分割线。
  var galBaseOpenChatBar = openChatBar;
  openChatBar = function () {
    galOpen();
    galState.chatOpen = true;
    galBox.classList.add('chat-open');
    galReconcileHide();
    return galBaseOpenChatBar.apply(this, arguments);
  };
  var galBaseCloseChatBar = closeChatBar;
  closeChatBar = function () {
    galState.chatOpen = false;
    galState.inputFocused = false;
    galBox.classList.remove('chat-open');
    var ret = galBaseCloseChatBar.apply(this, arguments);
    // 切片 W4：自定义回答输入到一半收起输入栏 ⇒ 退回分支选择条，锁不释放。
    if (galBranch.open && galBranch.custom) {
      galBranch.custom = false;
      galBranchBar.classList.add('on');
      galBranchAnchor();
      galReconcileHide();
      return ret;
    }
    // 输入栏收起来后如果盒子还开着，重新走统一隐藏状态机。
    if (galBox.classList.contains('on')) galReconcileHide();
    return ret;
  };
  // 手动点 `×`：`#galBox` 与 `#stickerPop` 同步收起。
  galCloseBtn.addEventListener('click', function () {
    galClose();
    stickerPopHide();
  });
  window.__lunacPetSetGalName = function (name) {
    var label = String(name == null ? '' : name).trim();
    if (label) galNameEl.textContent = label;
  };
