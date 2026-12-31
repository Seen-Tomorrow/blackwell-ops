//! Progressive `SKILL.md` discovery, custom slash commands, and nested
//! `AGENTS.md` / `CLAUDE.md` one-shot injection helpers (Track 3B).

use crate::tools::digest::floor_char_boundary;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

const MAX_NESTED_INSTRUCTIONS_BYTES: usize = 16 * 1024;
const MAX_COMMAND_DESC_BYTES: usize = 160;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillSummary {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
    pub scope: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomCommandSpec {
    pub name: String,
    pub description: String,
    pub body: String,
    pub path: PathBuf,
    pub scope: String,
}

/// Scans `<global_root>/skills/*/SKILL.md` and
/// `<workspace_root>/.agents/skills/*/SKILL.md`. Workspace skills override
/// global skills on duplicate `name`. Returned sorted deterministically by `name`.
pub fn discover_skills(
    global_root: Option<&Path>,
    workspace_root: Option<&Path>,
) -> Vec<SkillSummary> {
    let mut by_name: BTreeMap<String, SkillSummary> = BTreeMap::new();

    if let Some(root) = global_root {
        scan_skills_dir(&root.join("skills"), "global", &mut by_name);
    }
    if let Some(root) = workspace_root {
        scan_skills_dir(
            &root.join(".agents").join("skills"),
            "workspace",
            &mut by_name,
        );
    }

    by_name.into_values().collect()
}

fn scan_skills_dir(skills_dir: &Path, scope: &str, out: &mut BTreeMap<String, SkillSummary>) {
    let Ok(entries) = std::fs::read_dir(skills_dir) else {
        return;
    };
    let mut subdirs: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    subdirs.sort();

    for subdir in subdirs {
        let skill_md = subdir.join("SKILL.md");
        if !skill_md.is_file() {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&skill_md) else {
            continue;
        };
        let (fm, _) = parse_frontmatter(&raw);
        let fallback_name = subdir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .trim();
        let name = fm
            .get("name")
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback_name)
            .to_string();
        if name.is_empty() {
            continue;
        }
        let description = fm
            .get("description")
            .map(String::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();

        out.insert(
            name.clone(),
            SkillSummary {
                name,
                description,
                path: skill_md,
                scope: scope.to_string(),
            },
        );
    }
}

/// Scans `<global_root>/commands/*.md` and
/// `<workspace_root>/.agents/commands/*.md`. Workspace commands override global
/// commands on duplicate `name`. Returned sorted deterministically by `name`.
pub fn discover_custom_commands(
    global_root: Option<&Path>,
    workspace_root: Option<&Path>,
) -> Vec<CustomCommandSpec> {
    let mut by_name: BTreeMap<String, CustomCommandSpec> = BTreeMap::new();

    if let Some(root) = global_root {
        scan_commands_dir(&root.join("commands"), "global", &mut by_name);
    }
    if let Some(root) = workspace_root {
        scan_commands_dir(
            &root.join(".agents").join("commands"),
            "workspace",
            &mut by_name,
        );
    }

    by_name.into_values().collect()
}

fn scan_commands_dir(commands_dir: &Path, scope: &str, out: &mut BTreeMap<String, CustomCommandSpec>) {
    let Ok(entries) = std::fs::read_dir(commands_dir) else {
        return;
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|ext| ext.to_str())
                    .map(|ext| ext.eq_ignore_ascii_case("md"))
                    .unwrap_or(false)
        })
        .collect();
    files.sort();

    for path in files {
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let (fm, body) = parse_frontmatter(&raw);
        let fallback_name = path
            .file_stem()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .trim();
        let name = fm
            .get("name")
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback_name)
            .to_string();
        if name.is_empty() {
            continue;
        }
        let body_trimmed = body.trim().to_string();
        let description = fm
            .get("description")
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| first_line_preview(&body_trimmed));

        out.insert(
            name.clone(),
            CustomCommandSpec {
                name,
                description,
                body: body_trimmed,
                path,
                scope: scope.to_string(),
            },
        );
    }
}

