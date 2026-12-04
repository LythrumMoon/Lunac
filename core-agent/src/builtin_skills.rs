// core-agent/src/builtin_skills.rs
// 内置技能（CMD-048）：随 agent.exe 编进二进制的官方技能清单。
//
// 为什么必须编进来：这些技能是「我（模型）该怎么干活」的固定前提，
// 以前靠宿主把 `<根>\agent-templates\skills\` 镜像复制到磁盘再扫 —— 用户删掉那个目录、
// 或安装包漏打，就等于把这套纪律一次性抹掉，而且界面上看不出来。编进二进制之后：
//   · 全新安装、目录全空也能用（`skills::load()` 拿到的永远是这 8 条）；
//   · 用户改不动磁盘上的副本也影响不到内置正文（内置只读，见 skills_admin.rs）。
//
// 唯一真相源仍是 `agent-templates/skills/<key>/SKILL.md`（人和编辑器看的就是它）；
// `include_str!` 在**编译期**把它搬进来，所以改正文只需改那个文件 + 重新编译。
// 宿主侧 `app-flutter/rust/src/skills_admin.rs` 用同一批文件再编一次 ——
// 两份不能各写一份正文（README §规范 2：同一个值不许有两份实现）。
//
// 顺序 = 编译进二进制的顺序，`skills::load()` 会再按 key 排序，所以这里不承担排序语义。

/// 8 个内置技能：`(key, SKILL.md 全文)`。
pub const BUILTIN_SKILLS: &[(&str, &str)] = &[
    ("code-review", include_str!("../../agent-templates/skills/code-review/SKILL.md")),
    ("commit", include_str!("../../agent-templates/skills/commit/SKILL.md")),
    ("debug", include_str!("../../agent-templates/skills/debug/SKILL.md")),
    (
        "mod-conflict",
        include_str!("../../agent-templates/skills/mod-conflict/SKILL.md"),
    ),
    (
        "resource-hub",
        include_str!("../../agent-templates/skills/resource-hub/SKILL.md"),
    ),
    (
        "stuck-guard",
        include_str!("../../agent-templates/skills/stuck-guard/SKILL.md"),
    ),
    (
        "plugin-authoring",
        include_str!("../../agent-templates/skills/plugin-authoring/SKILL.md"),
    ),
    (
        "sandbox-workspace",
        include_str!("../../agent-templates/skills/sandbox-workspace/SKILL.md"),
    ),
];

/// 按 key 取内置正文（外部 / 其它拼写一律 `None`）。
///
/// 这一个函数就够 agent 侧用：`skills::load_with()` 靠它判断「磁盘上的同名目录是不是
/// 想顶掉内置正文」，`builtin_keys()` 那种「先拿全表再比对」的写法在这里没有第二个用途。
pub fn text(key: &str) -> Option<&'static str> {
    BUILTIN_SKILLS
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, body)| *body)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 8 条一条不少，key 与正文都不空，且每条都带 frontmatter（否则解析出来没有描述）。
    #[test]
    fn every_builtin_skill_is_embedded_with_frontmatter() {
        assert_eq!(BUILTIN_SKILLS.len(), 8, "6 老 + 2 新");
        for (key, body) in BUILTIN_SKILLS {
            assert!(!body.trim().is_empty(), "{key} 正文为空");
            assert!(body.starts_with("---"), "{key} 缺 frontmatter");
            assert!(
                body.contains(&format!("name: {key}")),
                "{key} 的 frontmatter name 与 key 不一致"
            );
            assert!(text(key).is_some(), "{key} 按 key 取不到");
            assert_eq!(text(key).unwrap(), *body);
        }
        // CMD-048 的两条新技能必须真的进来了。
        assert!(text("plugin-authoring").is_some());
        assert!(text("sandbox-workspace").is_some());
        // 拼错就给 None，不要模糊命中。
        assert!(text("plugin_authoring").is_none());
        assert!(text("").is_none());
    }

    /// 正文不许内嵌 emoji（docs/forbidden.md 禁用 12 的精神：UI/docs/skills 一律纯文字）。
    #[test]
    fn builtin_skill_bodies_have_no_emoji() {
        for (key, body) in BUILTIN_SKILLS {
            let bad: Vec<char> = body
                .chars()
                .filter(|c| {
                    let cp = *c as u32;
                    (0x1F300..=0x1FAFF).contains(&cp) || (0x2600..=0x27BF).contains(&cp)
                })
                .collect();
            assert!(bad.is_empty(), "{key} 含 emoji: {bad:?}");
        }
    }
}
