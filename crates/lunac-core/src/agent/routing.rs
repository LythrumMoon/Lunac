//! M10 分级路由与模型清单：`routing.json` 读写、环境注入与 `models` 快照。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::*;

/// 把用户保存的路由配置归一到「空槽位 = 跟随当前模型」。
pub(crate) fn normalize_routing(mut config: ModelRoutingConfig) -> ModelRoutingConfig {
    fn clean_slot(slot: &Option<String>) -> Option<String> {
        slot.as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    }
    config.tiers.fast = clean_slot(&config.tiers.fast);
    config.tiers.balanced = clean_slot(&config.tiers.balanced);
    config.tiers.deep = clean_slot(&config.tiers.deep);
    let mut chain = Vec::with_capacity(config.fallback_chain.len());
    for raw in config.fallback_chain.drain(..) {
        let id = raw.trim().to_string();
        if !id.is_empty() && !chain.iter().any(|entry| entry == &id) {
            chain.push(id);
        }
    }
    config.fallback_chain = chain;
    config.budget.max_cost_cny = config
        .budget
        .max_cost_cny
        .filter(|value| value.is_finite() && *value > 0.0);
    config.budget.max_tokens = config.budget.max_tokens.filter(|value| *value > 0);
    config
}

/// `config/ai/routing.json` 的读写落点（只读回退旧扁平路径）。
pub fn routing_config_path(root: &Path) -> PathBuf {
    crate::paths::config_read_path(root, "ai", ROUTING_FILE)
}

/// 读已保存的路由配置；文件缺失 / 坏 JSON / 形状不符都返回 `None`。
pub fn load_routing_config(root: &Path) -> Option<ModelRoutingConfig> {
    let text = crate::hot_config_cache::read_cached_string(&routing_config_path(root))?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    serde_json::from_value::<ModelRoutingConfig>(value)
        .ok()
        .map(normalize_routing)
}

