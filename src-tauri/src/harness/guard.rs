//! Deterministic MITM command gate ("Delete Guard") for the embedded Codex harness.
//!
//! When Codex runs with `approval_policy = "untrusted"`, every shell execution or file
//! change sends a JSON-RPC `requestApproval` server request before executing.
//! This module inspects that request against an external, user-editable rules file
//! (`{app_root}/config/harness-delete-guard.json`, hot-reloaded on mtime change):
//! - Safe commands are auto-approved immediately in Rust (<1 ms, zero UI interruption).
//! - Destructive commands follow `DeleteGuardMode`:
//!   - `Ask` (default): forward to the UI approval banner with the matched rule label.
//!   - `Block`: immediately decline before Codex executes it.
//!   - `Allow`: auto-approve everything (pure YOLO).

use parking_lot::Mutex;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeleteGuardMode {
    ReadOnly,
    Ask,
    Block,
    Allow,
}

impl DeleteGuardMode {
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
            "readonly" | "read-only" => Self::ReadOnly,
            "block" => Self::Block,
            "allow" => Self::Allow,
            _ => Self::Ask,
        }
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

struct CompiledRule {
    label: String,
    regex: Regex,
}

struct CachedRules {
    mtime: Option<SystemTime>,
    compiled: Vec<CompiledRule>,
}

pub struct DeleteGuard {
    mode: Mutex<DeleteGuardMode>,
    rules_path: PathBuf,
    cache: Mutex<CachedRules>,
}

pub fn default_rules_path() -> PathBuf {
    crate::config::app_root_dir()
        .join("config")
        .join("harness-delete-guard.json")
}

pub fn default_rules() -> GuardRulesFile {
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
                log::warn!(
                    "[harness-guard] invalid regex in rule '{}': {e}",
                    entry.id
                );
                None
            }
        })
        .collect()
}

