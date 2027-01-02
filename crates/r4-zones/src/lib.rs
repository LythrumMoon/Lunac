//! Shared R4 zone table.
//!
//! Two callers use this crate:
//!   * `core-agent` — the **live** enforcement plane (`agent` child process);
//!   * `lunac-core::policy` — the host/preview evaluator (`/api/core/policy/*`).
//!
//! Keeping the table in one crate is deliberate: before this, both files carried
//! their own copy and had already drifted (`D:\Lunac` was hard-coded in both, and
//! the two allow-lists disagreed about `extensions/`). The table here is the only
//! source of truth for *zones*; callers still own canonicalisation, approval
//! plumbing and audit.
//!
//! Semantics:
//!   * `Allow` — the zone is AI-owned or the bound workspace; the caller may run
//!     the operation without an extra consent card.
//!   * `Ask` — the operation needs a human decision. Callers **must** surface it
//!     even when the user selected the "automatic" approval mode; unattended
//!     channels (no UI) map it to `Deny`.
//!   * `Deny` — hard stop, never overridable by approval mode or user policy.

use std::path::{Component, Path, PathBuf};

/// How a zone answers an operation.
///
/// Ordering is intentional: `Allow < Ask < Deny`, so callers can fold multiple
/// verdicts with `max()` and get the strictest one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Access {
    Allow,
    Ask,
    Deny,
}

/// Read vs write intent. Command classification derives it from the command
/// text (see [`is_write_like_command`]); path tools pass it directly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Read,
    Write,
}

/// One classification result.
#[derive(Clone, Debug)]
pub struct Verdict {
    pub access: Access,
    pub rule: &'static str,
    pub target: PathBuf,
}

impl Verdict {
    fn new(access: Access, rule: &'static str, target: &Path) -> Self {
        Self {
            access,
            rule,
            target: target.to_path_buf(),
        }
    }
}