pub(crate) fn saved_model_ids(root: &Path) -> Vec<String> {
    models_snapshot(root)
        .get("savedModels")
        .and_then(|value| value.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("id").and_then(|value| value.as_str()))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn ensure_saved_model(known: &[String], slot: &str, id: &Option<String>) -> Result<(), String> {
    let Some(id) = id else {
        return Ok(());
    };
    if known.iter().any(|entry| entry == id) {
        Ok(())
    } else {
        Err(format!("{slot} 引用了未保存的模型：{id}"))
    }
}

/// 保存「分级路由与容灾」配置。
///
/// 校验只有一条：所有槽位 / 容灾链引用的模型都必须在 `savedModels` 里。
/// 空槽位、空链、空预算都合法（= 跟随当前模型 / 不启用该能力）。
pub fn save_routing_config(
    root: &Path,
    value: &serde_json::Value,
) -> Result<ModelRoutingConfig, String> {
    if !value.is_object() {
        return Err("路由配置必须是 JSON 对象".to_string());
    }
    let raw: ModelRoutingConfig =
        serde_json::from_value(value.clone()).map_err(|error| format!("路由配置格式不正确：{error}"))?;
    if let Some(cost) = raw.budget.max_cost_cny {
        if !cost.is_finite() || cost <= 0.0 {
            return Err("单会话金额上限必须大于 0".to_string());
        }
    }
    if raw.budget.max_tokens == Some(0) {
        return Err("单会话词元上限必须大于 0".to_string());
    }
    let config = normalize_routing(raw);
    let known = saved_model_ids(root);
    ensure_saved_model(&known, "轻快档", &config.tiers.fast)?;
    ensure_saved_model(&known, "均衡档", &config.tiers.balanced)?;
    ensure_saved_model(&known, "深度档", &config.tiers.deep)?;
    for id in &config.fallback_chain {
        if !known.iter().any(|entry| entry == id) {
            return Err(format!("容灾链引用了未保存的模型：{id}"));
        }
    }
    let path = crate::paths::config_write_path(root, "ai", ROUTING_FILE);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("创建路由配置目录失败（{}）: {error}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(&config)
        .map_err(|error| format!("序列化路由配置失败: {error}"))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, &text)
        .map_err(|error| format!("写路由配置失败（{}）: {error}", tmp.display()))?;
    std::fs::rename(&tmp, &path)
        .map_err(|error| format!("替换路由配置失败（{}）: {error}", path.display()))?;
    crate::hot_config_cache::store_cached_string(&path, &text);
    Ok(config)
}

/// 把三档模型 + 有序容灾链桥接成 `provider_router::from_json_str` 能直接解析的
/// `{providers, router}` JSON。
///
/// 只引用 `savedModels` 里仍然存在的模型；删除模型后旧配置不会让 agent 起不来。
pub(crate) fn routing_payload(
    config: &AiConfig,
    routing: &ModelRoutingConfig,
) -> Option<serde_json::Value> {
    let mut models: BTreeMap<&str, &AiModelProfile> = BTreeMap::new();
    for model in &config.saved_models {
        models.entry(model.id.as_str()).or_insert(model);
    }
    let active_id = {
        let active = config.active_model().id.trim();
        if !active.is_empty() && models.contains_key(active) {
            active.to_string()
        } else {
            config
                .saved_models
                .first()
                .map(|model| model.id.clone())
                .unwrap_or_default()
        }
    };
    if active_id.is_empty() {
        return None;
    }

    let mut referenced: Vec<String> = Vec::new();
    for slot in [
        &routing.tiers.fast,
        &routing.tiers.balanced,
        &routing.tiers.deep,
    ]
    .into_iter()
    .flatten()
    {
        if models.contains_key(slot.as_str()) {
            referenced.push(slot.clone());
        }
    }
    for id in &routing.fallback_chain {
        if models.contains_key(id.as_str()) {
            referenced.push(id.clone());
        }
    }
    referenced.push(active_id.clone());
    referenced.sort();
    referenced.dedup();

    let tier_of = |id: &str| -> &'static str {
        if routing.tiers.fast.as_deref() == Some(id) {
            "fast"
        } else if routing.tiers.deep.as_deref() == Some(id) {
            "deep"
        } else {
            "balanced"
        }
    };
    let mut providers = Vec::with_capacity(referenced.len());
    for id in &referenced {
        let Some(model) = models.get(id.as_str()) else {
            continue;
        };
        let model_name = if model.model.trim().is_empty() {
            id.as_str()
        } else {
            model.model.trim()
        };
        providers.push(serde_json::json!({
            "id": id,
            "model": model_name,
            "tier": tier_of(id),
        }));
    }
    if providers.is_empty() {
        return None;
    }

    // 每一档都以该档选中的模型为主，空了就跟随当前模型；降级链按用户顺序取前两条。
    let primary_for = |slot: &Option<String>| -> String {
        slot.as_deref()
            .map(str::trim)
            .filter(|id| models.contains_key(*id))
            .map(str::to_string)
            .unwrap_or_else(|| active_id.clone())
    };
    let mut chains = serde_json::Map::new();
    for (tier, slot) in [
        ("fast", &routing.tiers.fast),
        ("balanced", &routing.tiers.balanced),
        ("deep", &routing.tiers.deep),
    ] {
        let primary = primary_for(slot);
        let fallbacks: Vec<&String> = routing
            .fallback_chain
            .iter()
            .filter(|id| id.as_str() != primary && models.contains_key(id.as_str()))
            .take(2)
            .collect();
        let mut chain = serde_json::Map::new();
        chain.insert("primary".to_string(), serde_json::json!(primary));
        if let Some(first) = fallbacks.first() {
            chain.insert("fallback_1".to_string(), serde_json::json!(first.as_str()));
        }
        if let Some(second) = fallbacks.get(1) {
            chain.insert("fallback_2".to_string(), serde_json::json!(second.as_str()));
        }
        chains.insert(tier.to_string(), serde_json::Value::Object(chain));
    }

    let mut router = serde_json::Map::new();
    router.insert("chains".to_string(), serde_json::Value::Object(chains));
    let mut budget = serde_json::Map::new();
    if let Some(cost) = routing.budget.max_cost_cny {
        budget.insert("max_cost_cny".to_string(), serde_json::json!(cost));
    }
    if let Some(tokens) = routing.budget.max_tokens {
        budget.insert("max_tokens".to_string(), serde_json::json!(tokens));
    }
    if !budget.is_empty() {
        budget.insert("warn_ratio".to_string(), serde_json::json!(0.8));
        router.insert("budget".to_string(), serde_json::Value::Object(budget));
    }

    Some(serde_json::json!({
        "providers": providers,
        "router": serde_json::Value::Object(router),
    }))
}

/// 启动 core-agent 时注入的路由 / 容灾 / 预算环境变量。
///
/// 无配置文件、全空配置或空模型列表都返回 `None`：此时不注入任何新变量，
/// 子进程行为与改造前完全一致（单端点、不切换、无预算闸）。
pub fn routing_env(root: &Path, config: &AiConfig) -> Option<Vec<(&'static str, String)>> {
    let routing = load_routing_config(root)?;
    if !routing.has_policy() {
        return None;
    }
    let payload = routing_payload(config, &routing)?;
    let text = serde_json::to_string(&payload).ok()?;
    let mut env = vec![
        (PROVIDER_ROUTING_ENV, text),
        (
            MODEL_ROUTING_FILE_ENV,
            routing_config_path(root).display().to_string(),
        ),
    ];
    if let Some(cost) = routing.budget.max_cost_cny {
        env.push((MAX_COST_ENV, cost.to_string()));
    }
    if let Some(tokens) = routing.budget.max_tokens {
        env.push((MAX_TOKENS_ENV, tokens.to_string()));
    }
    Some(env)
}

