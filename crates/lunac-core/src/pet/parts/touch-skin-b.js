  // ── Pet V5 切片 5：两层类人触碰入口 ────────────────────────────────────────
  // 命中模型专属热区（`lunac-touch.json`）→ 直接播该模型绑定的真实动作 / 表情 / 台词；
  // 没命中 → 走第一层通用触碰物理（两段式轻点 / 连点升级）。
  function tapAt(nx, ny) {
    if (!tapEnabled || !handle) return false;
    if (tap.handleRef !== handle) touchTapResolve();
    if (!tap.mode) return false;
    if (!(tapStrength > 0)) return false;
    var now = touchNow();
    var zone = touchZoneAt(nx, ny);
    var region = touchRegionKey(nx, ny);
    var zoneKey = zone && zone.id ? zone.id : region;
    var zoneLabel = zone && zone.label ? zone.label : (TOUCH_ZONE_LABELS[region] || region);
    var key = zone && zone.id ? ('z:' + zone.id) : ('r:' + region + (nx < 0.5 ? '-l' : '-r'));
    var count = touchComboBump(key, now);
    var gesture = count >= 3 ? 'combo' : 'tap';
    // 0ms 即时物理层不变：热区动作 / 表情 / 参数照旧在这一帧立刻执行。
    var hitZone = false;
    var spoke = false;
    if (zone) {
      if (zone.combo3 && count >= 3) {
        TOUCH.combo = { key: '', count: 0, at: 0 };
        if (touchRunStep(zone.combo3, 'combo3')) {
          hitZone = true;
          spoke = touchStepHasSay(zone.combo3);
        }
        gesture = 'combo';
      }
      if (!hitZone && zone.tap && touchRunStep(zone.tap, 'tap')) {
        hitZone = true;
        spoke = touchStepHasSay(zone.tap);
      }
    }
    if (!hitZone) {
      if (count >= 3) {
        TOUCH.combo = { key: '', count: 0, at: 0 };
        touchPushGesture('combo', nx, ny, now);
      } else {
        touchPushGesture('tap', nx, ny, now);
      }
    }
    // 切片 W4：用户手动填了专属台词 ⇒ `touchRunStep` 已经 `touchSay` 过了；
    // 默认留空（无台词热区 / 通用触碰物理）不再硬编码固定台词，改发结构化触碰事件。
    if (!spoke) touchEventSchedule(zoneKey, zoneLabel, gesture, now);
    return true;
  }

  // 左键轻点 Live2D 画布：换算归一化坐标后触发对应区域的参数弹簧。
  // 画布由引擎动态插入，所以监听挂在 `#stage` 上再用 contains 判命中；
  // 拖拽（位移 > 5px / 已在拖窗）、Alt 拖形象与右键菜单都不算轻点。
  var tapDown = null;
  stage.addEventListener('mousedown', function (ev) {
    tapDown = null;
    if (ev.button !== 0 || ev.altKey) return;
    if (ev.target && ev.target.closest && ev.target.closest('.lp3-radial')) return;
    var l2d = $('l2d');
    if (!l2d || !ev.target || !l2d.contains(ev.target)) return;
    if (ev.target.closest && ev.target.closest('.resize-edge, #resize')) return;
    var box = (l2d.querySelector('canvas') || l2d).getBoundingClientRect();
    if (!box || box.width <= 0 || box.height <= 0) return;
    tapDown = { x: ev.clientX, y: ev.clientY, box: box };
  });
  // 捕获阶段先跑：此刻 `moved` / `winDrag` 还没被舞台自己的 mouseup 清掉。
  window.addEventListener('mouseup', function (ev) {
    var down = tapDown;
    tapDown = null;
    if (!down || ev.button !== 0) return;
    if (moved || winDrag) return;
    if (Math.abs(ev.clientX - down.x) + Math.abs(ev.clientY - down.y) > 5) return;
    var box = down.box;
    var nx = (ev.clientX - box.left) / box.width;
    var ny = (ev.clientY - box.top) / box.height;
    if (!isFinite(nx) || !isFinite(ny)) return;
    if (nx < 0) nx = 0; else if (nx > 1) nx = 1;
    if (ny < 0) ny = 0; else if (ny > 1) ny = 1;
    tapAt(nx, ny);
  }, true);

  // ── Pet V5 切片 5：两层类人触碰物理 ────────────────────────────────────────
  // 第一层（没有 `lunac-touch.json` 或没命中热区时自动生效）：按住轻抚 / 两段式
  // 轻点 / 连点升级；第二层（命中模型专属热区）：按手势直接播该模型绑定的真实
  // `motion` / `expression` / `params` / `say`。
  // 参数一律以「增量」交给同一个写入器（`tapWrite`）：每帧每个参数只写一次，
  // 不会和引擎自己的呼吸 / 眨眼 / 物理打架。
  var TOUCH_AREAS = {
    head: [0.28, 0.00, 0.44, 0.24],
    face: [0.30, 0.22, 0.40, 0.22],
    shoulder: [0.18, 0.42, 0.64, 0.18],
    body: [0.14, 0.58, 0.72, 0.40]
  };
  // 切片 C：轻抚只认模型头顶这一小条（原来 0.46 盖住整个上半身，按住拖窗会被
  // 轻抚吞掉）。其余身体 / 舞台区域按住左键移动超过 4px 直接进窗口拖动。
  var TOUCH_STROKE_REGION = 0.24;
  var TOUCH_COMBO_WINDOW = 2500;
  var TOUCH = {
    profile: { version: 1, zones: [] },
    seq: 0,
    handleRef: null,
    prm: {},
    active: [],
    combo: { key: '', count: 0, at: 0 },
    // 切片 W4：结构化触碰事件的防抖累加器（zone / label / gesture / count / at / sentAt）。
    ev: { zone: '', label: '', gesture: '', count: 0, at: 0, sentAt: 0 },
    stroke: {
      tracking: false, on: false, phase: 'idle', t0: 0, from: 0, ease: 0,
      x: 0, want: 0, nx0: 0, travel: 0, box: null, lastX: 0, zoneStep: null,
      // 切片 C：横向折返计数（只有来回轻抚才接管拖动）。
      dir: 0, flips: 0
    },
    raf: 0,
    last: 0
  };

  // ── 切片 W4：结构化触碰事件（去硬编码台词）────────────────────────────────
  // 0ms 即时物理层（弹簧 / 动作 / 表情 / 参数）照旧立刻执行；只有**没配 `step.say`**
  // 的触碰才改发一条结构化事件给 `pet` 槽位：1200ms 防抖累加 `count`，**35000ms**
  // 冷却（块 ④ 触摸降噪）+ 槽位非空闲 / 输入栏开着时跳过，避免打断正在进行的这一轮
  // 或刷屏。单次轻点永远只走本地物理层，绝不惊动大模型。
  var TOUCH_EVENT_DEBOUNCE_MS = 1200;
  var TOUCH_EVENT_COOLDOWN_MS = 35000;
  var TOUCH_ZONE_LABELS = { head: '头顶', face: '脸颊', shoulder: '肩膀', body: '身体' };
  var touchEventTimer = 0;
  function touchStepHasSay(step) {
    return !!(step && typeof step === 'object' && String(step.say == null ? '' : step.say).trim());
  }
  /// 块 ④ 触摸降噪：只有连点（combo ≥ 3）或抚摸（stroke）才够格触发 AI 搭话；
  /// 单次轻点的反馈全部由 0ms 本地物理层（弹簧 / 热区动作 / 表情 / 固定台词）给完。
  function touchShouldSpeak(gesture, count) {
    var g = String(gesture || '');
    if (g === 'stroke') return true;
    if (g === 'combo') return true;
    return Number(count) >= 3;
  }
  /// 记一次触碰：1.2s 内的连续轻点累加 `count`，安静满 1.2s 才真正发出去。
  function touchEventSchedule(zoneKey, zoneLabel, gesture, now) {
    var ev = TOUCH.ev;
    if (!ev.at || ev.zone !== zoneKey || now - ev.at > TOUCH_EVENT_DEBOUNCE_MS) {
      ev.zone = String(zoneKey || 'body');
      ev.count = 0;
    }
    ev.label = String(zoneLabel || ev.zone);
    ev.gesture = String(gesture || 'tap');
    ev.count += 1;
    ev.at = now;
    if (touchEventTimer) clearTimeout(touchEventTimer);
    touchEventTimer = setTimeout(touchEventFlush, TOUCH_EVENT_DEBOUNCE_MS);
  }
  function touchEventFlush() {
    touchEventTimer = 0;
    var ev = TOUCH.ev;
    var zone = String(ev.zone || '');
    var count = ev.count;
    if (!zone || !(count > 0)) return;
    var label = String(ev.label || TOUCH_ZONE_LABELS[zone] || zone);
    var gesture = String(ev.gesture || 'tap');
    ev.zone = ''; ev.label = ''; ev.gesture = ''; ev.count = 0; ev.at = 0;
    var now = touchNow();
    // 块 ④ 触摸降噪：单次轻点（combo < 3 且非抚摸）直接吞掉，不发任何模型请求。
    if (!touchShouldSpeak(gesture, count)) return;
    // 冷却：距上次真正发给模型不足 35 秒，或槽位非空闲 / 输入栏开着 ⇒ 跳过发送。
    if (ev.sentAt && now - ev.sentAt < TOUCH_EVENT_COOLDOWN_MS) return;
    if (petChatActive || petChatSource !== 'idle') return;
    ev.sentAt = now;
    touchEventSend(zone, label, gesture, count);
  }
  /// 结构化提示：一行 `[PET_EVENT]` JSON + 一句自然语言说明，走 `pet` 槽位。
  function touchEventSend(zone, label, gesture, count) {
    // 块 ④：降噪闸门在这里再兜一道（任何直调路径也休想让单次轻点打给大模型）。
    if (!touchShouldSpeak(gesture, count)) return;
    if (typeof window.__lunacPetAgentChat !== 'function') return;
    var line = '[PET_EVENT] ' + JSON.stringify({
      event: 'pet_touch', zone: zone, gesture: gesture, count: count
    });
    var prompt = line + '\n用户刚刚轻触了你的「' + label + '」（手势：' + gesture +
      '，连续 ' + count + ' 次）。请以当前人格用 1 句简短自然的话回应，' +
      '可搭配 [motion:...] / [param:...]，不要提及 JSON 或系统标签。';
    try {
      // 块 ④：触摸反应是最低优先级的静默回合 —— 强制静默思考，绝不锁手动输入框。
      window.__lunacPetAgentChat(prompt, {
        silentThinking: true, source: 'touch', internalUser: true, touchZone: label
      });
    } catch (e) {}
  }

  function touchNow() {
    try {
      if (window.performance && typeof performance.now === 'function') return performance.now();
    } catch (e) {}
    return Date.now();
  }
  function touchUnit(value) {
    return value < 0 ? 0 : (value > 1 ? 1 : value);
  }
  /// 缓入缓出（smoothstep）：回正与淡出都走它，不再有机械抖动。
  function touchSmooth(value) {
    var u = touchUnit(value);
    return u * u * (3 - 2 * u);
  }
  function touchAmp() {
    return tapStrength > 0 ? tapStrength : 0;
  }
  function touchAdd(map, id, amp) {
    if (!isFinite(amp) || Math.abs(amp) < 0.0004) return;
    map[id] = (map[id] || 0) + amp;
  }
  function touchRegionKey(nx, ny) {
    if (ny < 0.24) return 'head';
    if (ny < 0.42) return 'face';
    if (ny < 0.62) return 'shoulder';
    return 'body';
  }
  function touchInRect(rect, nx, ny) {
    if (!rect || rect.length < 4) return false;
    var x = Number(rect[0]), y = Number(rect[1]);
    var w = Number(rect[2]), h = Number(rect[3]);
    if (!isFinite(x) || !isFinite(y) || !isFinite(w) || !isFinite(h)) return false;
    return nx >= x && nx <= x + w && ny >= y && ny <= y + h;
  }

  // ── 第二层：模型专属触碰规范（`lunac-touch.json`）────────────────────────
  function touchStepNormalize(raw, keys) {
    if (!raw || typeof raw !== 'object') return null;
    var out = {};
    var any = false;
    for (var i = 0; i < keys.length; i++) {
      var key = keys[i];
      if (key === 'params') {
        var src = raw.params;
        if (!src || typeof src !== 'object') continue;
        var params = {};
        var count = 0;
        for (var id in src) {
          if (!Object.prototype.hasOwnProperty.call(src, id)) continue;
          var value = Number(src[id]);
          if (!isFinite(value)) continue;
          params[id] = value;
          count += 1;
        }
        if (count) { out.params = params; any = true; }
        continue;
      }
      if (key === 'followCursor') {
        if (raw.followCursor === true) { out.followCursor = true; any = true; }
        continue;
      }
      var text = String(raw[key] == null ? '' : raw[key]).trim();
      if (text) { out[key] = text; any = true; }
    }
    return any ? out : null;
  }
  function touchProfileNormalize(raw) {
    var src = raw && typeof raw === 'object' ? raw : {};
    if (src.profile && typeof src.profile === 'object') src = src.profile;
    var zones = Array.isArray(src.zones) ? src.zones : [];
    var out = [];
    for (var i = 0; i < zones.length && out.length < 48; i++) {
      var z = zones[i];
      if (!z || typeof z !== 'object') continue;
      var id = String(z.id == null ? '' : z.id).trim() || ('zone-' + (out.length + 1));
      var rect = Array.isArray(z.rect) ? z.rect : [];
      out.push({
        id: id,
        label: String(z.label == null ? '' : z.label).trim() || id,
        hitArea: String(z.hitArea == null ? '' : z.hitArea).trim(),
        rect: [
          uiSkinNum(rect[0], 0.3, 0, 1),
          uiSkinNum(rect[1], 0, 0, 1),
          uiSkinNum(rect[2], 0.4, 0.02, 1),
          uiSkinNum(rect[3], 0.24, 0.02, 1)
        ],
        tap: touchStepNormalize(z.tap, ['motion', 'expression', 'params', 'say']),
        stroke: touchStepNormalize(z.stroke, ['say', 'expression', 'params', 'followCursor']),
        combo3: touchStepNormalize(z.combo3, ['motion', 'expression', 'say'])
      });
    }
    return { version: 1, zones: out };
  }
  function touchZoneBound(zone) {
    return !!(zone && (zone.tap || zone.stroke || zone.combo3));
  }
  /// 热区命中：先按命名 `hitArea`（头顶 / 脸 / 肩 / 身体），再退回归一化 `rect`。
  function touchZoneAt(nx, ny) {
    var zones = (TOUCH.profile && TOUCH.profile.zones) || [];
    var i;
    for (i = 0; i < zones.length; i++) {
      var named = zones[i];
      if (!touchZoneBound(named)) continue;
      var area = TOUCH_AREAS[String(named.hitArea || '').trim()];
      if (area && touchInRect(area, nx, ny)) return named;
    }
    for (i = 0; i < zones.length; i++) {
      var boxed = zones[i];
      if (!touchZoneBound(boxed)) continue;
      if (touchInRect(boxed.rect, nx, ny)) return boxed;
    }
    return null;
  }
  function touchProfileApply(raw) {
    TOUCH.profile = touchProfileNormalize(raw);
    TOUCH.stroke.zoneStep = null;
    TOUCH.combo = { key: '', count: 0, at: 0 };
  }
  /// 拉一次当前模型的 `lunac-touch.json`（`GET /api/pet/touch-profile`）。
  /// `payload` 是宿主消息里带来的规范对象，带了就不再回源。
  function touchProfileReload(payload) {
    var seq = ++TOUCH.seq;
    if (payload && typeof payload === 'object' && (payload.zones || payload.profile)) {
      touchProfileApply(payload);
      return;
    }
    fetch(petChatUrl('/api/pet/touch-profile'), { headers: uiSkinHeader(), cache: 'no-store' })
      .then(function (res) {
        if (!res || !res.ok) throw new Error('touch-profile ' + (res && res.status));
        return res.json();
      })
      .then(function (data) {
        if (seq !== TOUCH.seq) return;
        // 没有 `lunac-touch.json` 时 daemon 回 `{ ok, exists: false, profile: { version: 1, zones: [] } }`
        // —— 空表就是「只走第一层通用触碰物理」。
        touchProfileApply((data && data.profile) || null);
      })
      .catch(function () {
        // 拉取失败（daemon 刚重启 / 宿主不提供该接口）：保留当前规范，别把热区清空。
      });
  }
  window.__lunacPetReloadTouchProfile = function (payload) { touchProfileReload(payload); };

  // ── 第二层：命中热区后按手势触发真实动作 / 表情 / 参数 / 台词 ───────────
  function touchSay(text) {
    var line = String(text == null ? '' : text).trim();
    if (!line) return;
    try {
      if (typeof galOpen === 'function' && typeof galType === 'function') {
        galOpen();
        galType(line);
        return;
      }
    } catch (e) {}
    bubbleShow(line, '');
  }
  function touchPlayMotion(name) {
    var entry = findMotionByName(name);
    if (!entry) return;
    stopMotionChain();
    playMotionEntry(entry, false);
  }
  function touchSetExpression(name) {
    var expr = String(name == null ? '' : name).trim();
    if (!expr || !handle || typeof handle.setExpression !== 'function') return;
    try { handle.setExpression(expr); } catch (e) {}
  }
  function touchStepParams(step) {
    var list = [];
    var params = step && step.params;
    if (!params || typeof params !== 'object') return list;
    for (var id in params) {
      if (!Object.prototype.hasOwnProperty.call(params, id)) continue;
      var value = Number(params[id]);
      if (isFinite(value) && value) list.push([id, value]);
    }
    return list;
  }
  /// 播一条热区手势：`motion` 走真实动作播放，`expression` 切表情，`params` 叠加，
  /// `say` 交给一体化对话盒 `#galBox`。
  function touchRunStep(step, kind) {
    if (!step || typeof step !== 'object') return false;
    var hit = false;
    var motion = String(step.motion == null ? '' : step.motion).trim();
    if (motion) { touchPlayMotion(motion); hit = true; }
    var expr = String(step.expression == null ? '' : step.expression).trim();
    if (expr) { touchSetExpression(expr); hit = true; }
    var params = touchStepParams(step);
    if (params.length) {
      TOUCH.active.push({
        kind: kind === 'combo3' ? 'combo' : 'step',
        t0: touchNow(),
        dur: 1100,
        trans: params,
        hold: []
      });
      touchEnsureLoop();
      hit = true;
    }
    var say = String(step.say == null ? '' : step.say).trim();
    if (say) { touchSay(say); hit = true; }
    return hit;
  }

  // ── 第一层：手势轨道（两段式轻点 / 连点升级 / 按住轻抚）──────────────────
  function touchEnvelope(gesture, now) {
    var t = now - gesture.t0;
    if (t < 0) t = 0;
    if (gesture.kind === 'tap') {
      // 0–150ms 瞬态瞄向点击点 + 微惊；150–800ms 情绪保持；800–1400ms 柔和消退。
      return {
        trans: touchSmooth(t / 70) * (1 - touchSmooth((t - 150) / 270)),
        hold: touchSmooth((t - 110) / 190) * (1 - touchSmooth((t - 800) / 600)),
        done: t >= 1420
      };
    }
    var rise = touchSmooth(t / 80);
    var fall = 1 - touchSmooth((t - gesture.dur * 0.55) / (gesture.dur * 0.45));
    return { trans: rise * fall, hold: 0, done: t >= gesture.dur };
  }
  /// 情绪保持阶段（轻点 150–800ms）：微笑 / 害羞 / 微偏头，与瞬态分开计时。
  function touchHoldImpulses(nx, ny, strength) {
    var list = [];
    var s = strength;
    var sway = (nx - 0.5) * 2;
    if (sway >= 0) sway = Math.max(0.3, sway); else sway = Math.min(-0.3, sway);
    if (ny < 0.24) {
      list.push(['ParamEyeLSmile', 0.3 * s]);
      list.push(['ParamEyeRSmile', 0.3 * s]);
      list.push(['ParamCheek', 0.35 * s]);
      list.push(['ParamAngleZ', 3 * sway * s]);
    } else if (ny < 0.42) {
      list.push(['ParamEyeLSmile', 0.25 * s]);
      list.push(['ParamEyeRSmile', 0.25 * s]);
      list.push(['ParamCheek', 0.4 * s]);
      list.push(['ParamAngleX', 4 * (nx < 0.5 ? -1 : 1) * s]);
    } else if (ny < 0.62) {
      list.push(['ParamEyeLSmile', 0.18 * s]);
      list.push(['ParamEyeRSmile', 0.18 * s]);
      list.push(['ParamBodyAngleZ', 3 * sway * s]);
    } else {
      list.push(['ParamAngleY', -3 * s]);
      list.push(['ParamCheek', 0.2 * s]);
    }
    return list;
  }
  /// 连点升级（同一部位 2.5s 内第 3 次）：害羞转头 / 开心眯眼。
  function touchComboImpulses(nx, ny, strength) {
    var s = strength;
    var side = nx < 0.5 ? -1 : 1;
    var list = [];
    list.push(['ParamAngleX', 10 * side * s]);
    list.push(['ParamAngleZ', -7 * side * s]);
    list.push(['ParamEyeLOpen', -0.45 * s]);
    list.push(['ParamEyeROpen', -0.45 * s]);
    list.push(['ParamEyeLSmile', 0.7 * s]);
    list.push(['ParamEyeRSmile', 0.7 * s]);
    list.push(['ParamCheek', 0.75 * s]);
    list.push(['ParamMouthForm', 0.6 * s]);
    return list;
  }
  function touchComboBump(key, now) {
    var combo = TOUCH.combo;
    if (!combo || combo.key !== key || now - combo.at > TOUCH_COMBO_WINDOW) {
      combo = TOUCH.combo = { key: key, count: 0, at: now };
    }
    combo.count += 1;
    combo.at = now;
    return combo.count;
  }
  function touchPushGesture(kind, nx, ny, now) {
    var strength = touchAmp();
    if (!(strength > 0)) return;
    var gesture = { kind: kind, t0: now, dur: 1700, trans: [], hold: [] };
    if (kind === 'combo') {
      gesture.trans = touchComboImpulses(nx, ny, strength);
    } else {
      gesture.trans = tapZoneImpulses(nx, ny, strength);
      gesture.hold = touchHoldImpulses(nx, ny, strength);
    }
    TOUCH.active.push(gesture);
    if (TOUCH.active.length > 8) TOUCH.active.shift();
    touchEnsureLoop();
  }

  /// 第一层：按住轻抚（摸头 / 蹭脸）——头部跟随指针倾斜、眼睛缓缓半眯带笑、
  /// 脸颊泛红；松手后 1.2s 缓入缓出回正。
  function touchStrokeImpulses(st) {
    var s = touchAmp() * st.ease;
    if (!(s > 0.0006)) return [];
    var x = st.x;
    var step = st.zoneStep;
    var list = [];
    if (step && step.followCursor === true) {
      list.push(['ParamEyeBallX', Math.max(-0.8, Math.min(0.8, x * 1.1 * s))]);
      list.push(['ParamAngleX', 11 * x * s]);
    }
    list.push(['ParamAngleZ', 14 * x * s]);
    list.push(['ParamAngleX', 7 * x * s]);
    list.push(['ParamBodyAngleZ', 4 * x * s]);
    list.push(['ParamEyeLOpen', -0.55 * s]);
    list.push(['ParamEyeROpen', -0.55 * s]);
    list.push(['ParamEyeLSmile', 0.7 * s]);
    list.push(['ParamEyeRSmile', 0.7 * s]);
    list.push(['ParamCheek', 0.8 * s]);
    if (step) {
      var extra = touchStepParams(step);
      for (var i = 0; i < extra.length; i++) list.push([extra[i][0], extra[i][1] * s]);
    }
    return list;
  }
  function touchStrokeBegin() {
    var st = TOUCH.stroke;
    if (!touchTapResolve() || !(touchAmp() > 0)) { st.tracking = false; return; }
    st.on = true;
    st.phase = 'in';
    st.t0 = touchNow();
    st.from = st.ease;
    st.want = 0;
    st.x = 0;
    if (st.zoneStep) {
      var expr = String(st.zoneStep.expression == null ? '' : st.zoneStep.expression).trim();
      if (expr) touchSetExpression(expr);
      var say = String(st.zoneStep.say == null ? '' : st.zoneStep.say).trim();
      if (say) touchSay(say);
    }
    touchEnsureLoop();
  }
  function touchStrokeEnd() {
    var st = TOUCH.stroke;
    st.tracking = false;
    st.on = false;
    st.zoneStep = null;
    if (st.phase !== 'in' && st.phase !== 'out') { st.phase = 'idle'; return; }
    // 松手：从当前进度起 1.2s 缓入缓出回正（不瞬间归零，也没有机械抖动）。
    st.phase = st.ease > 0.002 ? 'out' : 'idle';
    st.from = st.ease;
    st.t0 = touchNow();
    st.want = 0;
    if (st.phase === 'out') touchEnsureLoop();
  }
  function touchStrokeEase(st, now) {
    if (st.phase === 'idle') { st.ease = 0; return 0; }
    var span = st.phase === 'in' ? 260 : 1200;
    var u = touchUnit((now - st.t0) / span);
    st.ease = st.phase === 'in'
      ? st.from + (1 - st.from) * touchSmooth(u)
      : st.from * (1 - touchSmooth(u));
    if (u >= 1) {
      if (st.phase === 'in') {
        st.from = 1;
      } else {
        st.phase = 'idle';
        st.from = 0;
        st.ease = 0;
      }
    }
    return st.ease;
  }

  // ── 单一写入器：每帧每个参数只写一次增量 ────────────────────────────────
  function touchTapResolve() {
    var mode = tapResolve();
    if (TOUCH.handleRef !== handle) {
      // 换挂模型：上一份增量与手势全部作废（新实例的基值不能带着旧偏移）。
      TOUCH.handleRef = handle;
      TOUCH.prm = {};
      TOUCH.active.length = 0;
      TOUCH.combo = { key: '', count: 0, at: 0 };
      TOUCH.stroke.zoneStep = null;
    }
    return mode;
  }
  function touchEmit(acc) {
    if (!tap.mode) return;
    var id;
    for (id in acc) {
      if (!Object.prototype.hasOwnProperty.call(acc, id)) continue;
      var sp = TOUCH.prm[id];
      if (!sp) sp = TOUCH.prm[id] = { prev: 0, addLast: null };
      tapWrite(id, acc[id], sp);
    }
    // 上一帧写过、这一帧已经归零的参数：把增量撤回去（释放）。
    for (id in TOUCH.prm) {
      if (!Object.prototype.hasOwnProperty.call(TOUCH.prm, id)) continue;
      if (Object.prototype.hasOwnProperty.call(acc, id)) continue;
      var idle = TOUCH.prm[id];
      if (idle && idle.prev) tapWrite(id, 0, idle);
    }
  }
  function touchEnsureLoop() {
    if (TOUCH.raf) return;
    TOUCH.last = 0;
    TOUCH.raf = requestAnimationFrame(touchTick);
  }
  function touchSilence() {
    if (!TOUCH) return;
    TOUCH.active.length = 0;
    var st = TOUCH.stroke;
    st.tracking = false;
    st.on = false;
    st.phase = 'idle';
    st.ease = 0; st.from = 0; st.x = 0; st.want = 0; st.zoneStep = null;
    if (tap.mode) {
      for (var id in TOUCH.prm) {
        if (!Object.prototype.hasOwnProperty.call(TOUCH.prm, id)) continue;
        var sp = TOUCH.prm[id];
        if (sp && sp.prev) tapWrite(id, 0, sp);
      }
    }
    TOUCH.prm = {};
    if (TOUCH.raf) { cancelAnimationFrame(TOUCH.raf); TOUCH.raf = 0; }
    TOUCH.last = 0;
  }
  function touchTick(now) {
    TOUCH.raf = 0;
    if (!handle) {
      // 模型被卸了：停表并清空手势（留着会让下一次挂载带着旧偏移）。
      TOUCH.active.length = 0;
      var dead = TOUCH.stroke;
      dead.tracking = false; dead.on = false; dead.phase = 'idle';
      dead.ease = 0; dead.from = 0; dead.x = 0; dead.want = 0;
      TOUCH.last = 0;
      return;
    }
    touchTapResolve();
    var last = TOUCH.last || now;
    var dt = (now - last) / 1000;
    TOUCH.last = now;
    if (!isFinite(dt) || dt <= 0) dt = 1 / 60;
    if (dt > 0.05) dt = 0.05;
    var acc = {};
    var alive = 0;
    var i;
    for (i = TOUCH.active.length - 1; i >= 0; i--) {
      var gesture = TOUCH.active[i];
      var weight = touchEnvelope(gesture, now);
      if (weight.done) { TOUCH.active.splice(i, 1); continue; }
      var trans = gesture.trans || [];
      for (var a = 0; a < trans.length; a++) touchAdd(acc, trans[a][0], trans[a][1] * weight.trans);
      if (weight.hold > 0) {
        var hold = gesture.hold || [];
        for (var b = 0; b < hold.length; b++) touchAdd(acc, hold[b][0], hold[b][1] * weight.hold);
      }
      alive += 1;
    }
    var st = TOUCH.stroke;
    if (st.phase !== 'idle') {
      touchStrokeEase(st, now);
      st.x += (st.want - st.x) * Math.min(1, dt * 7);
      var strokeList = touchStrokeImpulses(st);
      for (var c = 0; c < strokeList.length; c++) touchAdd(acc, strokeList[c][0], strokeList[c][1]);
      if (st.phase !== 'idle') alive += 1;
    } else if (st.x || st.want) {
      st.x += (0 - st.x) * Math.min(1, dt * 7);
      st.want = 0;
    }
    touchEmit(acc);
    if (alive > 0 || st.phase !== 'idle') TOUCH.raf = requestAnimationFrame(touchTick);
    else TOUCH.last = 0;
  }

  // ── 手势输入：按下记录 → 按住左右轻抚 / 松手轻点 ────────────────────────
  stage.addEventListener('mousedown', function (ev) {
    var st = TOUCH.stroke;
    st.tracking = false;
    st.zoneStep = null;
    if (ev.button !== 0 || ev.altKey) return;
    if (ev.target && ev.target.closest && ev.target.closest('.lp3-radial')) return;
    if (!tapEnabled || !handle) return;
    var l2d = $('l2d');
    if (!l2d || !ev.target || !l2d.contains(ev.target)) return;
    if (ev.target.closest && ev.target.closest('.resize-edge, #resize')) return;
    var box = (l2d.querySelector('canvas') || l2d).getBoundingClientRect();
    if (!box || box.width <= 0 || box.height <= 0) return;
    var nx = (ev.clientX - box.left) / box.width;
    var ny = (ev.clientY - box.top) / box.height;
    if (!isFinite(nx) || !isFinite(ny)) return;
    // 只有头顶 / 脸部起手才算「按住轻抚」；身体区域照旧拖窗。
    if (ny > TOUCH_STROKE_REGION) return;
    var zone = touchZoneAt(nx, ny);
    st.tracking = true;
    st.box = box;
    st.nx0 = touchUnit(nx);
    st.travel = 0;
    st.dir = 0;
    st.flips = 0;
    st.lastX = ev.clientX;
    st.zoneStep = zone && zone.stroke ? zone.stroke : null;
  });
  // 捕获阶段先跑：按住轻抚要接管这次拖动（否则一动就成了拖窗），
  // 且必须赶在舞台自己的 mousemove 把 `winDrag` 点起来之前。
  window.addEventListener('mousemove', function (ev) {
    var st = TOUCH.stroke;
    if (!st.tracking) return;
    if (typeof ev.buttons === 'number' && ev.buttons === 0) { touchStrokeEnd(); return; }
    if (ev.altKey || shapeDrag || winResize) { touchStrokeEnd(); return; }
    if (!handle || !tapEnabled) { touchStrokeEnd(); return; }
    var box = st.box;
    var nx = (ev.clientX - box.left) / box.width;
    var ny = (ev.clientY - box.top) / box.height;
    if (!isFinite(nx) || !isFinite(ny)) return;
    if (!st.on) {
      // 还没进入轻抚：走出头顶区域就放手，让窗口拖拽照旧生效。
      if (ny > TOUCH_STROKE_REGION + 0.06) { st.tracking = false; return; }
      var stepX = ev.clientX - st.lastX;
      if (stepX !== 0) {
        var dirNow = stepX > 0 ? 1 : -1;
        if (st.dir && dirNow !== st.dir) st.flips += 1;
        st.dir = dirNow;
      }
      st.travel += Math.abs(stepX);
      st.lastX = ev.clientX;
      if (st.travel > 4) downAt = null;
      // 切片 C：只有真的「横向来回」轻抚（有方向折返）才接管这次拖动；
      // 单向按住拖拽不抢，留给窗口拖动。
      if (st.travel >= 14 && st.flips >= 1) touchStrokeBegin();
      return;
    }
    downAt = null;
    st.travel += Math.abs(ev.clientX - st.lastX);
    st.lastX = ev.clientX;
    st.want = Math.max(-1, Math.min(1, (nx - st.nx0) * 2.6));
  }, true);
  window.addEventListener('mouseup', function (ev) {
    if (ev && typeof ev.button === 'number' && ev.button !== 0) return;
    if (TOUCH.stroke.tracking || TOUCH.stroke.on) touchStrokeEnd();
  }, true);
  window.addEventListener('blur', function () {
    if (TOUCH.stroke.tracking || TOUCH.stroke.on) touchStrokeEnd();
  });

  // Slice H2：告诉动态帧率器「此刻正忙」的几路来源（朗读 / 打字机 / 手势弹簧 /
  // 视线瞥视）—— 只要有一条还在动，就不许从 60 FPS 降到 30 FPS。
  if (typeof petOnFpsBusy === 'function') {
    petOnFpsBusy(function () {
      if (galState.ttsSpeaking || galState.timer) return true;
      if (tap.raf || TOUCH.raf) return true;
      var glance = window.__lunacPetGlanceState;
      return !!(glance && glance.on);
    });
  }

  // 首个渲染前就把皮肤拉起来（取不到时是默认深色毛玻璃，不影响别的功能）。
  uiSkinReload(null);
  touchProfileReload(null);
})();