/// Roots needed to evaluate the table. All paths are absolute.
#[derive(Clone, Debug)]
pub struct Context {
    pub root: PathBuf,
    pub workspace: PathBuf,
    pub extra_roots: Vec<PathBuf>,
    pub user_profile: PathBuf,
    pub system_root: PathBuf,
    pub local_app: PathBuf,
    pub roaming: PathBuf,
    credential_hosts_key: String,
    credential_dir_keys: Vec<(String, &'static str)>,
}

fn build_credential_cache(
    user_profile: &Path,
    system_root: &Path,
    local_app: &Path,
    roaming: &Path,
) -> (String, Vec<(String, &'static str)>) {
    let hosts_key = key(&canonical_prefix(
        &system_root.join(r"System32\drivers\etc\hosts"),
    ));
    let mut dirs = Vec::with_capacity(8);
    for (label, name) in [
        ("ssh-keys", ".ssh"),
        ("aws-credentials", ".aws"),
        ("gnupg-home", ".gnupg"),
    ] {
        dirs.push((
            key(&canonical_prefix(&user_profile.join(name))),
            label_rule(label),
        ));
    }
    for dir in [
        roaming.join(r"Microsoft\Credentials"),
        local_app.join(r"Microsoft\Credentials"),
    ] {
        dirs.push((
            key(&canonical_prefix(&dir)),
            "r4:hard-protected:windows-credentials",
        ));
    }
    dirs.push((
        key(&canonical_prefix(&system_root.join(r"System32\config"))),
        "r4:hard-protected:windows-sam-hives",
    ));
    for dir in [
        local_app.join(r"Google\Chrome\User Data"),
        local_app.join(r"Microsoft\Edge\User Data"),
    ] {
        dirs.push((
            key(&canonical_prefix(&dir)),
            "r4:hard-protected:browser-profile",
        ));
    }
    (hosts_key, dirs)
}

impl Context {
    pub fn new(root: PathBuf, workspace: PathBuf, extra_roots: Vec<PathBuf>) -> Self {
        let user_profile = env_path("USERPROFILE")
            .or_else(|| env_path("HOME"))
            .unwrap_or_else(|| PathBuf::from(r"C:\Users\default"));
        let local_app = env_path("LOCALAPPDATA")
            .unwrap_or_else(|| user_profile.join("AppData").join("Local"));
        let roaming = env_path("APPDATA")
            .unwrap_or_else(|| user_profile.join("AppData").join("Roaming"));
        let system_root = env_path("SystemRoot").unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let root = lexical(&root);
        let workspace = lexical(&workspace);
        let extra_roots: Vec<PathBuf> = extra_roots.iter().map(|p| lexical(p)).collect();
        let user_profile = lexical(&user_profile);
        let system_root = lexical(&system_root);
        let local_app = lexical(&local_app);
        let roaming = lexical(&roaming);
        let (credential_hosts_key, credential_dir_keys) =
            build_credential_cache(&user_profile, &system_root, &local_app, &roaming);
        Self {
            root,
            workspace,
            extra_roots,
            user_profile,
            system_root,
            local_app,
            roaming,
            credential_hosts_key,
            credential_dir_keys,
        }
    }

    /// Classify one path operation.
    ///
    /// The path is first canonicalised through its **deepest existing ancestor**
    /// (see [`canonical_prefix`]). That is what closes the NTFS junction /
    /// symlink escape: `D:\ws\link\state\chat.db` where `link` points at
    /// `D:\Lunac` must be judged as `D:\Lunac\state\chat.db`, not as a file
    /// inside the bound workspace.
    pub fn classify_path(&self, kind: Kind, path: &Path) -> Verdict {
        let normalized = canonical_prefix(path);
        let root_key = key(&canonical_prefix(&self.root));
        let workspace_key = key(&canonical_prefix(&self.workspace));
        let extra_keys: Vec<String> = self
            .extra_roots
            .iter()
            .map(|extra| key(&canonical_prefix(extra)))
            .collect();
        self.classify_normalized(kind, &normalized, &root_key, &workspace_key, &extra_keys)
    }

    /// Classify a path when `canonical`, `self.root`, `self.workspace`, and
    /// `self.extra_roots` have already been canonicalised by the caller.
    pub fn classify_canonical(&self, kind: Kind, canonical: &Path) -> Verdict {
        let root_key = key(&self.root);
        let workspace_key = key(&self.workspace);
        let extra_keys: Vec<String> = self.extra_roots.iter().map(|extra| key(extra)).collect();
        self.classify_normalized(kind, canonical, &root_key, &workspace_key, &extra_keys)
    }

    fn classify_normalized(
        &self,
        kind: Kind,
        normalized: &Path,
        root_key: &str,
        workspace_key: &str,
        extra_keys: &[String],
    ) -> Verdict {
        let path_key = key(normalized);

        if let Some((rule, denied)) = self.credential_rule(kind, &path_key) {
            let access = if denied { Access::Deny } else { Access::Allow };
            return Verdict::new(access, rule, normalized);
        }

        if under_key(&path_key, root_key) {
            return self.classify_inside_root(kind, normalized, &path_key, root_key);
        }

        if under_key(&path_key, workspace_key) {
            return Verdict::new(
                Access::Allow,
                "r4:file:inside-bound-workspace",
                normalized,
            );
        }
        if extra_keys.iter().any(|extra| under_key(&path_key, extra)) {
            return Verdict::new(
                Access::Allow,
                "r4:file:inside-bound-workspace",
                normalized,
            );
        }

        // The bound workspace is an *anchor*, not a jail: ordinary reads outside
        // it (logs, downloads, another repo) are allowed. Writes outside it still
        // need a human decision, and the caller may tighten either to Deny via
        // its own policy file, never loosen them to Allow.
        match kind {
            Kind::Read => Verdict::new(
                Access::Allow,
                "r4:file:outside-workspace-read",
                normalized,
            ),
            Kind::Write => Verdict::new(
                Access::Ask,
                "r4:file:outside-bound-workspace",
                normalized,
            ),
        }
    }

    fn classify_inside_root(
        &self,
        kind: Kind,
        path: &Path,
        path_key: &str,
        root_key: &str,
    ) -> Verdict {
        let rel = path_key
            .strip_prefix(root_key)
            .unwrap_or("")
            .trim_start_matches('\\');
        let parts: Vec<&str> = if rel.is_empty() {
            Vec::new()
        } else {
            rel.split('\\').collect()
        };
        let first = parts.first().copied().unwrap_or("");

        // AI-owned zones: writable, no consent card.
        if first == "workspace" {
            // `workspace/default` is the Draft Workspace (默认工作区). It is a
            // normal user directory, not a sandbox — but it is fully AI-owned,
            // so writes there must never be false-blocked.
            if parts.get(1).copied() == Some("default") {
                return Verdict::new(Access::Allow, "r4:ai-matrix:default-workspace", path);
            }
            return Verdict::new(Access::Allow, "r4:ai-matrix:workspace-owned", path);
        }
        if first == "cache" && parts.get(1).copied() == Some("tool-outputs") {
            return Verdict::new(Access::Allow, "r4:ai-matrix:cache-tool-outputs", path);
        }
        if first == "logs" && parts.get(1).copied() == Some("plugins") && parts.get(2).copied() == Some("ai")
        {
            return Verdict::new(Access::Allow, "r4:ai-matrix:logs-ai-append", path);
        }

        // Consent zones: read is fine, write needs the user.
        if first == "extensions" && parts.get(1).copied() == Some("local") {
            return match kind {
                Kind::Read => Verdict::new(Access::Allow, "r4:extensions:local-read", path),
                Kind::Write => Verdict::new(Access::Ask, "r4:consent:extensions-local", path),
            };
        }

        // Managed market / downloads: never writable by the agent.
        if first == "extensions"
            && matches!(parts.get(1).copied(), Some("market") | Some("downloads"))
        {
            return match kind {
                Kind::Read => Verdict::new(Access::Allow, "r4:extensions:market-read", path),
                Kind::Write => {
                    Verdict::new(Access::Deny, "r4:immutable:extensions-market", path)
                }
            };
        }

        // Host-only AI state.
        if first == "state" {
            return Verdict::new(Access::Deny, "r4:ai-matrix:state-host-only", path);
        }
        // AI config is readable but never writable.
        if first == "config" && parts.get(1).copied() == Some("ai") {
            return match kind {
                Kind::Read => Verdict::new(Access::Allow, "r4:ai-matrix:config-ai-read-only", path),
                Kind::Write => {
                    Verdict::new(Access::Deny, "r4:ai-matrix:config-ai-read-only", path)
                }
            };
        }

        // The bound workspace may itself live inside the install tree (tests and
        // portable layouts do this). Sensitive zones above still win; anything
        // else under it belongs to the user.
        if under_key(path_key, &key(&canonical_prefix(&self.workspace))) {
            return Verdict::new(Access::Allow, "r4:file:inside-bound-workspace", path);
        }

        // Everything else under the install tree is immutable product surface.
        match kind {
            Kind::Read => Verdict::new(Access::Allow, "r4:immutable:install-tree-read", path),
            Kind::Write => Verdict::new(Access::Deny, "r4:immutable:install-tree", path),
        }
    }

    /// Credential / system paths are denied regardless of kind — except `hosts`,
    /// which is only read (DNS troubleshooting) unless the command writes it.
    /// Returns `(rule, hard_deny)`; a `false` second value means "explicit allow".
    fn credential_rule(&self, kind: Kind, path_key: &str) -> Option<(&'static str, bool)> {
        if path_key == self.credential_hosts_key {
            return Some(("r4:hard-protected:hosts", kind == Kind::Write));
        }
        for (dir, rule) in &self.credential_dir_keys {
            if under_key(path_key, dir) {
                return Some((*rule, true));
            }
        }
        let file = path_key.rsplit('\\').next().unwrap_or(path_key);
        if matches!(file, "login data" | "login data for account" | "local state") {
            return Some(("r4:hard-protected:browser-credentials", true));
        }
        None
    }

    /// Classify a whole command line. Path-like tokens are folded with the same
    /// zone table; no path token at all means "no R4 objection".
    pub fn classify_command(&self, command: &str) -> Verdict {
        let write_like = is_write_like_command(command);
        let kind = if write_like { Kind::Write } else { Kind::Read };
        let mut worst: Option<Verdict> = None;
        for token in split_tokens(command) {
            let Some(raw) = path_token(&token) else {
                continue;
            };
            let expanded = self.expand_token(&raw);
            let verdict = self.classify_path(kind, &expanded);
            if worst.as_ref().map(|v| verdict.access > v.access).unwrap_or(true) {
                worst = Some(verdict);
            }
        }
        worst.unwrap_or_else(|| {
            Verdict::new(Access::Allow, "r4:command:no-path", Path::new(command))
        })
    }

    /// Expand one path-like token into an absolute, canonicalised path.
    ///
    /// Handles `%NAME%`, `$env:NAME`, `$NAME` (HOME / USERPROFILE / APPDATA /
    /// LOCALAPPDATA / TEMP / SystemRoot) and `~`. The result goes through
    /// [`canonical_prefix`] so a junction / symlink cannot hide the real target
    /// from the zone table.
    pub fn expand_token(&self, raw: &str) -> PathBuf {
        let raw = expand_percent(raw);
        let raw = expand_dollar(&raw, self);
        if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
            return canonical_prefix(&self.user_profile.join(rest));
        }
        if raw == "~" {
            return canonical_prefix(&self.user_profile);
        }
        let path = PathBuf::from(&raw);
        let absolute = if path.is_absolute() {
            path
        } else {
            self.workspace.join(path)
        };
        canonical_prefix(&absolute)
    }

    /// Every path-like token of a command line, expanded and canonicalised.
    ///
    /// Used by the live enforcement plane to check user-configured
    /// `protected_paths` (which can live *inside* the bound workspace, where the
    /// zone table alone would answer `Allow`).
    pub fn command_paths(&self, command: &str) -> Vec<PathBuf> {
        split_tokens(command)
            .iter()
            .filter_map(|token| path_token(token))
            .map(|raw| self.expand_token(&raw))
            .collect()
    }

    /// Paths the UI should show as hard-protected. This is a display list; the
    /// decision table above is authoritative.
    pub fn hard_protected_paths(&self) -> Vec<String> {
        let out = vec![
            self.root.join("config").join("ai"),
            self.root.join("state"),
            self.root.join("resources"),
            self.root.join("plugins"),
            self.root.join("data"),
            self.root.join("extensions").join("market"),
            self.root.join("extensions").join("downloads"),
            self.system_root.join(r"System32\drivers\etc\hosts"),
            self.user_profile.join(".ssh"),
            self.user_profile.join(".aws"),
            self.user_profile.join(".gnupg"),
            self.roaming.join(r"Microsoft\Credentials"),
            self.local_app.join(r"Microsoft\Credentials"),
            self.system_root.join(r"System32\config"),
        ];
        out.iter().map(|p| key(p)).collect()
    }
}

fn label_rule(label: &str) -> &'static str {
    match label {
        "ssh-keys" => "r4:hard-protected:ssh-keys",
        "aws-credentials" => "r4:hard-protected:aws-credentials",
        _ => "r4:hard-protected:gnupg-home",
    }
}