/// 归一后的模型快照：界面直接消费，`savedModels` 缺失时由顶层字段合成。
///
/// 这份形状同时被 `GET /api/ai/models`（顶层 `models`）和
/// `GET /api/ai/settings`（`models`）使用，保证 Chat 输入框与设置面板看到的是
/// 同一份列表。密钥原样返回（本机 loopback + Bearer 鉴权），编辑弹窗才能预填。
pub fn models_snapshot(root: &Path) -> serde_json::Value {
    let raw = config_value(root);
    let mut models: Vec<serde_json::Value> = Vec::new();
    if let Some(items) = raw.get("savedModels").and_then(|value| value.as_array()) {
        for (index, item) in items.iter().enumerate() {
            if !item.is_object() {
                continue;
            }
            let id = text_field(item, "id");
            let id = if id.is_empty() {
                format!("model-{}", index + 1)
            } else {
                id
            };
            if models
                .iter()
                .any(|model| model.get("id").and_then(|value| value.as_str()) == Some(id.as_str()))
            {
                continue;
            }
            models.push(serde_json::json!({
                "id": id,
                "name": text_field(item, "name"),
                "provider": text_field(item, "provider"),
                "url": text_field(item, "url"),
                "key": text_field(item, "key"),
                "model": text_field(item, "model"),
                "thinkingEffort": effort_field(item),
                "vision": item.get("vision").and_then(|value| value.as_bool()).unwrap_or(false),
            }));
        }
    }
    if models.is_empty() {
        let model = text_field(&raw, "model");
        if !model.is_empty() {
            models.push(serde_json::json!({
                "id": "default",
                "name": model,
                "provider": text_field(&raw, "provider"),
                "url": text_field(&raw, "url"),
                "key": text_field(&raw, "key"),
                "model": model,
                "thinkingEffort": effort_field(&raw),
                "vision": false,
            }));
        }
    }
    let requested = text_field(&raw, "activeModelId");
    let active = if !requested.is_empty()
        && models
            .iter()
            .any(|model| model.get("id").and_then(|value| value.as_str()) == Some(requested.as_str()))
    {
        requested
    } else {
        models
            .first()
            .and_then(|model| model.get("id"))
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let vision_id = text_field(&raw, "visionModelId");
    serde_json::json!({
        "savedModels": models,
        "activeModelId": active,
        "thinkingEffort": effort_field(&raw),
        "provider": text_field(&raw, "provider"),
        "model": text_field(&raw, "model"),
        "url": text_field(&raw, "url"),
        // U2-A：视觉槽位。没配时是空串（前端看到的仍是可判空的形状）。
        "visionModelId": vision_id,
    })
}

pub(crate) fn clean_model_entry(value: &serde_json::Value, index: usize) -> Result<serde_json::Value, String> {
    if !value.is_object() {
        return Err(format!("第 {} 个模型不是对象", index + 1));
    }
    let id = text_field(value, "id");
    let id = if id.is_empty() {
        format!("model-{}", index + 1)
    } else {
        id
    };
    let model = text_field(value, "model");
    if model.is_empty() {
        return Err(format!("第 {} 个模型缺少模型 ID", index + 1));
    }
    let name = {
        let name = text_field(value, "name");
        if name.is_empty() {
            model.clone()
        } else {
            name
        }
    };
    Ok(serde_json::json!({
        "id": id,
        "name": name,
        "provider": text_field(value, "provider"),
        "url": text_field(value, "url"),
        "key": text_field(value, "key"),
        "model": model,
        "thinkingEffort": effort_field(value),
        "vision": value.get("vision").and_then(|item| item.as_bool()).unwrap_or(false),
    }))
}

/// 保存模型列表 / 切换当前模型：校验完整列表，再把生效字段投影回顶层。
///
/// 这是「保存后列表里没有」的根因修复点：旧实现只接受任意 JSON 合并，界面
/// 也没有把 `savedModels` 发上来；现在列表必须整体提交并经过校验，响应里
/// 直接带回归一后的快照。
pub fn apply_models_patch(root: &Path, patch: &serde_json::Value) -> Result<(), String> {
    let object = patch
        .as_object()
        .ok_or_else(|| "模型配置必须是 JSON 对象".to_string())?;
    let current = models_snapshot(root);
    let models: Vec<serde_json::Value> = if let Some(items) = object.get("savedModels") {
        let array = items
            .as_array()
            .ok_or_else(|| "savedModels 必须是数组".to_string())?;
        let mut cleaned: Vec<serde_json::Value> = Vec::new();
        for (index, item) in array.iter().enumerate() {
            let model = clean_model_entry(item, index)?;
            let id = model.get("id").and_then(|value| value.as_str()).unwrap_or_default();
            if cleaned
                .iter()
                .any(|entry| entry.get("id").and_then(|value| value.as_str()) == Some(id))
            {
                return Err(format!("模型 id 重复：{id}"));
            }
            cleaned.push(model);
        }
        cleaned
    } else {
        current
            .get("savedModels")
            .and_then(|value| value.as_array())
            .cloned()
            .unwrap_or_default()
    };
    if models.is_empty() {
        return Err("至少保留一个模型".to_string());
    }
    let requested = object
        .get("activeModelId")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let current_active = current
        .get("activeModelId")
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .to_string();
    let has_model = |id: &str| {
        models
            .iter()
            .any(|model| model.get("id").and_then(|value| value.as_str()) == Some(id))
    };
    let active_id = if let Some(id) = requested {
        if !has_model(&id) {
            return Err(format!("activeModelId 不在模型列表里：{id}"));
        }
        id
    } else if !current_active.is_empty() && has_model(&current_active) {
        current_active
    } else {
        models
            .first()
            .and_then(|model| model.get("id"))
            .and_then(|value| value.as_str())
            .map(str::to_string)
            .unwrap_or_default()
    };
    let Some(active) = models
        .iter()
        .find(|model| model.get("id").and_then(|value| value.as_str()) == Some(active_id.as_str()))
        .cloned()
    else {
        return Err(format!("activeModelId 不在模型列表里：{active_id}"));
    };

    let mut update = serde_json::Map::new();
    for (key, value) in object {
        if key == "savedModels" || key == "activeModelId" {
            continue;
        }
        update.insert(key.clone(), value.clone());
    }
    update.insert("savedModels".to_string(), serde_json::json!(models));
    update.insert("activeModelId".to_string(), serde_json::json!(active_id));
    // 顶层字段仍是老宿主 / agent.exe 的读取口径：始终投影当前生效模型。
    for key in ["provider", "url", "key", "model"] {
        let value = text_field(&active, key);
        update.insert(key.to_string(), serde_json::json!(value));
    }
    let effort = effort_field(&active);
    if !effort.is_empty() {
        update.insert("thinkingEffort".to_string(), serde_json::json!(effort));
    }
    // U2-A：`visionModelId` 三种写法 —— 字符串 ⇒ 保存；空串 / null ⇒ 清掉（= 不配
    // 视觉槽位）；不传 ⇒ 保留盘上旧值（只改模型列表时不会被抹掉）。
    let clear_vision = match object.get("visionModelId") {
        None => false,
        Some(raw) => {
            let wanted = raw
                .as_str()
                .map(str::trim)
                .filter(|value| !value.is_empty());
            match wanted {
                Some(id) => {
                    update.insert("visionModelId".to_string(), serde_json::json!(id));
                    false
                }
                None => true,
            }
        }
    };
    if clear_vision {
        // 合并写不能删键：先把旧值从盘上抹掉，再叠本次修改。
        let mut base = config_value(root);
        if let Some(map) = base.as_object_mut() {
            map.remove("visionModelId");
        }
        save_config(root, &base)?;
    }
    save_config(root, &serde_json::Value::Object(update))
}

/// `api_url` → agent 端点（与 v1 `commands::agent_endpoint` 逐字一致）。
pub fn agent_endpoint(api_url: &str, explicit: &str) -> String {
    let explicit = explicit.trim();
    if !explicit.is_empty() {
        return explicit.to_string();
    }
    let base = api_url.trim().trim_end_matches('/');
    let root = match base.strip_suffix("/v1") {
        Some(rest) if rest.contains("://") => rest,
        _ => base,
    };
    if root.is_empty() {
        return String::new();
    }
    // OpenCode Go（`https://opencode.ai/zen/go`）：这套网关的 Anthropic 兼容接口就挂在
    // `/zen/go` 本身，**没有** `/anthropic` 后缀 —— 沿用通用规则会拼出
    // `.../zen/go/anthropic`（404）。它是「base 直接就是端点」的特例，
    // 所以在这里提前返回，其余供应商的口径逐字节不变。
    if is_opencode_go(root) {
        return "https://opencode.ai/zen/go".to_string();
    }
    format!("{root}/anthropic")
}

/// `…/zen/go` 结尾（大小写不敏感）且已带 scheme ⇒ 是 OpenCode Go 的 base。
pub(crate) fn is_opencode_go(root: &str) -> bool {
    let lower = root.to_ascii_lowercase();
    lower.contains("://") && lower.trim_end_matches('/').ends_with("/zen/go")
}
