//! B2B Security Policy, Workspace Jail, Approval Gate, and Destructive Command Guard.
//!
//! Enforced in-process BEFORE any tool executes — zero stdio MITM fragility.

pub mod audit;

use crate::llm::BoxFuture;
use parking_lot::Mutex;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PolicyMode {
    /// IT audit / diagnostic mode — hard-blocks all mutating and exec tools.
    ReadOnly,
    /// Auto-allows safe workspace ops; pauses on destructive/external/admin ops via ApprovalGate.
    #[default]
    Ask,
    /// Unattended service / CI mode — denies destructive/external/admin ops without prompting.
    Block,
    /// Autonomous mode — allows workspace mutations & commands (still enforces tamper protection).
    Allow,
}

impl PolicyMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "readonly",
            Self::Ask => "ask",
            Self::Block => "block",
            Self::Allow => "allow",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "readonly" | "read-only" | "read_only" => Self::ReadOnly,
            "block" => Self::Block,
            "allow" => Self::Allow,
            _ => Self::Ask,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolPack {
    Fs,
    Edit,
    Exec,
    WinDiag,
    WinAdmin,
    Web,
    Mcp,
    Browser,
    Swarm,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolPackPolicy {
    pub fs: bool,
    pub edit: bool,
    pub exec: bool,
    pub win_diag: bool,
    pub win_admin: bool,
    pub web: bool,
    pub mcp: bool,
    pub browser: bool,
    pub swarm: bool,
}

impl Default for ToolPackPolicy {
    fn default() -> Self {
        Self {
            fs: true,
            edit: true,
            exec: true,
            win_diag: true,
            win_admin: true,
            web: true,
            mcp: true,
            browser: false,
            swarm: true,
        }
    }
}

impl ToolPackPolicy {
    pub fn is_enabled(&self, pack: ToolPack) -> bool {
        match pack {
            ToolPack::Fs => self.fs,
            ToolPack::Edit => self.edit,
            ToolPack::Exec => self.exec,
            ToolPack::WinDiag => self.win_diag,
            ToolPack::WinAdmin => self.win_admin,
            ToolPack::Web => self.web,
            ToolPack::Mcp => self.mcp,
            ToolPack::Browser => self.browser,
            ToolPack::Swarm => self.swarm,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyDecision {
    Allow,
    Ask {
        reason: String,
        summary: String,
    },
    Deny {
        reason: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalRequest {
    pub request_id: String,
    pub session_id: String,
    pub agent_id: String,
    pub turn_id: String,
    pub call_id: String,
    pub tool_name: String,
    pub reason: String,
    pub summary: String,
    pub args: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalOutcome {
    pub approved: bool,
    pub reason: Option<String>,
    #[serde(default)]
    pub apply_to_turn: bool,
}

pub trait ApprovalGate: Send + Sync {
    fn request_approval<'a>(&'a self, req: ApprovalRequest) -> BoxFuture<'a, ApprovalOutcome>;
}

/// Default non-interactive gate for unattended services / tests: denies anything needing approval.
pub struct AutoDenyGate;

impl ApprovalGate for AutoDenyGate {
    fn request_approval<'a>(&'a self, req: ApprovalRequest) -> BoxFuture<'a, ApprovalOutcome> {
        Box::pin(async move {
            ApprovalOutcome {
                approved: false,
                reason: Some(format!("No interactive approval gate ({})", req.reason)),
                apply_to_turn: false,
            }
        })
    }
}

/// Gate that approves every request (useful in unit tests or explicit CLI --yes).
pub struct AutoAllowGate;

impl ApprovalGate for AutoAllowGate {
    fn request_approval<'a>(&'a self, _req: ApprovalRequest) -> BoxFuture<'a, ApprovalOutcome> {
        Box::pin(async move {
            ApprovalOutcome {
                approved: true,
                reason: None,
                apply_to_turn: false,
            }
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuardRuleEntry {
    pub id: String,
    pub label: String,
    pub pattern: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuardRulesFile {
    pub rules: Vec<GuardRuleEntry>,
}

#[derive(Clone)]
struct CompiledRule {
    label: String,
    regex: Regex,
}

#[derive(Clone)]
struct CachedRules {
    mtime: Option<SystemTime>,
    compiled: Vec<CompiledRule>,
}

#[derive(Debug, Clone)]
pub struct WorkspacePolicy {
    pub allowed_roots: Vec<PathBuf>,
    pub allow_external_reads: bool,
    pub protected_paths: Vec<PathBuf>,
}

impl WorkspacePolicy {
    pub fn single_root(root: impl Into<PathBuf>) -> Self {
        let root_pb = canonicalize_best_effort(&root.into());
        Self {
            allowed_roots: vec![root_pb],
            allow_external_reads: false,
            protected_paths: Vec::new(),
        }
    }

    pub fn primary_root(&self) -> Option<&Path> {
        self.allowed_roots.first().map(PathBuf::as_path)
    }

    pub fn with_protected_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.protected_paths.push(canonicalize_best_effort(&path.into()));
        self
    }

    /// Resolves `raw_path` relative to `primary_root` (if relative) and checks
    /// workspace jail + tamper protection.
    pub fn resolve_and_check(
        &self,
        raw_path: &str,
        for_write: bool,
    ) -> Result<PathBuf, String> {
        let trimmed = raw_path.trim();
        if trimmed.is_empty() {
            return Err("Path cannot be empty".to_string());
        }
        let candidate = PathBuf::from(trimmed);
        let joined = if candidate.is_absolute() {
            candidate
        } else if let Some(root) = self.primary_root() {
            root.join(candidate)
        } else {
            return Err("Relative path requires an active workspace root".to_string());
        };

        let resolved = canonicalize_best_effort(&joined);

        // Tamper check always applies on writes (even in Allow mode).
        if for_write && self.is_protected_path(&resolved) {
            return Err(format!(
                "Protected policy/audit path (tamper protection): {}",
                resolved.display()
            ));
        }

        if self.allowed_roots.is_empty() {
            return Ok(resolved);
        }

        let in_jail = self.allowed_roots.iter().any(|root| path_starts_with_ci(&resolved, root));
        if in_jail {
            return Ok(resolved);
        }

        if !for_write && self.allow_external_reads {
            return Ok(resolved);
        }

        Err(format!(
            "Path escapes allowed workspace root(s): {}",
            resolved.display()
        ))
    }

    pub fn is_protected_path(&self, resolved: &Path) -> bool {
        let norm = normalize_for_compare(resolved);
        if norm.ends_with("native-harness-guard.json")
            || norm.ends_with("harness-delete-guard.json")
            || norm.ends_with("audit.jsonl")
        {
            return true;
        }
        self.protected_paths
            .iter()
            .any(|p| path_starts_with_ci(resolved, p))
    }
}

/// Canonicalizes `path` if it exists; otherwise canonicalizes the deepest
/// existing ancestor and lexically normalizes remaining components so symlink /
/// junction escapes and `..` traversals cannot bypass the workspace jail.
pub fn canonicalize_best_effort(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return strip_win_verbatim_prefix(canon);
    }

    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = path.to_path_buf();
    loop {
        if cur.exists() {
            let base = std::fs::canonicalize(&cur)
                .map(strip_win_verbatim_prefix)
                .unwrap_or(cur);
            let mut out = base;
            for seg in tail.into_iter().rev() {
                out.push(seg);
            }
            return lexical_normalize(&out);
        }
        match cur.file_name() {
            Some(name) => {
                tail.push(name.to_os_string());
                if !cur.pop() {
                    break;
                }
            }
            None => break,
        }
    }
    lexical_normalize(path)
}

fn strip_win_verbatim_prefix(p: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(s) = p.to_str() {
            if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
                return PathBuf::from(format!(r"\\{rest}"));
            }
            if let Some(rest) = s.strip_prefix(r"\\?\") {
                return PathBuf::from(rest);
            }
        }
    }
    p
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn normalize_for_compare(p: &Path) -> String {
    let s = p.to_string_lossy().replace('/', "\\");
    let trimmed = s.trim_end_matches('\\');
    #[cfg(windows)]
    {
        trimmed.to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        trimmed.to_string()
    }
}

fn path_starts_with_ci(candidate: &Path, root: &Path) -> bool {
    let cand_s = normalize_for_compare(candidate);
    let root_s = normalize_for_compare(root);
    if cand_s == root_s {
        return true;
    }
    if root_s.is_empty() {
        return false;
    }
    cand_s.starts_with(&root_s)
        && cand_s
            .as_bytes()
            .get(root_s.len())
            .is_some_and(|&b| b == b'\\')
}

pub fn default_guard_rules() -> GuardRulesFile {
    GuardRulesFile {
        rules: vec![
            GuardRuleEntry {
                id: "ps-remove-item".into(),
                label: "PowerShell/CMD file delete".into(),
                pattern: r#"(?i)(?:^|[\s;|&("'])(?:remove-item|ri|del|erase|rmdir|rd|clear-content|clc)\b"#.into(),
            },
            GuardRuleEntry {
                id: "posix-rm".into(),
                label: "Shell rm/unlink".into(),
                pattern: r#"(?i)(?:^|[\s;|&("'])(?:rm|unlink|shred)(?:\s+|$)"#.into(),
            },
            GuardRuleEntry {
                id: "dotnet-io-delete".into(),
                label: ".NET / Object .Delete() call".into(),
                pattern: r"(?i)(?:\[(?:system\.)?io\.(?:file|directory)\]::delete\b|\.delete\s*\(|-name\s+['\x22]?delete\b)".into(),
            },
            GuardRuleEntry {
                id: "robocopy-purge".into(),
                label: "Robocopy mirror/purge".into(),
                pattern: r"(?i)\brobocopy(?:\.exe)?\b[^\r\n]*(?:/mir\b|/purge\b)".into(),
            },
            GuardRuleEntry {
                id: "recycle-bin-purge".into(),
                label: "Recycle Bin / cleanup purge".into(),
                pattern: r#"(?i)(?:^|[\s;|&("'])(?:clear-recyclebin|cleanmgr(?:\.exe)?)\b"#.into(),
            },
            GuardRuleEntry {
                id: "encoded-or-iex".into(),
                label: "Opaque PowerShell (-EncodedCommand / iex)".into(),
                pattern: r#"(?i)(?:-(?:enc|encodedcommand)\b|(?:^|[\s;|&("'])(?:invoke-expression|iex)\b)"#.into(),
            },
            GuardRuleEntry {
                id: "runtime-inline-delete".into(),
                label: "Script runtime file delete (Node/Python)".into(),
                pattern: r"(?i)\b(?:fs\.(?:unlink|rm)(?:sync)?|os\.(?:remove|unlink)|shutil\.rmtree|\.unlink\s*\()".into(),
            },
            GuardRuleEntry {
                id: "disk-destruction".into(),
                label: "Disk / partition / volume modification".into(),
                pattern: r#"(?i)(?:^|[\s;|&("'])(?:diskpart|format-volume|clear-disk|remove-partition|format\.com)\b"#.into(),
            },
            GuardRuleEntry {
                id: "registry-delete".into(),
                label: "Registry deletion".into(),
                pattern: r#"(?i)(?:^|[\s;|&("'])(?:reg(?:\.exe)?\s+delete|remove-itemproperty)\b"#.into(),
            },
            GuardRuleEntry {
                id: "system-service-delete".into(),
                label: "System service / recovery / ACL destruction".into(),
                pattern: r#"(?i)(?:^|[\s;|&("'])(?:sc(?:\.exe)?\s+delete|remove-service|bcdedit(?:\.exe)?\s+(?:/delete|/set\b[^\r\n]*recoveryenabled\s+no)|vssadmin(?:\.exe)?\s+delete|wbadmin(?:\.exe)?\s+delete|reagentc(?:\.exe)?\s+/disable|disable-computerrestore|cipher(?:\.exe)?\s+/w|icacls(?:\.exe)?\b[^\r\n]*/deny\b)"#.into(),
            },
            GuardRuleEntry {
                id: "firewall-net-delete".into(),
                label: "Firewall / network rule deletion".into(),
                pattern: r#"(?i)(?:^|[\s;|&("'])(?:remove-netfirewallrule|netsh(?:\.exe)?\s+.*\bdelete\b)"#.into(),
            },
            GuardRuleEntry {
                id: "git-destructive".into(),
                label: "Destructive git operation".into(),
                pattern: r"(?i)\bgit\s+(?:reset\s+--hard|clean\s+-[a-z]*f|rm\b|worktree\s+remove\b|push\s+(?:--force|-f)\b|branch\s+-D\b)".into(),
            },
        ],
    }
}

fn compile_rules(file: &GuardRulesFile) -> Vec<CompiledRule> {
    file.rules
        .iter()
        .filter_map(|entry| match Regex::new(&entry.pattern) {
            Ok(regex) => Some(CompiledRule {
                label: entry.label.clone(),
                regex,
            }),
            Err(e) => {
                log::warn!("[bw-agent/policy] invalid regex in rule '{}': {e}", entry.id);
                None
            }
        })
        .collect()
}

pub struct SecurityPolicy {
    mode: Mutex<PolicyMode>,
    packs: Mutex<ToolPackPolicy>,
    workspace: Mutex<WorkspacePolicy>,
    planning_read_only: AtomicBool,
    rules_path: Option<PathBuf>,
    rules_cache: Mutex<CachedRules>,
    extra_protected_needles: HashSet<String>,
}

impl SecurityPolicy {
    pub fn new(workspace: WorkspacePolicy, rules_path: Option<PathBuf>) -> Self {
        if let Some(ref p) = rules_path {
            if !p.is_file() {
                if let Some(parent) = p.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if let Ok(json) = serde_json::to_string_pretty(&default_guard_rules()) {
                    let _ = std::fs::write(p, format!("{json}\n"));
                }
            }
        }
        let mut ws = workspace;
        if let Some(ref p) = rules_path {
            ws = ws.with_protected_path(p.clone());
        }
        let initial = compile_rules(&default_guard_rules());
        let policy = Self {
            mode: Mutex::new(PolicyMode::Ask),
            packs: Mutex::new(ToolPackPolicy::default()),
            workspace: Mutex::new(ws),
            planning_read_only: AtomicBool::new(false),
            rules_path,
            rules_cache: Mutex::new(CachedRules {
                mtime: None,
                compiled: initial,
            }),
            extra_protected_needles: [
                "native-harness-guard.json",
                "audit.jsonl",
                "automations.json",
                "mcp-servers.json",
                "cloud-advisers.json",
            ]
            .into_iter()
            .map(str::to_string)
            .collect(),
        };
        policy.reload_rules_if_changed();
        policy
    }

    /// Creates an isolated per-turn/per-session policy snapshot inheriting current
    /// mode, packs, compiled guard rules, `allow_external_reads`, and tamper
    /// guards while keeping `planning_read_only` and `workspace` independent.
    pub fn clone_for_turn(&self, workspace: WorkspacePolicy) -> Self {
        self.reload_rules_if_changed();
        let mut ws = workspace;
        let inherit_ext = self.workspace.lock().allow_external_reads;
        ws.allow_external_reads = ws.allow_external_reads || inherit_ext;
        if let Some(ref p) = self.rules_path {
            let canon = canonicalize_best_effort(p);
            if !ws.protected_paths.contains(&canon) {
                ws.protected_paths.push(canon);
            }
        }
        let cached = self.rules_cache.lock().clone();
        Self {
            mode: Mutex::new(*self.mode.lock()),
            packs: Mutex::new(self.packs.lock().clone()),
            workspace: Mutex::new(ws),
            planning_read_only: AtomicBool::new(false),
            rules_path: self.rules_path.clone(),
            rules_cache: Mutex::new(cached),
            extra_protected_needles: self.extra_protected_needles.clone(),
        }
    }

    pub fn mode(&self) -> PolicyMode {
        *self.mode.lock()
    }

    pub fn set_mode(&self, mode: PolicyMode) {
        *self.mode.lock() = mode;
    }

    pub fn packs(&self) -> ToolPackPolicy {
        self.packs.lock().clone()
    }

    pub fn set_packs(&self, packs: ToolPackPolicy) {
        *self.packs.lock() = packs;
    }

    pub fn workspace(&self) -> WorkspacePolicy {
        self.workspace.lock().clone()
    }

    pub fn set_workspace(&self, workspace: WorkspacePolicy) {
        let mut ws = workspace;
        let prev_ext = self.workspace.lock().allow_external_reads;
        ws.allow_external_reads = ws.allow_external_reads || prev_ext;
        if let Some(ref p) = self.rules_path {
            ws = ws.with_protected_path(p.clone());
        }
        *self.workspace.lock() = ws;
    }

    pub fn allow_external_reads(&self) -> bool {
        self.workspace.lock().allow_external_reads
    }

    pub fn set_allow_external_reads(&self, allow: bool) {
        self.workspace.lock().allow_external_reads = allow;
    }

    pub fn set_planning_read_only(&self, active: bool) {
        self.planning_read_only.store(active, Ordering::SeqCst);
    }

    pub fn is_planning_read_only(&self) -> bool {
        self.planning_read_only.load(Ordering::SeqCst)
    }

    pub fn rules_path(&self) -> Option<&Path> {
        self.rules_path.as_deref()
    }

    pub fn is_tool_visible(&self, pack: ToolPack, is_mutating: bool) -> bool {
        if !self.packs.lock().is_enabled(pack) {
            return false;
        }
        if self.mode() == PolicyMode::ReadOnly && (is_mutating || pack == ToolPack::Exec || pack == ToolPack::Edit || pack == ToolPack::WinAdmin) {
            return false;
        }
        true
    }

    fn reload_rules_if_changed(&self) {
        let Some(ref path) = self.rules_path else {
            return;
        };
        let mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        let mut cache = self.rules_cache.lock();
        if mtime.is_some() && cache.mtime == mtime {
            return;
        }
        if let Ok(raw) = std::fs::read_to_string(path) {
            match serde_json::from_str::<GuardRulesFile>(&raw) {
                Ok(parsed) => {
                    cache.compiled = compile_rules(&parsed);
                    cache.mtime = mtime;
                }
                Err(e) => {
                    log::warn!("[bw-agent/policy] failed to parse {}: {e}", path.display());
                }
            }
        }
    }

    /// Evaluates a single shell/direct command for tamper + destructive patterns.
    pub fn check_command(&self, cmd: &str) -> PolicyDecision {
        if self.is_planning_read_only() {
            return PolicyDecision::Deny {
                reason: "Command execution is disabled while in read-only Plan Mode".to_string(),
            };
        }
        let mode = self.mode();
        if mode == PolicyMode::ReadOnly {
            return PolicyDecision::Deny {
                reason: "Command execution is disabled in Read-Only mode".to_string(),
            };
        }

        if let Some(reason) = self.check_command_tamper(cmd) {
            return PolicyDecision::Deny { reason };
        }

        if let Some(label) = self.match_destructive_command(cmd) {
            return match mode {
                PolicyMode::Ask => PolicyDecision::Ask {
                    reason: label,
                    summary: cmd.to_string(),
                },
                PolicyMode::Block | PolicyMode::ReadOnly => PolicyDecision::Deny {
                    reason: format!("Blocked by policy ({label})"),
                },
                PolicyMode::Allow => PolicyDecision::Allow,
            };
        }

        PolicyDecision::Allow
    }

    fn check_command_tamper(&self, cmd: &str) -> Option<String> {
        let lower = cmd.replace('/', "\\").to_ascii_lowercase();
        let is_pure_read = (lower.starts_with("rg ")
            || lower.starts_with("type ")
            || lower.starts_with("cat ")
            || lower.contains("get-content"))
            && !lower.contains('>')
            && !lower.contains("set-content")
            && !lower.contains("out-file")
            && !lower.contains("remove-item")
            && !lower.contains("del ")
            && !lower.contains("rm ");
        if is_pure_read {
            return None;
        }
        for needle in &self.extra_protected_needles {
            if lower.contains(needle) {
                return Some("Protected policy/audit file (tamper protection)".to_string());
            }
        }
        None
    }

    pub fn match_destructive_command(&self, cmd: &str) -> Option<String> {
        let trimmed = cmd.trim();
        if (trimmed.starts_with("rg ") || trimmed.starts_with("git grep "))
            && !trimmed.contains(';')
            && !trimmed.contains('|')
            && !trimmed.contains('&')
            && !trimmed.contains('\n')
            && !trimmed.contains('\r')
            && !trimmed.contains("$(")
            && !trimmed.contains('`')
        {
            return None;
        }
        self.reload_rules_if_changed();
        let cache = self.rules_cache.lock();
        for rule in &cache.compiled {
            if rule.regex.is_match(cmd) {
                return Some(rule.label.clone());
            }
        }
        None
    }

    /// Evaluates a workspace file write/edit against mode, workspace jail, and tamper guard.
    pub fn check_file_write(&self, raw_path: &str) -> Result<PathBuf, PolicyDecision> {
        if self.is_planning_read_only() {
            return Err(PolicyDecision::Deny {
                reason: "File modification is disabled while in read-only Plan Mode".to_string(),
            });
        }
        if self.mode() == PolicyMode::ReadOnly {
            return Err(PolicyDecision::Deny {
                reason: "File modification is disabled in Read-Only mode".to_string(),
            });
        }
        let ws = self.workspace.lock();
        ws.resolve_and_check(raw_path, true)
            .map_err(|reason| PolicyDecision::Deny { reason })
    }

    pub fn resolve_file_read(&self, raw_path: &str) -> Result<PathBuf, String> {
        let ws = self.workspace.lock();
        ws.resolve_and_check(raw_path, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_jail_blocks_parent_escape_and_allows_nested_new_file() {
        let tmp = std::env::temp_dir().join(format!("bw-agent-jail-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);
        let ws = WorkspacePolicy::single_root(&tmp);

        let inside = ws.resolve_and_check("src/new_file.rs", true);
        assert!(inside.is_ok(), "nested path should be allowed: {inside:?}");

        let outside = ws.resolve_and_check("..\\..\\Windows\\System32\\drivers\\etc\\hosts", true);
        assert!(outside.is_err(), "parent escape must be blocked");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn policy_modes_enforce_readonly_ask_block_allow_and_tamper() {
        let tmp = std::env::temp_dir().join(format!("bw-agent-pol-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);
        let policy = SecurityPolicy::new(WorkspacePolicy::single_root(&tmp), None);

        // Default Ask: safe command allowed, destructive prompts
        assert_eq!(policy.check_command("cargo test --locked"), PolicyDecision::Allow);
        assert!(matches!(
            policy.check_command("git reset --hard HEAD~1"),
            PolicyDecision::Ask { .. }
        ));
        // Tamper always denied even in Allow mode
        policy.set_mode(PolicyMode::Allow);
        assert_eq!(policy.check_command("git reset --hard HEAD~1"), PolicyDecision::Allow);
        assert!(matches!(
            policy.check_command("echo {} > audit.jsonl"),
            PolicyDecision::Deny { .. }
        ));
        // Block denies destructive without asking
        policy.set_mode(PolicyMode::Block);
        assert!(matches!(
            policy.check_command("rm -rf dist"),
            PolicyDecision::Deny { .. }
        ));
        // ReadOnly hides & denies edits and exec
        policy.set_mode(PolicyMode::ReadOnly);
        assert!(!policy.is_tool_visible(ToolPack::Edit, true));
        assert!(!policy.is_tool_visible(ToolPack::Exec, false));
        assert!(policy.is_tool_visible(ToolPack::Fs, false));
        assert!(matches!(
            policy.check_command("git status"),
            PolicyDecision::Deny { .. }
        ));
        assert!(policy.check_file_write("foo.rs").is_err());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn planning_read_only_keeps_tool_visibility_unchanged_and_denies_writes_and_commands() {
        let tmp = std::env::temp_dir().join(format!("bw-agent-plan-ro-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);
        let policy = SecurityPolicy::new(WorkspacePolicy::single_root(&tmp), None);
        policy.set_mode(PolicyMode::Allow);

        let before_edit = policy.is_tool_visible(ToolPack::Edit, true);
        let before_exec = policy.is_tool_visible(ToolPack::Exec, false);
        let before_fs = policy.is_tool_visible(ToolPack::Fs, false);
        let before_mcp = policy.is_tool_visible(ToolPack::Mcp, true);
        let before_browser = policy.is_tool_visible(ToolPack::Browser, true);
        assert!(before_edit);
        assert!(before_exec);
        assert!(before_fs);
        assert!(before_mcp);
        assert!(!before_browser);

        policy.set_planning_read_only(true);
        assert!(policy.is_planning_read_only());

        // Tool visibility stays 100% immutable so llama-server KV prefix cache stays intact.
        assert_eq!(policy.is_tool_visible(ToolPack::Edit, true), before_edit);
        assert_eq!(policy.is_tool_visible(ToolPack::Exec, false), before_exec);
        assert_eq!(policy.is_tool_visible(ToolPack::Fs, false), before_fs);
        assert_eq!(policy.is_tool_visible(ToolPack::Mcp, true), before_mcp);
        assert_eq!(policy.is_tool_visible(ToolPack::Browser, true), before_browser);

        assert!(matches!(
            policy.check_command("git status"),
            PolicyDecision::Deny { .. }
        ));
        assert!(matches!(
            policy.check_file_write("foo.rs"),
            Err(PolicyDecision::Deny { .. })
        ));
        assert!(policy.resolve_file_read("foo.rs").is_ok());

        policy.set_planning_read_only(false);
        assert!(!policy.is_planning_read_only());
        assert_eq!(policy.check_command("git status"), PolicyDecision::Allow);
        assert!(policy.check_file_write("foo.rs").is_ok());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn clone_for_turn_isolates_planning_and_workspace_and_protects_config_needles() {
        let base = std::env::temp_dir().join(format!("bw-agent-clone-base-{}", std::process::id()));
        let ws_a = base.join("repo-a");
        let ws_b = base.join("repo-b");
        let _ = std::fs::create_dir_all(&ws_a);
        let _ = std::fs::create_dir_all(&ws_b);

        let parent = SecurityPolicy::new(WorkspacePolicy::single_root(&ws_a), None);
        parent.set_mode(PolicyMode::Allow);
        parent.set_allow_external_reads(true);

        let mut packs = parent.packs();
        packs.browser = true;
        parent.set_packs(packs);

        let turn_a = parent.clone_for_turn(WorkspacePolicy::single_root(&ws_a));
        let turn_b = parent.clone_for_turn(WorkspacePolicy::single_root(&ws_b));

        assert_eq!(turn_a.mode(), PolicyMode::Allow);
        assert!(turn_a.allow_external_reads());
        assert!(turn_a.packs().browser);

        // Mutating planning_read_only on turn A must NOT affect parent or turn B.
        turn_a.set_planning_read_only(true);
        assert!(turn_a.is_planning_read_only());
        assert!(!parent.is_planning_read_only());
        assert!(!turn_b.is_planning_read_only());
        assert!(matches!(
            turn_a.check_command("git status"),
            PolicyDecision::Deny { .. }
        ));
        assert_eq!(turn_b.check_command("git status"), PolicyDecision::Allow);

        // Workspace jails stay isolated per turn (after leaving planning mode on turn A).
        turn_a.set_planning_read_only(false);
        assert!(turn_a.check_file_write(&ws_a.join("ok.txt").display().to_string()).is_ok());
        assert!(turn_a.check_file_write(&ws_b.join("no.txt").display().to_string()).is_err());
        assert!(turn_b.check_file_write(&ws_b.join("ok.txt").display().to_string()).is_ok());
        assert!(turn_b.check_file_write(&ws_a.join("no.txt").display().to_string()).is_err());

        // Tamper guards block config mutations even in Allow mode.
        for cfg_name in ["mcp-servers.json", "automations.json", "cloud-advisers.json"] {
            assert!(
                matches!(
                    turn_b.check_command(&format!("echo {{}} > {cfg_name}")),
                    PolicyDecision::Deny { .. }
                ),
                "expected tamper deny for {cfg_name}"
            );
        }

        let _ = std::fs::remove_dir_all(&base);
    }
}