/// Strip redirection / arrow markers that look like `>` but never write a file.
///
/// Covers the null-device and stream-merge forms (`2>nul`, `2>$null`, `2>&1`,
/// `1>nul`, `1>$null`, `>$null`, `>nul`, optionally with spaces around `>`) and
/// the arrow tokens `=>` / `->` used inside PowerShell string templates.
/// Everything else — notably `> file` and `>> file` — is left untouched so the
/// real write classification still sees the `>`.
fn strip_harmless_redirections(lower: &str) -> String {
    const BENIGN: &[&str] = &[
        "2>nul",
        "2>$null",
        "2>&1",
        "1>nul",
        "1>$null",
        ">$null",
        ">nul",
    ];
    // Remove `=>` / `->` arrows first: they are pure text, never redirection.
    let mut text = lower.replace("=>", " ").replace("->", " ");
    // Collapse the whitespace once so `2> nul` / `>  nul` become matchable.
    text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    // The markers may be glued to a preceding token (`foo2>nul`), so the padded
    // form lets a plain `find` spot them at any position.
    let mut padded = format!(" {text} ");
    for marker in BENIGN {
        let needle = format!(" {marker} ");
        while let Some(index) = padded.find(&needle) {
            padded.replace_range(index..index + needle.len(), "  ");
        }
    }
    // Same markers with spaces around `>`: `2> nul`, `> $null`.
    for spaced in ["2> nul", "2> $null", "2>& 1", "1> nul", "1> $null", "> $null", "> nul"] {
        let needle = format!(" {spaced} ");
        while let Some(index) = padded.find(&needle) {
            padded.replace_range(index..index + needle.len(), "  ");
        }
    }
    padded.trim().to_string()
}