/// Formats a compact `<available_skills>` index block for the immutable system
/// prompt. Returns an empty string when `skills` is empty.
pub fn format_available_skills_block(skills: &[SkillSummary]) -> String {
    if skills.is_empty() {
        return String::new();
    }
    let mut sorted: Vec<&SkillSummary> = skills.iter().collect();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));

    let mut out = String::from(
        "<available_skills>\n\
         When a skill below is relevant to the current task, call `read_file` on its exact path to load the full instructions before proceeding.\n",
    );
    for skill in sorted {
        let name = escape_xml(&skill.name);
        let desc = escape_xml(&skill.description);
        let path = escape_xml(&skill.path.display().to_string());
        let scope = escape_xml(&skill.scope);
        out.push_str(&format!(
            "- <skill name=\"{name}\" scope=\"{scope}\" path=\"{path}\">{desc}</skill>\n"
        ));
    }
    out.push_str("</available_skills>");
    out
}

/// Walks ancestor directories strictly between `workspace_root` (exclusive —
/// root instructions are already in the system prompt) and
/// `accessed_path.parent()` (inclusive) looking for `AGENTS.md` or `CLAUDE.md`.
///
/// Returns unseen `(file_path, contents)` pairs in top-down order and inserts
/// every visited intermediate directory into `seen` so each directory is
/// checked and injected at most once per session.
pub fn discover_nested_agents_md(
    workspace_root: &Path,
    accessed_path: &Path,
    seen: &mut HashSet<PathBuf>,
) -> Vec<(PathBuf, String)> {
    let norm_root = normalize_for_compare(workspace_root);
    let norm_accessed = normalize_for_compare(accessed_path);

    let Some(mut cur) = norm_accessed.parent().map(Path::to_path_buf) else {
        return Vec::new();
    };

    // Collect directories strictly below workspace_root up to accessed_path.parent().
    let mut chain = Vec::new();
    while cur.starts_with(&norm_root) && cur != norm_root {
        chain.push(cur.clone());
        match cur.parent() {
            Some(p) if p != cur => cur = p.to_path_buf(),
            _ => break,
        }
    }
    // Reverse to top-down order (nearest to workspace_root first).
    chain.reverse();

    let mut found = Vec::new();
    for dir in chain {
        if !seen.insert(dir.clone()) {
            continue;
        }
        if let Some((path, body)) = read_directory_instructions(&dir) {
            found.push((path, body));
        }
    }
    found
}

fn read_directory_instructions(dir: &Path) -> Option<(PathBuf, String)> {
    for candidate in ["AGENTS.md", "CLAUDE.md"] {
        let path = dir.join(candidate);
        if !path.is_file() {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let body = if trimmed.len() > MAX_NESTED_INSTRUCTIONS_BYTES {
            let cut = floor_char_boundary(trimmed, MAX_NESTED_INSTRUCTIONS_BYTES);
            format!("{}\n[...truncated...]", &trimmed[..cut])
        } else {
            trimmed.to_string()
        };
        return Some((path, body));
    }
    None
}

fn normalize_for_compare(path: &Path) -> PathBuf {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    strip_verbatim_prefix(&resolved)
}

fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let raw = path.to_string_lossy();
        if let Some(stripped) = raw.strip_prefix(r"\\?\") {
            return PathBuf::from(stripped);
        }
    }
    path.to_path_buf()
}

/// Lightweight YAML frontmatter parser (zero new crates).
/// Supports `---` fences, `key: value`, single/double quotes, and simple
/// literal (`|`) / folded (`>`) multi-line block scalars.
pub fn parse_frontmatter(raw: &str) -> (BTreeMap<String, String>, String) {
    let text = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let normalized = if text.contains('\r') {
        std::borrow::Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        std::borrow::Cow::Borrowed(text)
    };

    let Some(after_open) = normalized
        .strip_prefix("---\n")
        .or_else(|| if normalized.trim_end() == "---" { Some("") } else { None })
    else {
        return (BTreeMap::new(), normalized.into_owned());
    };

    let mut fm_end = None;
    let mut body_start = None;
    let mut offset = 0usize;
    for line in after_open.split_inclusive('\n') {
        let stripped = line.strip_suffix('\n').unwrap_or(line);
        if stripped.trim() == "---" {
            fm_end = Some(offset);
            body_start = Some(offset + line.len());
            break;
        }
        offset += line.len();
    }

    let (Some(end), Some(b_start)) = (fm_end, body_start) else {
        return (BTreeMap::new(), normalized.into_owned());
    };

    let header = &after_open[..end];
    let body = &after_open[b_start..];
    let mut map = BTreeMap::new();

    let lines: Vec<&str> = header.lines().collect();
    let mut i = 0usize;
    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            i += 1;
            continue;
        }
        // Only parse top-level keys (no leading indentation).
        if line.starts_with(' ') || line.starts_with('\t') {
            i += 1;
            continue;
        }
        let Some((key_raw, val_raw)) = line.split_once(':') else {
            i += 1;
            continue;
        };
        let key = key_raw.trim().to_ascii_lowercase();
        let val_trimmed = val_raw.trim();

        if matches!(val_trimmed, "|" | "|-" | "|+" | ">" | ">-" | ">+") {
            let fold = val_trimmed.starts_with('>');
            let mut block_lines = Vec::new();
            let mut j = i + 1;
            while j < lines.len() {
                let cont = lines[j];
                if cont.trim().is_empty() {
                    block_lines.push("");
                    j += 1;
                    continue;
                }
                if cont.starts_with(' ') || cont.starts_with('\t') {
                    block_lines.push(cont.trim());
                    j += 1;
                } else {
                    break;
                }
            }
            let joined = if fold {
                block_lines
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ")
            } else {
                block_lines.join("\n").trim_end().to_string()
            };
            map.insert(key, joined);
            i = j;
            continue;
        }

        let val = unquote_yaml_scalar(val_trimmed);
        if !key.is_empty() {
            map.insert(key, val);
        }
        i += 1;
    }

    (map, body.to_string())
}

