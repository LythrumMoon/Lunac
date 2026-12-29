  // ── Pet V4 切片 C-2 / CSS-2：纯 CSS 对话框皮肤（`#galBox`）+ 5 区域点击参数联动 ──
  // 皮肤配置走 daemon 的 `GET /api/pet/ui-skin`：`{ ok, skin }`。CSS-2 起不再画图片
  // 九宫格，改成一整套纯 CSS 变量式皮肤：`preset` + `bgColor` / `borderColor` /
  // `textColor` / `nameColor` + `radius` / `blur` / `opacity` + `customCss`；
  // 旧字段（`frameImage` / `imagePath` / `sliceTop…` / `padding`）照旧被容错解析，
  // 只是不再参与渲染 —— 老配置既不会报错，也不会把新的纯 CSS 皮肤冲掉。
  var uiSkinProps = [
    'background', 'backgroundColor', 'backgroundImage', 'backgroundSize', 'backgroundRepeat',
    'backdropFilter', 'webkitBackdropFilter', 'boxShadow', 'border', 'borderStyle', 'borderColor',
    'borderWidth', 'borderImageSource', 'borderImageSlice', 'borderImageWidth',
    'borderImageRepeat', 'borderRadius', 'opacity', 'padding', 'boxSizing', 'color'
  ];
  /// 5 套同口径预设：id → 底色 / 边框 / 正文 / 名牌。浅底（sakura/parchment/glass）
  /// 一律配深色字，深底（obsidian/cyber）一律配浅色字，保证对比度不糊字。
  var UI_SKIN_PRESETS = {
    obsidian: { bgColor: '#14161c', borderColor: '#3a3f4b', textColor: '#f3f0ea', nameColor: '#cfc8bb' },
    sakura: { bgColor: '#fff1f5', borderColor: '#f2b6c8', textColor: '#4a2530', nameColor: '#c2567a' },
    parchment: { bgColor: '#f6ecd8', borderColor: '#d8c39a', textColor: '#3a2c1c', nameColor: '#9a6b2f' },
    glass: { bgColor: '#eef4ff', borderColor: '#b9cdf0', textColor: '#1a2740', nameColor: '#3b6ea8' },
    cyber: { bgColor: '#0b1020', borderColor: '#22d3ee', textColor: '#d6f6ff', nameColor: '#22d3ee' }
  };
  var UI_SKIN_CSS_ID = 'lunacPetCustomSkinCss';
  var uiSkinBlobUrl = '';
  var uiSkinSeq = 0;

  function uiSkinToken() {
    var token = '';
    try { token = petChatToken(); } catch (e) {}
    if (token) return token;
    // 宿主没注入 `__LUNAC_TOKEN_QS__` 时，页面地址上的 `?token=` 就是同一份回环令牌。
    try {
      var hit = /[?&]token=([^&#]*)/.exec(location.search || '');
      if (hit) token = decodeURIComponent(hit[1]);
    } catch (e) {}
    return token;
  }
  function uiSkinHeader() {
    var headers = {};
    var token = uiSkinToken();
    if (token) headers.Authorization = 'Bearer ' + token;
    return headers;
  }
  function uiSkinNum(raw, fallback, min, max) {
    var n = Number(raw);
    if (!isFinite(n)) n = fallback;
    if (!isFinite(n)) return fallback;
    if (n < min) n = min;
    if (n > max) n = max;
    return n;
  }
  /// 颜色归一化：`#rgb` / `#rrggbb` / `rgb(r,g,b)` 都收，认不出来退回预设值。
  function uiSkinHex(raw, fallback) {
    var s = String(raw == null ? '' : raw).trim();
    if (/^#[0-9a-f]{3}$/i.test(s)) {
      s = '#' + s.charAt(1) + s.charAt(1) + s.charAt(2) + s.charAt(2) + s.charAt(3) + s.charAt(3);
    }
    if (/^#[0-9a-f]{6}$/i.test(s)) return s.toLowerCase();
    var m = /^rgba?\(\s*(\d{1,3})\s*,\s*(\d{1,3})\s*,\s*(\d{1,3})/i.exec(s);
    if (m) {
      var hex = '#';
      for (var i = 1; i <= 3; i++) {
        var v = Math.max(0, Math.min(255, Math.round(Number(m[i]) || 0))).toString(16);
        hex += v.length < 2 ? '0' + v : v;
      }
      return hex;
    }
    return fallback;
  }
  /// `#rrggbb` + 透明度 → `rgba(r,g,b,a)`（底色 / 半透明边框、分割线、按钮都用它）。
  function uiSkinRgba(hex, alpha) {
    var h = uiSkinHex(hex, '#000000');
    var a = Number(alpha);
    if (!isFinite(a)) a = 1;
    if (a < 0) a = 0;
    if (a > 1) a = 1;
    return 'rgba(' + parseInt(h.slice(1, 3), 16) + ',' + parseInt(h.slice(3, 5), 16) +
      ',' + parseInt(h.slice(5, 7), 16) + ',' + a + ')';
  }
  /// 高级自定义 CSS 直接写进 `<style>`：先把 `</style>` 洗掉，防止提前闭合标签。
  function uiSkinSanitizeCss(raw) {
    return String(raw == null ? '' : raw).replace(/<\/style[^>]*>/gi, '');
  }
  function uiSkinNormalize(raw) {
    var src = raw && typeof raw === 'object' ? raw : {};
    if (src.skin && typeof src.skin === 'object') src = src.skin;
    var preset = String(src.preset || 'obsidian').trim().toLowerCase();
    if (!Object.prototype.hasOwnProperty.call(UI_SKIN_PRESETS, preset)) preset = 'obsidian';
    var base = UI_SKIN_PRESETS[preset];
    var radius = Math.round(uiSkinNum(src.radius, 14, 4, 24));
    var blur = Math.round(uiSkinNum(src.blur, 14, 0, 24));
    return {
      enabled: src.enabled === true,
      preset: preset,
      // 配色：先落 preset 默认值，再允许 `src` 逐项覆盖（非法值退回 preset）。
      bgColor: uiSkinHex(src.bgColor, base.bgColor),
      borderColor: uiSkinHex(src.borderColor, base.borderColor),
      textColor: uiSkinHex(src.textColor, base.textColor),
      nameColor: uiSkinHex(src.nameColor, base.nameColor),
      radius: radius,
      blur: blur,
      opacity: uiSkinNum(src.opacity, 0.88, 0.35, 1),
      customCss: String(src.customCss == null ? '' : src.customCss),
      // 旧九宫格字段（保留解析，只为老配置不报错；渲染已经不用它们）。
      imagePath: String(src.imagePath || src.frameImage || '').trim(),
      fitMode: src.fitMode === 'stretch' ? 'stretch' : 'nine-slice',
      sliceTop: Math.round(uiSkinNum(src.sliceTop, 36, 0, 240)),
      sliceRight: Math.round(uiSkinNum(src.sliceRight, 36, 0, 240)),
      sliceBottom: Math.round(uiSkinNum(src.sliceBottom, 36, 0, 240)),
      sliceLeft: Math.round(uiSkinNum(src.sliceLeft, 36, 0, 240)),
      paddingX: Math.round(uiSkinNum(src.paddingX, 18, 0, 80)),
      paddingY: Math.round(uiSkinNum(src.paddingY, 14, 0, 80)),
      tapReactionEnabled: src.tapReactionEnabled !== false,
      tapStrength: uiSkinNum(src.tapStrength, 1, 0, 2)
    };
  }
  function uiSkinDropBlob() {
    if (!uiSkinBlobUrl) return;
    // 旧皮肤的 blob: 不释放会一直占着内存（每换一次皮肤漏一张贴图）。
    try { URL.revokeObjectURL(uiSkinBlobUrl); } catch (e) {}
    uiSkinBlobUrl = '';
  }
  /// 自定义 CSS 的 `<style>` 标签（页面里只有一个，按需创建）。
  function uiSkinCssEl() {
    var el = document.getElementById(UI_SKIN_CSS_ID);
    if (!el) {
      el = document.createElement('style');
      el.id = UI_SKIN_CSS_ID;
      (document.head || document.documentElement).appendChild(el);
    }
    return el;
  }
  /// `#galBox` 里的名牌 / 正文 / 分割线 / 输入框 / 按钮（按钮既含顶栏也含输入栏）。
  function uiSkinPaintNodes() {
    var nodes = [galNameEl, galTextEl];
    var div = galBox.querySelector && galBox.querySelector('#galDivider');
    if (div) nodes.push(div);
    var chatIn = $('chatIn');
    if (chatIn) nodes.push(chatIn);
    var btns = galBox.querySelectorAll ? galBox.querySelectorAll('button') : [];
    for (var i = 0; i < btns.length; i++) nodes.push(btns[i]);
    return nodes;
  }
  function uiSkinWipeInline() {
    var s = galBox.style;
    for (var i = 0; i < uiSkinProps.length; i++) s[uiSkinProps[i]] = '';
    // 子元素的颜色 / 边框 / 底色全是皮肤写的内联值，一并清掉回到 `#galBox` 默认暗夜磨砂。
    var nodes = uiSkinPaintNodes();
    for (var n = 0; n < nodes.length; n++) {
      var st = nodes[n] && nodes[n].style;
      if (!st) continue;
      st.color = '';
      st.borderColor = '';
      st.backgroundColor = '';
      st.borderRadius = '';
    }
    var css = document.getElementById(UI_SKIN_CSS_ID);
    if (css) css.textContent = '';
  }
  // 切片 W3：三框统一皮肤变量源 —— 计算后的背景 / 边框 / 文字 / 名牌 / 圆角 /
  // 毛玻璃 / 阴影全部写进 `:root`，`#galBox` / `#chatbar` / `#stickerPop` 一起消费。
  var UI_SURFACE_VARS = [
    '--pet-surface-bg', '--pet-surface-border', '--pet-surface-text', '--pet-surface-name',
    '--pet-surface-radius', '--pet-surface-blur', '--pet-surface-shadow'
  ];
  /// 默认暗夜磨砂（与 head 里 `:root` 的默认值同口径）。
  function uiSkinSurfaceDefaults() {
    return {
      '--pet-surface-bg': 'rgba(20,22,28,0.92)',
      '--pet-surface-border': 'rgba(255,255,255,0.16)',
      '--pet-surface-text': 'rgba(243,240,234,0.96)',
      '--pet-surface-name': 'rgba(207,200,187,0.95)',
      '--pet-surface-radius': '14px',
      '--pet-surface-blur': 'blur(14px)',
      '--pet-surface-shadow': '0 8px 24px rgba(0,0,0,0.34)'
    };
  }
  function uiSkinWriteSurfaceVars(vars) {
    var root = document.documentElement;
    if (!root || !root.style || typeof root.style.setProperty !== 'function') return;
    for (var i = 0; i < UI_SURFACE_VARS.length; i++) {
      var key = UI_SURFACE_VARS[i];
      if (vars[key] === undefined) continue;
      root.style.setProperty(key, String(vars[key]));
    }
  }
  /// 恢复默认深色毛玻璃（`:root` 变量写回默认值），并释放上一张皮肤图的 blob:。
  function uiSkinClear() {
    uiSkinDropBlob();
    uiSkinWipeInline();
    uiSkinWriteSurfaceVars(uiSkinSurfaceDefaults());
  }
  /// CSS-2：纯 CSS 皮肤上色。底色用 `bgColor + opacity` 合成 rgba，边框 / 圆角 /
  /// 毛玻璃 / 文字色 / 名牌 / 阴影统一写进 `:root` 的 `--pet-surface-*`（三框共用），
  /// 子元素的细节色仍内联写死，最后把清洗过的 `customCss` 写进 `<style>` 立即生效。
  function uiSkinPaint(skin) {
    uiSkinWipeInline();
    uiSkinWriteSurfaceVars({
      '--pet-surface-bg': uiSkinRgba(skin.bgColor, skin.opacity),
      '--pet-surface-border': skin.borderColor,
      '--pet-surface-text': skin.textColor,
      '--pet-surface-name': skin.nameColor,
      '--pet-surface-radius': skin.radius + 'px',
      '--pet-surface-blur': skin.blur > 0 ? ('blur(' + skin.blur + 'px)') : 'none',
      '--pet-surface-shadow': '0 8px 24px rgba(0,0,0,0.34)'
    });
    if (galNameEl) galNameEl.style.color = skin.nameColor;
    if (galTextEl) galTextEl.style.color = skin.textColor;
    var chatIn = $('chatIn');
    if (chatIn) {
      chatIn.style.color = skin.textColor;
      chatIn.style.backgroundColor = uiSkinRgba(skin.textColor, 0.06);
      chatIn.style.borderColor = uiSkinRgba(skin.borderColor, 0.55);
    }
    var div = galBox.querySelector && galBox.querySelector('#galDivider');
    if (div) div.style.backgroundColor = uiSkinRgba(skin.textColor, 0.16);
    var btns = galBox.querySelectorAll ? galBox.querySelectorAll('button') : [];
    for (var i = 0; i < btns.length; i++) {
      var st = btns[i].style;
      st.color = skin.textColor;
      st.borderColor = uiSkinRgba(skin.borderColor, 0.6);
      st.backgroundColor = uiSkinRgba(skin.textColor, 0.08);
    }
    uiSkinCssEl().textContent = uiSkinSanitizeCss(skin.customCss);
  }
  function uiSkinApply(raw, seq) {
    var skin = uiSkinNormalize(raw);
    tapConfig(skin.tapReactionEnabled, skin.tapStrength);
    // 纯 CSS 皮肤：不需要再取任何贴图，同步上色即可（旧图片九宫格逻辑已下线）。
    if (!skin.enabled) { uiSkinClear(); return; }
    try { uiSkinPaint(skin); } catch (e) { uiSkinClear(); }
  }
  /// 拉一次皮肤配置。`payload` 是宿主消息里直接带来的皮肤对象（不带则回源 daemon）。
  function uiSkinReload(payload) {
    var seq = ++uiSkinSeq;
    var inline = !!payload && typeof payload === 'object' &&
      (payload.enabled !== undefined || payload.skin !== undefined ||
        payload.frameImage !== undefined || payload.imagePath !== undefined);
    if (inline) { uiSkinApply(payload, seq); return; }
    fetch(petChatUrl('/api/pet/ui-skin'), { headers: uiSkinHeader(), cache: 'no-store' }).then(function (res) {
      if (!res || !res.ok) throw new Error('ui-skin ' + (res && res.status));
      return res.json();
    }).then(function (data) {
      if (seq !== uiSkinSeq) return;
      uiSkinApply(data, seq);
    }).catch(function () {
      // 拉取失败（daemon 刚重启 / 当前宿主不提供该接口）：保留上一份已生效的皮肤与
      // 点击力度 —— 启动时本来就是这个默认态，一次网络抖动不该把用户刚应用好的配置冲掉。
    });
  }
  window.__lunacPetReloadUiSkin = function (payload) { uiSkinReload(payload); };

  // ── 5 区域点击参数弹簧阻尼联动（Tap-to-Parameter Physics）─────────────────
  // 轻点 Live2D 画布 → 按归一化坐标分到 5 个区域 → 给对应参数各记一条二阶弹簧；
  // 每帧 rAF 把弹簧当前位移以「增量」写进 coreModel（优先 `addParameterValueById`，
  // 退而求其次 `setParameterValueById` / `handle.setParameter` + 基值累加），静止归零。
  // 因为写的是增量，引擎自己的呼吸、眨眼、视线追踪、动作播放全都不受影响。
  var TAP_STIFFNESS = 130;
  var TAP_DAMPING = 13;
  var tapEnabled = true;
  var tapStrength = 1;
  var tap = { handleRef: null, core: null, mode: '', known: null, springs: {}, raf: 0, last: 0 };

  function tapConfig(enabled, strength) {
    tapEnabled = enabled !== false;
    var s = Number(strength);
    tapStrength = isFinite(s) ? Math.max(0, Math.min(2, s)) : 1;
    if (tapEnabled) return;
    // 关掉点击反应：还在衰减的增量立刻写回基值，再把弹簧清零停表。
    for (var id in tap.springs) {
      if (!Object.prototype.hasOwnProperty.call(tap.springs, id)) continue;
      var sp = tap.springs[id];
      if (sp.active) { tapResolve(); tapWrite(id, 0, sp); }
      sp.x = 0; sp.v = 0; sp.prev = 0; sp.addLast = null; sp.active = false;
    }
    if (tap.raf) { cancelAnimationFrame(tap.raf); tap.raf = 0; }
    tap.last = 0;
    touchSilence();
  }
  /// 找到持有 cubism 参数方法的 coreModel。引擎句柄不导出它时返回 null。
  function tapFindCoreModel(h) {
    if (!h) return null;
    var cands = [h.coreModel, h.live2dModel, h.model, h.cubismModel, h._model, h._coreModel];
    if (typeof h.getModel === 'function') { try { cands.push(h.getModel()); } catch (e) {} }
    for (var i = 0; i < cands.length; i++) {
      var c = cands[i];
      if (!c || typeof c !== 'object') continue;
      if (typeof c.addParameterValueById === 'function' || typeof c.setParameterValueById === 'function') return c;
      if (c.coreModel && (typeof c.coreModel.addParameterValueById === 'function' ||
          typeof c.coreModel.setParameterValueById === 'function')) return c.coreModel;
    }
    return null;
  }
  /// 解析当前模型的写入通道（换挂模型时自动重来）；返回 'add' / 'core-set' / 'handle-set' / ''。
  function tapResolve() {
    if (tap.handleRef === handle) return tap.mode;
    tap.handleRef = handle;
    tap.mode = '';
    tap.core = null;
    tap.known = null;
    // 换模型 / 卸模型：上一轮弹簧与已写增量都作废（新实例的基值不能带着旧偏移）。
    for (var id in tap.springs) {
      if (!Object.prototype.hasOwnProperty.call(tap.springs, id)) continue;
      var sp = tap.springs[id];
      sp.x = 0; sp.v = 0; sp.prev = 0; sp.addLast = null; sp.active = false;
    }
    if (!handle) return tap.mode;
    try {
      var ids = typeof handle.listCoreIds === 'function' ? handle.listCoreIds() : null;
      var list = ids && ids.parameters;
      if (Array.isArray(list) && list.length) {
        var map = {};
        for (var i = 0; i < list.length; i++) map[String(list[i])] = true;
        tap.known = map;
      }
    } catch (e) {}
    tap.core = tapFindCoreModel(handle);
    var core = tap.core;
    if (core && typeof core.addParameterValueById === 'function') tap.mode = 'add';
    else if (core && typeof core.setParameterValueById === 'function' &&
      typeof core.getParameterValueById === 'function') tap.mode = 'core-set';
    else if (typeof handle.getParameter === 'function' && typeof handle.setParameter === 'function') tap.mode = 'handle-set';
    return tap.mode;
  }
  /// 把 `delta`（纯增量）写进参数。
  function tapWrite(id, delta, sp) {
    var mode = tap.mode;
    if (!mode) return;
    if (tap.known && !tap.known[id]) return;
    var d = Number(delta) || 0;
    try {
      if (mode === 'add') {
        var core = tap.core;
        if (sp && typeof core.getParameterValueById === 'function') {
          var cur = Number(core.getParameterValueById(id));
          if (isFinite(cur)) {
            // 上一帧写进去的值还在 ⇒ 这引擎不会逐帧重置参数：先把自己上一份撤掉，
            // 否则每帧都在同一个值上继续加，参数会越漂越远。
            var mine = sp.addLast !== null && Math.abs(cur - sp.addLast) < 1e-4;
            if (mine && sp.prev) {
              core.addParameterValueById(id, -sp.prev);
              cur -= sp.prev;
            }
            core.addParameterValueById(id, d);
            sp.prev = d;
            sp.addLast = cur + d;
            return;
          }
        }
        core.addParameterValueById(id, d);
        if (sp) { sp.prev = d; sp.addLast = null; }
        return;
      }
      var isCoreSet = mode === 'core-set';
      var prev = sp ? Number(sp.prev) || 0 : 0;
      var curS = isCoreSet ? Number(tap.core.getParameterValueById(id)) : Number(handle.getParameter(id));
      if (!isFinite(curS)) return;
      // 基值里只把「上一帧自己写进去的那份」扣掉：写 `base + delta` 就是纯增量，
      // delta 归零时自动回到引擎自己的值。
      var base = curS;
      if (sp && sp.addLast !== null && Math.abs(curS - sp.addLast) < 1e-4) base = curS - prev;
      var next = base + d;
      if (isCoreSet) tap.core.setParameterValueById(id, next);
      else handle.setParameter(id, next);
      if (sp) { sp.prev = d; sp.addLast = next; }
    } catch (e) {}
  }
  function tapEnsureLoop() {
    if (tap.raf) return;
    tap.last = 0;
    tap.raf = requestAnimationFrame(tapTick);
  }

  // ── Slice B2：活体视线轻瞥（0 Token / 0 额外 rAF）───────────────────────
  // 挂在**已有**的 `tapTick` 每帧循环上：只在 1.8s 瞥视窗口内让循环保持存活，
  // 每次只写四个参数的**增量**（`ParamEyeBallX/Y` 幅度 0.75、`ParamAngleX/Y`
  // 幅度 ±10°）：先 1.1s 平滑瞥向目标方向，再 0.7s 平滑回正到 0，窗口结束即撤掉
  // 增量（delta 归零 ⇒ 参数回到引擎自己的值）。
  var GLANCE = window.__lunacPetGlanceState ||
    (window.__lunacPetGlanceState = { on: false, t0: 0, x: 0, y: 0, last: {}, addLast: {} });
  var GLANCE_HOLD_MS = 1100;
  var GLANCE_BACK_MS = 700;
  var GLANCE_TOTAL_MS = GLANCE_HOLD_MS + GLANCE_BACK_MS;
  function glanceEase(u) {
    u = u < 0 ? 0 : (u > 1 ? 1 : u);
    return u * u * (3 - 2 * u);
  }
  function glanceEnvelope(t) {
    if (t <= GLANCE_HOLD_MS) return glanceEase(t / 480);
    return 1 - glanceEase((t - GLANCE_HOLD_MS) / GLANCE_BACK_MS);
  }
  function glanceWrite(id, delta) {
    if (!handle || typeof handle.setParameter !== 'function') return;
    try {
      var prev = Number(GLANCE.last[id]) || 0;
      if (Math.abs(prev - delta) < 1e-5) return;
      var cur = typeof handle.getParameter === 'function' ? Number(handle.getParameter(id)) : NaN;
      if (!isFinite(cur)) return;
      // 只把「上一帧自己写进去的那份」扣掉：写 `base + delta` 就是纯增量。
      var base = cur;
      var lastAdd = GLANCE.addLast[id];
      if (lastAdd !== undefined && lastAdd !== null && Math.abs(cur - lastAdd) < 1e-4) base = cur - prev;
      var next = base + delta;
      handle.setParameter(id, next);
      GLANCE.last[id] = delta;
      GLANCE.addLast[id] = next;
    } catch (e) {}
  }
  function glanceApply(now) {
    if (!GLANCE.on) return false;
    if (!handle) { GLANCE.on = false; return false; }
    if (!(GLANCE.t0 > 0)) GLANCE.t0 = now;
    var t = now - GLANCE.t0;
    if (!isFinite(t) || t < 0) { GLANCE.t0 = now; t = 0; }
    if (t >= GLANCE_TOTAL_MS) {
      glanceWrite('ParamEyeBallX', 0);
      glanceWrite('ParamEyeBallY', 0);
      glanceWrite('ParamAngleX', 0);
      glanceWrite('ParamAngleY', 0);
      GLANCE.on = false;
      GLANCE.last = {};
      GLANCE.addLast = {};
      return false;
    }
    var env = glanceEnvelope(t);
    glanceWrite('ParamEyeBallX', 0.75 * GLANCE.x * env);
    glanceWrite('ParamEyeBallY', 0.75 * GLANCE.y * env);
    glanceWrite('ParamAngleX', 10 * GLANCE.x * env);
    glanceWrite('ParamAngleY', 10 * GLANCE.y * env);
    return true;
  }
  window.__lunacPetGlanceKick = function () { tapEnsureLoop(); };
  function tapTick(now) {
    tap.raf = 0;
    if (!handle) {
      // 模型被卸了：停表。弹簧留在原处，下次挂载时由 `tapResolve` 清掉。
      tap.handleRef = null;
      tap.last = 0;
      GLANCE.on = false;
      return;
    }
    tapResolve();
    var glanceOn = glanceApply(now);
    if ((!tapEnabled || !tap.mode) && !glanceOn) { tap.last = 0; return; }
    var last = tap.last || now;
    var dt = (now - last) / 1000;
    tap.last = now;
    if (!isFinite(dt) || dt <= 0) dt = 1 / 60;
    if (dt > 0.05) dt = 0.05;
    var active = 0;
    for (var id in tap.springs) {
      if (!Object.prototype.hasOwnProperty.call(tap.springs, id)) continue;
      var sp = tap.springs[id];
      if (!sp.active) continue;
      // 二阶弹簧阻尼：a = -k·x - c·v（欠阻尼，轻点后带一点回弹再归零）。
      var accel = -TAP_STIFFNESS * sp.x - TAP_DAMPING * sp.v;
      sp.v += accel * dt;
      sp.x += sp.v * dt;
      if (Math.abs(sp.x) < 0.0006 && Math.abs(sp.v) < 0.004) {
        sp.x = 0;
        sp.v = 0;
        sp.active = false;
        // 收尾：set 模式把基值原样写回（句柄支持 `clearParameter` 时直接摘掉 pin）。
        if (tap.mode === 'handle-set' && typeof handle.clearParameter === 'function') {
          try { handle.clearParameter(id); } catch (e) {}
        } else {
          tapWrite(id, 0, sp);
        }
        sp.prev = 0;
        sp.addLast = null;
        continue;
      }
      // 幅度上限：连点叠加不许把模型掰到正常范围之外太远。
      if (sp.cap && Math.abs(sp.x) > sp.cap) {
        sp.x = sp.x > 0 ? sp.cap : -sp.cap;
        sp.v *= 0.5;
      }
      tapWrite(id, sp.x, sp);
      active += 1;
    }
    if (active > 0 || glanceOn) tap.raf = requestAnimationFrame(tapTick);
    else tap.last = 0;
  }
  /// 5 个区域（自上而下按归一化 y 划分）各自对应的参数增量。
  function tapZoneImpulses(nx, ny, strength) {
    var list = [];
    // 以中线为轴的左右偏移（±1）；正好点在中线时也给个小方向，免得完全没反应。
    var sway = (nx - 0.5) * 2;
    if (sway >= 0) sway = Math.max(0.35, sway);
    else sway = Math.min(-0.35, sway);
    if (ny < 0.24) {
      // 头部：轻轻偏头 + 眯眼开心 + 脸红。
      list.push(['ParamAngleZ', 6 * sway * strength]);
      list.push(['ParamAngleY', 4 * strength]);
      list.push(['ParamEyeLSmile', 0.35 * strength]);
      list.push(['ParamEyeRSmile', 0.35 * strength]);
      list.push(['ParamCheek', 0.5 * strength]);
    } else if (ny < 0.42) {
      // 脸 / 脸颊：按左右偏头，眼珠瞄向点击处，轻哼一声。
      var side = nx < 0.5 ? -1 : 1;
      list.push(['ParamAngleX', 8 * side * strength]);
      list.push(['ParamEyeBallX', Math.max(-0.8, Math.min(0.8, (nx - 0.5) * 1.6 * strength))]);
      list.push(['ParamMouthOpenY', 0.3 * strength]);
    } else if (ny < 0.62) {
      // 肩 / 上身：左右轻晃 + 呼吸脉冲。
      list.push(['ParamBodyAngleX', 5 * sway * strength]);
      list.push(['ParamBodyAngleZ', 5 * sway * strength]);
      list.push(['ParamBreath', 0.3 * strength]);
    } else if (ny < 0.80) {
      // 腰腹 / 中下身：身体微缩 + 低头看。
      list.push(['ParamBodyAngleY', -3 * strength]);
      list.push(['ParamAngleY', -6 * strength]);
    } else {
      // 下摆 / 裙摆：摆动 + 轻微跳动感。
      list.push(['ParamBodyAngleZ', 9 * sway * strength]);
      list.push(['ParamBodyAngleX', 4 * sway * strength]);
      list.push(['ParamBodyAngleY', 2.5 * strength]);
      list.push(['ParamBreath', 0.25 * strength]);
    }
    return list;
  }