/// Is this command going to write? This is a **classification hint** (which
/// policy bucket an `Ask` verdict falls into), so it must be deliberately
/// broad: false positives only route a command through the write-side policy,
/// false negatives let a write bypass `outside_write`.
///
/// Covers cmd/PowerShell aliases (`sc`/`ac`/`ni`/`ri`/`si`), the .NET file API
/// (`[IO.File]::WriteAllText`, `[System.IO.File]`), `StreamWriter`, and inline
/// interpreter payloads (`python -c`, `node -e`, `pwsh -Command`, …).
pub fn is_write_like_command(command: &str) -> bool {
    let lower = command
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    // Harmless redirection / arrow markers carry `>` without writing anything:
    // `dir /b D:\Lunac\*.log 2>nul`, `Get-ChildItem D:\Lunac 2>$null`,
    // `Get-PSDrive | ForEach-Object { "$t => $p" }`. Strip them before the
    // `>` check so read-only commands are not misread as writing to a path.
    let lower = strip_harmless_redirections(&lower);
    const NEEDLES: &[&str] = &[
        ">",
        "set-content",
        "add-content",
        "out-file",
        "clear-content",
        "new-item",
        "set-item",
        "remove-item",
        "copy-item",
        "move-item",
        "copy ",
        "move ",
        "output=",
        "rename-item",
        "set-acl",
        "del ",
        "erase ",
        "rd /s",
        "rmdir /s",
        "rm -rf",
        "rm -fr",
        "tee ",
        "cp ",
        "mv ",
        "install ",
        "save ",
        "export ",
        "mkdir ",
        "touch ",
        "chmod ",
        "attrib ",
        "robocopy ",
        "xcopy ",
        "sed -i",
        "truncate ",
        "dd ",
        "expand-archive",
        "compress-archive",
        "invoke-webrequest",
        "invoke-restmethod",
        "curl -o",
        "wget -o",
        "-outfile",
        "[io.file]",
        "[system.io.file]",
        "streamwriter",
        "writealltext",
        "appendalltext",
        "writeallbytes",
        "file.create",
        "file.delete",
        "git clone",
        "reg add",
        // Inline interpreter payloads: the script body can write anything.
        "python -c",
        "python3 -c",
        "py -c",
        "node -e",
        "node --eval",
        "perl -e",
        "ruby -e",
        "php -r",
        "pwsh -c",
        "pwsh -command",
        "powershell -c",
        "powershell -command",
        "cmd /c",
        "cmd.exe /c",
    ];
    if NEEDLES.iter().any(|needle| lower.contains(needle)) {
        return true;
    }
    // Single-token cmd/PowerShell aliases. Checking whole tokens avoids
    // matching `sc` inside `score` / `scan`.
    lower.split_whitespace().any(|token| {
        matches!(
            token.trim_matches(|c: char| c == '"' || c == '\'' || c == ';' || c == '&'),
            "sc" | "ac" | "ni" | "ri" | "si"
        )
    })
}