fn ensure_rules_file(path: &Path) {
    if path.is_file() {
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(&default_rules()) {
        let _ = std::fs::write(path, format!("{json}\n"));
    }
}

impl DeleteGuard {
    pub fn new(rules_path: PathBuf) -> Self {
        ensure_rules_file(&rules_path);
        let initial = compile_rules(&default_rules());
        let guard = Self {
            mode: Mutex::new(DeleteGuardMode::Ask),
            rules_path,
            cache: Mutex::new(CachedRules {
                mtime: None,
                compiled: initial,
            }),
        };
        guard.reload_if_changed();
        guard
    }

    pub fn mode(&self) -> DeleteGuardMode {
        *self.mode.lock()
    }

    pub fn set_mode(&self, mode: DeleteGuardMode) {
        *self.mode.lock() = mode;
    }

    pub fn rules_path(&self) -> &Path {
        &self.rules_path
    }

    fn reload_if_changed(&self) {
        let mtime = std::fs::metadata(&self.rules_path)
            .and_then(|m| m.modified())
            .ok();
        let mut cache = self.cache.lock();
        if mtime.is_some() && cache.mtime == mtime {
            return;
        }
        if let Ok(raw) = std::fs::read_to_string(&self.rules_path) {
            match serde_json::from_str::<GuardRulesFile>(&raw) {
                Ok(parsed) => {
                    cache.compiled = compile_rules(&parsed);
                    cache.mtime = mtime;
                }
                Err(e) => {
                    log::warn!(
                        "[harness-guard] failed to parse {}: {e} (keeping active rules)",
                        self.rules_path.display()
                    );
                }
            }
        }
    }

    /// Checks raw path strings (e.g. from MCP tool arguments) against protected harness files.
    pub fn check_tamper_paths(&self, paths: &[&str]) -> Option<String> {
        let protected = [
            "harness-delete-guard.json",
            "codex-home\\config.toml",
            "codex-home/config.toml",
            "codex-home\\rules\\",
            "codex-home/rules/",
            "codex-home\\rules",
            "codex-home/rules",
            "codex-home\\agents.md",
            "codex-home/agents.md",
        ];
        for p in paths {
            let norm = p.replace('/', "\\").to_ascii_lowercase();
            if protected
                .iter()
                .any(|needle| norm.contains(&needle.replace('/', "\\")))
            {
                return Some("Protected harness policy file (tamper protection)".to_string());
            }
        }
        None
    }

    /// Always blocks attempts to modify the guard's own rules file or Codex's
    /// harness configuration (`codex-home/config.toml`, `rules/default.rules`, `AGENTS.md`).
    pub fn check_tamper(&self, method: &str, params: &Value) -> Option<String> {
        let protected = [
            "harness-delete-guard.json",
            "codex-home\\config.toml",
            "codex-home/config.toml",
            "codex-home\\rules\\",
            "codex-home/rules/",
            "codex-home\\agents.md",
            "codex-home/agents.md",
        ];

        if method.contains("fileChange") {
            let paths = extract_file_change_paths(params);
            let refs: Vec<&str> = paths.iter().map(|s| s.as_str()).collect();
            return self.check_tamper_paths(&refs);
        }

        if let Some(cmd) = extract_command_text(params) {
            let lower = cmd.to_ascii_lowercase();
            // Allow read-only inspection via Get-Content / cat / type / rg, block anything else touching protected files.
            let is_pure_read = (lower.contains("get-content")
                || lower.starts_with("rg ")
                || lower.starts_with("type ")
                || lower.starts_with("cat "))
                && !lower.contains('>')
                && !lower.contains("set-content")
                && !lower.contains("out-file")
                && !lower.contains("remove-item")
                && !lower.contains("del ")
                && !lower.contains("rm ");
            if !is_pure_read && protected.iter().any(|needle| lower.contains(needle)) {
                return Some("Protected harness policy file (tamper protection)".to_string());
            }
        }
        None
    }

    /// Inspects `win_run_batch` MCP arguments (`cmds`, `cwd`, `root`) for tamper attempts.
    pub fn check_win_run_batch_tamper(&self, tool_params: &Value) -> Option<String> {
        let mut path_refs: Vec<&str> = Vec::new();
        if let Some(cwd) = tool_params.get("cwd").and_then(|v| v.as_str()) {
            path_refs.push(cwd);
        }
        if let Some(root) = tool_params.get("root").and_then(|v| v.as_str()) {
            path_refs.push(root);
        }
        if let Some(reason) = self.check_tamper_paths(&path_refs) {
            return Some(reason);
        }
        if let Some(cmds) = tool_params.get("cmds").and_then(|v| v.as_array()) {
            for item in cmds {
                if let Some(cmd) = item.as_str() {
                    let synth = serde_json::json!({ "command": cmd });
                    if let Some(reason) =
                        self.check_tamper("item/commandExecution/requestApproval", &synth)
                    {
                        return Some(reason);
                    }
                }
            }
        }
        None
    }

    /// Inspects every command in `win_run_batch`'s `cmds` array against the Delete Guard rules.
    /// Returns `Some((reason, offending_cmds_joined))` if any command is destructive or malformed.
    pub fn check_win_run_batch_cmds(&self, tool_params: &Value) -> Option<(String, String)> {
        let Some(cmds) = tool_params.get("cmds").and_then(|v| v.as_array()) else {
            return Some((
                "Invalid win_run_batch payload (missing cmds array)".to_string(),
                "win_run_batch".to_string(),
            ));
        };
        let mut first_reason: Option<String> = None;
        let mut flagged_cmds: Vec<String> = Vec::new();
        for item in cmds {
            let Some(cmd) = item.as_str() else {
                return Some((
                    "Invalid win_run_batch payload (non-string command)".to_string(),
                    "win_run_batch".to_string(),
                ));
            };
            if let Some(reason) = self.match_command(cmd) {
                if first_reason.is_none() {
                    first_reason = Some(reason);
                }
                flagged_cmds.push(cmd.to_string());
            }
        }
        first_reason.map(|r| (r, flagged_cmds.join("\n")))
    }

    /// Returns `Some(reason)` if the approval request matches a destructive rule.
    pub fn check_approval(&self, method: &str, params: &Value) -> Option<String> {
        if method.contains("fileChange") {
            if has_file_delete(params) {
                return Some("File deletion patch".to_string());
            }
            return None;
        }

        let cmd = extract_command_text(params)?;
        self.match_command(&cmd)
    }

    pub fn match_command(&self, cmd: &str) -> Option<String> {
        let trimmed = cmd.trim();
        // Pure unchained search commands (rg / git grep) should not false-positive on search patterns.
        // Reject newline, subexpression `$(`, and backtick chaining so PowerShell cannot smuggle a second command.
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
        self.reload_if_changed();
        let cache = self.cache.lock();
        for rule in &cache.compiled {
            if rule.regex.is_match(cmd) {
                return Some(rule.label.clone());
            }
        }
        None
    }
}

fn extract_command_text(params: &Value) -> Option<String> {
    if let Some(s) = params.get("command").and_then(|v| v.as_str()) {
        return Some(s.to_string());
    }
    if let Some(arr) = params.get("command").and_then(|v| v.as_array()) {
        let joined = arr
            .iter()
            .filter_map(|v| v.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        if !joined.is_empty() {
            return Some(joined);
        }
    }
    if let Some(arr) = params.get("parsedCmd").and_then(|v| v.as_array()) {
        let joined = arr
            .iter()
            .filter_map(|v| v.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        if !joined.is_empty() {
            return Some(joined);
        }
    }
    None
}

fn extract_file_change_paths(params: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(p) = params.get("path").and_then(|v| v.as_str()) {
        out.push(p.to_string());
    }
    if let Some(changes) = params.get("changes").and_then(|v| v.as_array()) {
        for ch in changes {
            if let Some(p) = ch.get("path").and_then(|v| v.as_str()) {
                out.push(p.to_string());
            }
        }
    }
    out
}

fn has_file_delete(params: &Value) -> bool {
    if params
        .get("kind")
        .and_then(|v| v.as_str())
        .is_some_and(|k| k.eq_ignore_ascii_case("delete"))
    {
        return true;
    }
    if let Some(changes) = params.get("changes").and_then(|v| v.as_array()) {
        for ch in changes {
            if ch
                .get("kind")
                .and_then(|v| v.as_str())
                .is_some_and(|k| k.eq_ignore_ascii_case("delete"))
            {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_guard() -> DeleteGuard {
        let tmp = std::env::temp_dir().join(format!(
            "blackwell-guard-test-{}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&tmp);
        let g = DeleteGuard::new(tmp.clone());
        let _ = std::fs::remove_file(&tmp);
        g
    }

    #[test]
    fn safe_commands_pass_without_prompt() {
        let g = test_guard();
        assert_eq!(g.match_command("cargo test --locked"), None);
        assert_eq!(g.match_command("git status"), None);
        assert_eq!(g.match_command("rg -n 'Remove-Item' src/"), None);
        assert_eq!(
            g.match_command(r#""C:\Program Files\PowerShell\7\pwsh.exe" -Command 'Get-Volume | Format-Table'"#),
            None
        );
        assert_eq!(g.match_command("npm run check"), None);
    }

    #[test]
    fn destructive_commands_are_caught() {
        let g = test_guard();
        assert!(g
            .match_command(r#"pwsh.exe -Command "Remove-Item -Recurse -Force C:\temp\foo""#)
            .is_some());
        assert!(g.match_command("cmd /c del /f /q foo.txt").is_some());
        assert!(g.match_command("rm -rf ./dist").is_some());
        assert!(g.match_command("reg delete HKCU\\Software\\Test /f").is_some());
        assert!(g.match_command("sc delete MySvc").is_some());
        assert!(g.match_command("git reset --hard HEAD~1").is_some());
        assert!(g.match_command("git clean -fd").is_some());
        assert!(g.match_command("Remove-NetFirewallRule -DisplayName Test").is_some());
        assert!(g.match_command("Get-ChildItem | ForEach-Object { $_.Delete() }").is_some());
        assert!(g.match_command("robocopy C:\\empty C:\\target /MIR").is_some());
        assert!(g.match_command("Clear-RecycleBin -Force").is_some());
        assert!(g.match_command("pwsh -EncodedCommand SQBFAFgA").is_some());
        assert!(g.match_command("node -e \"fs.unlinkSync('a.txt')\"").is_some());
        assert!(g.match_command("vssadmin delete shadows /all /quiet").is_some());
        assert!(g.match_command("icacls C:\\foo /deny Everyone:F").is_some());
    }

    #[test]
    fn file_change_delete_is_caught_while_edit_passes() {
        let g = test_guard();
        let edit = serde_json::json!({ "changes": [{ "path": "a.rs", "kind": "update" }] });
        let del = serde_json::json!({ "changes": [{ "path": "a.rs", "kind": "delete" }] });
        assert_eq!(g.check_approval("item/fileChange/requestApproval", &edit), None);
        assert!(g
            .check_approval("item/fileChange/requestApproval", &del)
            .is_some());
    }

    #[test]
    fn tamper_protection_blocks_guard_and_codex_config_edits() {
        let g = test_guard();
        assert_eq!(DeleteGuardMode::parse("readonly"), DeleteGuardMode::ReadOnly);
        let edit_guard = serde_json::json!({
            "changes": [{ "path": "C:\\app\\config\\harness-delete-guard.json", "kind": "update" }]
        });
        assert!(g
            .check_tamper("item/fileChange/requestApproval", &edit_guard)
            .is_some());
        let shell_tamper = serde_json::json!({
            "command": "pwsh -Command \"Set-Content C:\\app\\config\\external-tools\\codex-home\\config.toml ''\""
        });
        assert!(g
            .check_tamper("item/commandExecution/requestApproval", &shell_tamper)
            .is_some());
        assert!(g
            .check_tamper_paths(&[r"C:\app\config\harness-delete-guard.json"])
            .is_some());
    }

    #[test]
    fn rg_fast_path_blocks_newline_and_subexpression_chaining() {
        let g = test_guard();
        assert_eq!(g.match_command("rg -n Remove-Item src/"), None);
        assert!(g
            .match_command("rg foo .\nRemove-Item -Recurse -Force C:\\temp")
            .is_some());
        assert!(g
            .match_command("rg $(Remove-Item -Recurse -Force C:\\temp) .")
            .is_some());
    }

    #[test]
    fn win_run_batch_guard_catches_hidden_destructive_and_tamper_cmds() {
        let g = test_guard();
        let safe = serde_json::json!({
            "cmds": ["git status -sb", "cargo check --locked", "npm run typecheck"]
        });
        assert_eq!(g.check_win_run_batch_tamper(&safe), None);
        assert_eq!(g.check_win_run_batch_cmds(&safe), None);

        let mixed = serde_json::json!({
            "cmds": ["git status", "Remove-Item -Recurse -Force C:\\temp\\foo"]
        });
        let hit = g.check_win_run_batch_cmds(&mixed).expect("expected destructive hit");
        assert!(hit.1.contains("Remove-Item"));

        let tamper_cmd = serde_json::json!({
            "cmds": ["Set-Content C:\\app\\config\\harness-delete-guard.json '{}'"]
        });
        assert!(g.check_win_run_batch_tamper(&tamper_cmd).is_some());

        let tamper_cwd = serde_json::json!({
            "cwd": "C:\\app\\config\\external-tools\\codex-home\\rules",
            "cmds": ["dir"]
        });
        assert!(g.check_win_run_batch_tamper(&tamper_cwd).is_some());
    }
}