fn unquote_yaml_scalar(raw: &str) -> String {
    if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
        let inner = &raw[1..raw.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            } else {
                out.push(ch);
            }
        }
        return out;
    }
    if raw.len() >= 2 && raw.starts_with('\'') && raw.ends_with('\'') {
        return raw[1..raw.len() - 1].replace("''", "'");
    }
    raw.to_string()
}

fn first_line_preview(body: &str) -> String {
    let line = body
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .trim_start_matches('#')
        .trim();
    if line.len() <= MAX_COMMAND_DESC_BYTES {
        line.to_string()
    } else {
        let cut = floor_char_boundary(line, MAX_COMMAND_DESC_BYTES);
        format!("{}...", &line[..cut])
    }
}

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "bw-skills-{tag}-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn frontmatter_parser_handles_quotes_comments_and_block_scalars() {
        let raw = "\
---\n\
# comment line\n\
name: \"my-skill\"\n\
description: 'Single ''quoted'' value'\n\
---\n\
# Body heading\n\
Details here.\n";
        let (fm, body) = parse_frontmatter(raw);
        assert_eq!(fm.get("name").map(String::as_str), Some("my-skill"));
        assert_eq!(
            fm.get("description").map(String::as_str),
            Some("Single 'quoted' value")
        );
        assert!(body.starts_with("# Body heading"));

        let folded = "---\nname: folded\ndescription: >-\n  First line\n  second line\n---\nBody\n";
        let (fm2, body2) = parse_frontmatter(folded);
        assert_eq!(
            fm2.get("description").map(String::as_str),
            Some("First line second line")
        );
        assert_eq!(body2.trim(), "Body");
    }

    #[test]
    fn discover_skills_workspace_overrides_global_and_sorts_deterministically() {
        let global = temp_dir("global");
        let workspace = temp_dir("workspace");

        let g_alpha = global.join("skills").join("alpha");
        let g_shared = global.join("skills").join("shared");
        std::fs::create_dir_all(&g_alpha).unwrap();
        std::fs::create_dir_all(&g_shared).unwrap();
        std::fs::write(
            g_alpha.join("SKILL.md"),
            "---\nname: alpha\ndescription: Global alpha\n---\nalpha body\n",
        )
        .unwrap();
        std::fs::write(
            g_shared.join("SKILL.md"),
            "---\nname: shared\ndescription: Global shared\n---\nglobal body\n",
        )
        .unwrap();

        let w_shared = workspace.join(".agents").join("skills").join("shared");
        let w_zeta = workspace.join(".agents").join("skills").join("zeta");
        std::fs::create_dir_all(&w_shared).unwrap();
        std::fs::create_dir_all(&w_zeta).unwrap();
        std::fs::write(
            w_shared.join("SKILL.md"),
            "---\nname: shared\ndescription: \"Workspace shared\"\n---\nworkspace body\n",
        )
        .unwrap();
        std::fs::write(
            w_zeta.join("SKILL.md"),
            "---\ndescription: Derived name\n---\nzeta body\n",
        )
        .unwrap();

        let skills = discover_skills(Some(&global), Some(&workspace));
        assert_eq!(skills.len(), 3);
        assert_eq!(
            skills.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            vec!["alpha", "shared", "zeta"]
        );
        assert_eq!(skills[0].scope, "global");
        assert_eq!(skills[1].scope, "workspace");
        assert_eq!(skills[1].description, "Workspace shared");
        assert_eq!(skills[2].scope, "workspace");

        let block = format_available_skills_block(&skills);
        assert!(block.starts_with("<available_skills>"));
        assert!(block.ends_with("</available_skills>"));
        assert!(block.contains("read_file"));
        assert!(block.contains("Workspace shared"));
        assert_eq!(format_available_skills_block(&[]), "");

        let _ = std::fs::remove_dir_all(&global);
        let _ = std::fs::remove_dir_all(&workspace);
    }

    #[test]
    fn discover_custom_commands_workspace_overrides_global() {
        let global = temp_dir("cmd-global");
        let workspace = temp_dir("cmd-workspace");
        std::fs::create_dir_all(global.join("commands")).unwrap();
        std::fs::create_dir_all(workspace.join(".agents").join("commands")).unwrap();

        std::fs::write(
            global.join("commands").join("deploy.md"),
            "---\ndescription: Global deploy\n---\nRun global deploy\n",
        )
        .unwrap();
        std::fs::write(
            workspace.join(".agents").join("commands").join("deploy.md"),
            "---\ndescription: Workspace deploy\n---\nRun workspace deploy\n",
        )
        .unwrap();
        std::fs::write(
            workspace.join(".agents").join("commands").join("audit.md"),
            "# Quick security audit\nCheck everything.\n",
        )
        .unwrap();

        let cmds = discover_custom_commands(Some(&global), Some(&workspace));
        assert_eq!(cmds.len(), 2);
        assert_eq!(cmds[0].name, "audit");
        assert_eq!(cmds[0].description, "Quick security audit");
        assert_eq!(cmds[1].name, "deploy");
        assert_eq!(cmds[1].scope, "workspace");
        assert_eq!(cmds[1].description, "Workspace deploy");
        assert_eq!(cmds[1].body, "Run workspace deploy");

        let _ = std::fs::remove_dir_all(&global);
        let _ = std::fs::remove_dir_all(&workspace);
    }

    #[test]
    fn nested_agents_md_excludes_root_walks_top_down_and_never_duplicates() {
        let root = temp_dir("nested");
        let mid = root.join("packages").join("api");
        let leaf = mid.join("src");
        let sibling = mid.join("tests");
        std::fs::create_dir_all(&leaf).unwrap();
        std::fs::create_dir_all(&sibling).unwrap();

        // Root AGENTS.md must be excluded.
        std::fs::write(root.join("AGENTS.md"), "ROOT RULE").unwrap();
        std::fs::write(root.join("packages").join("AGENTS.md"), "PACKAGES RULE").unwrap();
        std::fs::write(mid.join("CLAUDE.md"), "API RULE").unwrap();
        std::fs::write(leaf.join("AGENTS.md"), "LEAF RULE").unwrap();

        let file1 = leaf.join("handler.rs");
        std::fs::write(&file1, "fn main() {}").unwrap();
        let file2 = leaf.join("routes.rs");
        std::fs::write(&file2, "fn routes() {}").unwrap();
        let file3 = sibling.join("api_test.rs");
        std::fs::write(&file3, "#[test] fn t() {}").unwrap();

        let mut seen = HashSet::new();
        let first = discover_nested_agents_md(&root, &file1, &mut seen);
        assert_eq!(first.len(), 3);
        assert_eq!(first[0].1, "PACKAGES RULE");
        assert_eq!(first[1].1, "API RULE");
        assert_eq!(first[2].1, "LEAF RULE");
        assert!(!first.iter().any(|(_, b)| b == "ROOT RULE"));

        // Second read in same directory yields nothing.
        let second = discover_nested_agents_md(&root, &file2, &mut seen);
        assert!(second.is_empty());

        // Read in sibling directory checks only the unseen sibling dir (no duplicate ancestors).
        let third = discover_nested_agents_md(&root, &file3, &mut seen);
        assert!(third.is_empty());

        // File directly under workspace root yields nothing.
        let root_file = root.join("Cargo.toml");
        std::fs::write(&root_file, "").unwrap();
        let at_root = discover_nested_agents_md(&root, &root_file, &mut seen);
        assert!(at_root.is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }
}