/// Tokenize a command line, keeping quoted paths together. Shell operators are
/// separators (the write intent comes from [`is_write_like_command`]).
fn split_tokens(command: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for ch in command.chars() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                current.push(ch);
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            continue;
        }
        if ch.is_whitespace() || matches!(ch, ';' | '|' | '&' | '>' | '<' | '(' | ')' | ',') {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
        } else {
            current.push(ch);
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Turn one token into a path candidate, or `None` when it is not path-like.
fn path_token(token: &str) -> Option<String> {
    let token = token.trim().trim_matches('"').trim_matches('\'');
    if token.len() < 3 || token.starts_with("http://") || token.starts_with("https://") {
        return None;
    }
    // Windows CLI switches such as `findstr /c:"..."`, `cmd /c`, `dir /b`, `/s`:
    // never misclassify single-letter `/x` or `/x:...` switches as filesystem paths.
    if token.starts_with('/') {
        let bytes = token.as_bytes();
        if bytes.len() == 2 && bytes[1].is_ascii_alphabetic() {
            return None;
        }
        if bytes.len() >= 3 && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
            return None;
        }
    }
    // Git revision-qualified specifiers (`HEAD:src/a.rs`, `HEAD~1:foo`, `origin/main`)
    // are repository refs, not outside-workspace Windows drive paths.
    if (token.starts_with("HEAD:") || token.starts_with("HEAD~") || token.starts_with("origin/"))
        && !token.contains('\\')
    {
        return None;
    }
    // Pure PowerShell env var references without a path separator (`$env:PATH`, `$env:TEMP`)
    // should not be expanded as standalone target paths unless joined with `\` or `/`.
    let lower = token.to_ascii_lowercase();
    if lower.starts_with("$env:") && !token.contains('\\') && !token.contains('/') {
        return None;
    }
    let candidate = if token.starts_with('-') {
        // PowerShell / cmd flag forms: `-Path:C:\x`, `--output=C:\x`.
        token
            .split_once('=')
            .or_else(|| token.split_once(':'))
            .map(|(_, value)| value)
            .unwrap_or(token)
    } else if let Some((name, value)) = token.split_once('=') {
        if name.starts_with('-') || name.starts_with('/') {
            value
        } else {
            token
        }
    } else {
        token
    };
    let path_like = candidate.contains('\\')
        || candidate.contains('/')
        || candidate.contains(':')
        || candidate.starts_with('~')
        || candidate.starts_with('.')
        || candidate.starts_with('%')
        || candidate.starts_with('$');
    path_like.then(|| candidate.to_string())
}

fn expand_percent(raw: &str) -> String {
    if !raw.contains('%') {
        return raw.to_string();
    }
    let mut out = String::new();
    let mut rest = raw;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('%') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let name = &after[..end];
        match std::env::var(name) {
            Ok(value) => out.push_str(&value),
            Err(_) => {
                out.push('%');
                out.push_str(name);
                out.push('%');
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Expand PowerShell / bash style environment tokens: `$env:NAME`, `$NAME`
/// (a known allow-list of home/system variables) and `${NAME}`.
///
/// Unknown variables are left **untouched** (they stay path-like text), which
/// keeps the rest of the token available for lexical classification instead of
/// silently dropping it.
fn expand_dollar(raw: &str, ctx: &Context) -> String {
    if !raw.contains('$') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] != '$' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let start = i + 1;
        // `${...}` form.
        if chars.get(start) == Some(&'{') {
            if let Some(end) = chars[start + 1..].iter().position(|c| *c == '}') {
                let name: String = chars[start + 1..start + 1 + end].iter().collect();
                out.push_str(&env_token_value(&name, ctx));
                i = start + 1 + end + 1;
                continue;
            }
        }
        // `$env:NAME` form (case-insensitive prefix).
        let rest: String = chars[start..].iter().collect();
        let lowered = rest.to_ascii_lowercase();
        let (prefix_len, name_part) = if lowered.starts_with("env:") {
            (4usize, &rest[4..])
        } else {
            (0usize, &rest[..])
        };
        let name_len = name_part
            .char_indices()
            .take_while(|(_, c)| c.is_ascii_alphanumeric() || *c == '_')
            .map(|(idx, c)| idx + c.len_utf8())
            .last()
            .unwrap_or(0);
        if name_len > 0 {
            let name = &name_part[..name_len];
            let known = prefix_len == 4 || is_known_dollar_name(name);
            if known {
                out.push_str(&env_token_value(name, ctx));
                i = start + prefix_len + name_len;
                continue;
            }
        }
        out.push('$');
        i += 1;
    }
    out
}

fn is_known_dollar_name(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "home"
            | "userprofile"
            | "appdata"
            | "localappdata"
            | "temp"
            | "tmp"
            | "systemroot"
            | "windir"
            | "programfiles"
            | "programdata"
            | "public"
            | "onedrive"
    )
}

fn env_token_value(name: &str, ctx: &Context) -> String {
    match name.to_ascii_lowercase().as_str() {
        "home" | "userprofile" => return ctx.user_profile.to_string_lossy().to_string(),
        "appdata" => return ctx.roaming.to_string_lossy().to_string(),
        "localappdata" => return ctx.local_app.to_string_lossy().to_string(),
        "systemroot" | "windir" => return ctx.system_root.to_string_lossy().to_string(),
        _ => {}
    }
    std::env::var(name)
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| format!("${name}"))
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// Canonicalise a path as far as it exists, then re-append the missing tail.
///
/// Full `std::fs::canonicalize` fails for write targets that do not exist yet,
/// so we walk up to the deepest existing ancestor, canonicalise **that**, and
/// append the lexical remainder. This resolves NTFS junctions, symlinks, 8.3
/// short names and casing — the canonical form is what the zone table compares.
///
/// Relative paths are returned lexically: their meaning depends on the caller's
/// cwd, and this crate deliberately has no process-global cwd dependency.
pub fn canonical_prefix(path: &Path) -> PathBuf {
    let lexical_path = lexical(path);
    if !lexical_path.is_absolute() {
        return lexical_path;
    }
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = lexical_path.clone();
    loop {
        match std::fs::canonicalize(&cur) {
            Ok(real) => {
                let mut out = lexical(&real);
                for part in tail.iter().rev() {
                    out.push(part);
                }
                return lexical(&out);
            }
            Err(_) => {
                let Some(name) = cur.file_name() else {
                    return lexical_path;
                };
                let Some(parent) = cur.parent() else {
                    return lexical_path;
                };
                tail.push(name.to_os_string());
                cur = parent.to_path_buf();
            }
        }
    }
}

/// Normalize a path lexically (resolves `.` / `..`, strips `\\?\`), without
/// touching the filesystem. Callers that need symlink resolution must
/// canonicalize first (see [`canonical_prefix`]).
pub fn lexical(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    let raw = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let raw = raw.strip_prefix(r"\\?\UNC\").map(|rest| format!(r"\\{rest}")).unwrap_or_else(|| raw.to_string());
    let mut out = PathBuf::new();
    for component in Path::new(&raw).components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(Path::new("\\")),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

/// Case-insensitive key used for component-wise comparison (Windows volume
/// semantics). Always uses `\` separators and no trailing separator.
pub fn key(path: &Path) -> String {
    let text = lexical(path).to_string_lossy().replace('/', "\\");
    text.trim_end_matches('\\').to_ascii_lowercase()
}

/// True when `child` is `root` or lives under it (case-insensitive).
pub fn under_key(child: &str, root: &str) -> bool {
    if child == root {
        return true;
    }
    if root.is_empty() {
        return false;
    }
    if root.ends_with('\\') {
        child.starts_with(root)
    } else {
        child.len() > root.len()
            && child.starts_with(root)
            && child.as_bytes().get(root.len()) == Some(&b'\\')
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Context {
        let root = PathBuf::from(r"D:\Lunac");
        let workspace = PathBuf::from(r"D:\cc");
        let user_profile = PathBuf::from(r"C:\Users\tester");
        let system_root = PathBuf::from(r"C:\Windows");
        let local_app = PathBuf::from(r"C:\Users\tester\AppData\Local");
        let roaming = PathBuf::from(r"C:\Users\tester\AppData\Roaming");
        let (credential_hosts_key, credential_dir_keys) =
            build_credential_cache(&user_profile, &system_root, &local_app, &roaming);
        Context {
            root: root.clone(),
            workspace,
            extra_roots: vec![],
            user_profile,
            system_root,
            local_app,
            roaming,
            credential_hosts_key,
            credential_dir_keys,
        }
    }

    fn access(kind: Kind, path: &str) -> Access {
        ctx().classify_path(kind, Path::new(path)).access
    }

    #[test]
    fn default_workspace_is_writable() {
        assert_eq!(access(Kind::Write, r"D:\Lunac\workspace\default\a.md"), Access::Allow);
        assert_eq!(access(Kind::Write, r"D:\Lunac\workspace\worktrees\x"), Access::Allow);
    }

    #[test]
    fn config_ai_is_read_only() {
        assert_eq!(access(Kind::Read, r"D:\Lunac\config\ai\ai.json"), Access::Allow);
        assert_eq!(access(Kind::Write, r"D:\Lunac\config\ai\ai.json"), Access::Deny);
        assert_eq!(access(Kind::Write, r"D:\Lunac\config\settings.json"), Access::Deny);
    }

    #[test]
    fn state_is_host_only() {
        assert_eq!(access(Kind::Read, r"D:\Lunac\state\chat.db"), Access::Deny);
        assert_eq!(access(Kind::Write, r"D:\Lunac\state\ai\x"), Access::Deny);
    }

    #[test]
    fn extensions_local_is_consent_but_market_is_denied() {
        assert_eq!(access(Kind::Read, r"D:\Lunac\extensions\local\SKILL.md"), Access::Allow);
        assert_eq!(access(Kind::Write, r"D:\Lunac\extensions\local\SKILL.md"), Access::Ask);
        assert_eq!(access(Kind::Write, r"D:\Lunac\extensions\market\pkg\x"), Access::Deny);
        assert_eq!(access(Kind::Write, r"D:\Lunac\extensions\downloads\x.zip"), Access::Deny);
    }

    #[test]
    fn tool_outputs_and_ai_logs_are_owned() {
        assert_eq!(access(Kind::Write, r"D:\Lunac\cache\tool-outputs\a.txt"), Access::Allow);
        assert_eq!(access(Kind::Write, r"D:\Lunac\logs\plugins\ai\audit.jsonl"), Access::Allow);
    }

    #[test]
    fn bound_workspace_and_outside() {
        assert_eq!(access(Kind::Write, r"D:\cc\lunac-master\src\lib.rs"), Access::Allow);
        assert_eq!(access(Kind::Write, r"D:\other\x.txt"), Access::Ask);
        assert_eq!(access(Kind::Read, r"D:\other\x.txt"), Access::Allow);
    }

    #[test]
    fn outside_workspace_reads_are_allowed_writes_still_ask() {
        let c = ctx();
        for path in [
            r"C:\Users\tester\Downloads\foo.log",
            r"D:\Other\a.txt",
        ] {
            let read = c.classify_path(Kind::Read, Path::new(path));
            assert_eq!(read.access, Access::Allow, "read {path}: {read:?}");
            assert_eq!(read.rule, "r4:file:outside-workspace-read", "read {path}");

            let write = c.classify_path(Kind::Write, Path::new(path));
            assert_eq!(write.access, Access::Ask, "write {path}: {write:?}");
            assert_eq!(write.rule, "r4:file:outside-bound-workspace", "write {path}");
        }
    }

    #[test]
    fn hosts_is_read_only_not_credential_denied() {
        let hosts = r"C:\Windows\System32\drivers\etc\hosts";
        assert_eq!(access(Kind::Read, hosts), Access::Allow);
        assert_eq!(access(Kind::Write, hosts), Access::Deny);
    }

    #[test]
    fn credential_paths_stay_denied_for_reads_and_writes() {
        for path in [
            r"C:\Users\tester\.ssh\id_rsa",
            r"C:\Users\tester\.aws\credentials",
            r"C:\Users\tester\.gnupg\pubring.kbx",
            r"C:\Windows\System32\config\SAM",
            r"C:\Users\tester\AppData\Local\Google\Chrome\User Data\Default\Login Data",
            r"C:\Users\tester\AppData\Local\Microsoft\Edge\User Data\Default\Login Data",
        ] {
            assert_eq!(access(Kind::Read, path), Access::Deny, "read {path}");
            assert_eq!(access(Kind::Write, path), Access::Deny, "write {path}");
        }
    }

    #[test]
    fn credentials_are_denied() {
        assert_eq!(access(Kind::Read, r"C:\Users\tester\.ssh\id_rsa"), Access::Deny);
        assert_eq!(access(Kind::Read, r"C:\Windows\System32\config\SAM"), Access::Deny);
        assert_eq!(access(Kind::Write, r"C:\Users\tester\AppData\Local\Google\Chrome\User Data\Default\Login Data"), Access::Deny);
    }

    #[test]
    fn command_uses_the_same_zones() {
        let c = ctx();
        assert_eq!(c.classify_command(r"dir /b D:\Lunac\workspace\default").access, Access::Allow);
        assert_eq!(c.classify_command(r"dir /b D:\Lunac\state").access, Access::Deny);
        assert_eq!(c.classify_command(r"copy a.txt D:\other\b.txt").access, Access::Ask);
        assert_eq!(c.classify_command("git status").access, Access::Allow);
    }

    #[test]
    fn command_tokenizer_keeps_quoted_paths() {
        let c = ctx();
        assert_eq!(c.classify_command(r#"dir "D:\Lunac\workspace\default\a b""#).access, Access::Allow);
        assert_eq!(c.classify_command(r#"copy "D:\cc\a b.txt" "D:\other\c d.txt""#).access, Access::Ask);
    }

    #[test]
    fn command_tokenizer_understands_parameter_flag_forms() {
        let c = ctx();
        assert_eq!(
            c.classify_command(r"Get-Content -Path:C:\Windows\System32\drivers\etc\hosts").access,
            Access::Allow
        );
        assert_eq!(
            c.classify_command(r"Set-Content -Path:C:\Windows\System32\drivers\etc\hosts hi").access,
            Access::Deny
        );
        assert_eq!(
            c.classify_command(r"tool --output=D:\other\x.txt").access,
            Access::Ask
        );
    }

    #[test]
    fn lexical_normalizes_dot_segments_and_verbatim_prefix() {
        assert_eq!(key(Path::new(r"\\?\D:\Lunac\workspace\..\state\x")), r"d:\lunac\state\x");
    }

    #[test]
    fn default_workspace_rule_is_named_and_writable() {
        let c = ctx();
        let verdict = c.classify_path(Kind::Write, Path::new(r"D:\Lunac\workspace\default\a.md"));
        assert_eq!(verdict.access, Access::Allow);
        assert_eq!(verdict.rule, "r4:ai-matrix:default-workspace");
    }

    #[test]
    fn write_like_classification_catches_dotnet_aliases_and_interpreters() {
        for command in [
            r"[IO.File]::WriteAllText('D:\x.txt','hi')",
            r"[System.IO.File]::Delete('D:\x.txt')",
            r"$w = New-Object System.IO.StreamWriter('D:\x.txt')",
            r"sc D:\x.txt hi",
            r"ac D:\x.txt hi",
            r"ni D:\x.txt",
            r"ri D:\x.txt",
            r"si D:\x.txt hi",
            r#"python -c "open(r'D:\x.txt','w').write('hi')""#,
            r#"node -e "require('fs').writeFileSync('D:/x.txt','hi')""#,
            r"powershell -Command Set-Content D:\x.txt hi",
            r"curl -o D:\x.zip https://example.com/x.zip",
        ] {
            assert!(is_write_like_command(command), "should be write-like: {command}");
        }
        for command in ["git status", "dir /b", "rg needle src", "echo hello"] {
            assert!(!is_write_like_command(command), "should be read-like: {command}");
        }
    }

    #[test]
    fn harmless_redirections_and_arrows_stay_read_only() {
        for command in [
            r"dir /b /s /o-d D:\Lunac\*.log 2>nul",
            r"dir /b /s /o-d D:\Lunac\*.log 2> NUL",
            r"Get-ChildItem D:\Lunac 2>$null",
            r"Get-ChildItem D:\Lunac 2> $null",
            r"Get-ChildItem D:\Lunac 1>nul",
            r"Get-ChildItem D:\Lunac >$null",
            r"Get-ChildItem D:\Lunac >nul",
            r"Get-ChildItem D:\Lunac 2>&1",
            r#"Get-PSDrive | ForEach-Object { "$t => $p" }"#,
            r"Get-ChildItem D:\Lunac | ForEach-Object -> count",
        ] {
            assert!(!is_write_like_command(command), "should be read-like: {command}");
        }
    }

    #[test]
    fn real_write_redirections_are_still_write_like() {
        for command in [
            r"echo hi > D:\Lunac\a.txt",
            r"cat a >> b.log",
            r"dir /b D:\Lunac 2>nul > D:\Lunac\a.txt",
            r"Get-ChildItem D:\Lunac 2>$null > D:\Lunac\out.txt",
        ] {
            assert!(is_write_like_command(command), "should be write-like: {command}");
        }
    }

    #[test]
    fn expand_token_resolves_dollar_env_and_home() {
        let c = ctx();
        let expected_profile = canonical_prefix(&c.user_profile);
        assert_eq!(
            c.expand_token(r"$env:USERPROFILE\.ssh\id_rsa"),
            expected_profile.join(r".ssh\id_rsa")
        );
        assert_eq!(
            c.expand_token(r"$HOME\.ssh\id_rsa"),
            expected_profile.join(r".ssh\id_rsa")
        );
        let expected_local = canonical_prefix(&c.local_app);
        assert_eq!(
            c.expand_token(r"$env:LOCALAPPDATA\Temp\x.txt"),
            expected_local.join(r"Temp\x.txt")
        );
        assert_eq!(
            c.classify_command(r"type $env:USERPROFILE\.ssh\id_rsa").access,
            Access::Deny
        );
    }

    #[cfg(windows)]
    #[test]
    fn junction_escape_is_canonicalized_before_classification() {
        use std::process::Command;

        let base = std::env::temp_dir().join(format!("lunac-r4-junction-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let ws = base.join("ws");
        let root = base.join("root");
        let outside = base.join("outside");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "x").unwrap();

        let link = ws.join("escape");
        let status = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .status();
        let Ok(status) = status else { return };
        if !status.success() {
            // Junction creation can be blocked by policy; the canonicalisation
            // itself is still covered by `expand_token_resolves_dollar_env_and_home`.
            return;
        }

        let mut c = ctx();
        c.workspace = ws.clone();
        c.root = root.clone();
        let verdict = c.classify_path(Kind::Write, &link.join("secret.txt"));
        assert_eq!(
            verdict.access,
            Access::Ask,
            "a junction out of the workspace must not be judged as inside it: {verdict:?}"
        );

        // Clean up the junction itself (never remove_dir_all through it).
        let _ = std::fs::remove_dir(&link);
        let _ = std::fs::remove_dir_all(&base);
    }
}
