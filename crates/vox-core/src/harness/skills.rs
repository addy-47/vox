//! Progressive skill discovery and Tier 1 index rendering (RULE-HARN-19).
//!
//! Skills are directories containing a `SKILL.md` with a simple frontmatter
//! header. Discovery is deterministic: global skills come from
//! `$VOX_HOME/skills/`, workspace skills from `<workspace_root>/.agents/skills/`,
//! and a workspace skill overrides a global skill with the same name. The
//! catalog is built once per turn and shared by the prompt stage and the
//! `load_skill` tool, so both read the same entries.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use crate::services::memory::ml::estimate_tokens;

// ─── Constants ───────────────────────────────────────────────────────────────

/// Directory name holding user-global skills under `$VOX_HOME`.
const GLOBAL_SKILLS_DIR: &str = "skills";
/// Workspace-relative directory holding project skills.
const WORKSPACE_SKILLS_DIR: &str = ".agents/skills";
/// Canonical skill instruction file inside each skill directory.
const SKILL_FILE: &str = "SKILL.md";
/// Sibling asset directories disclosed by `load_skill`.
pub(crate) const SKILL_ASSET_DIRS: [&str; 2] = ["references", "scripts"];
/// The skills index may use at most this fraction of the usable budget.
const SKILLS_BUDGET_DIVISOR: usize = 20;

// ─── Data Structures ─────────────────────────────────────────────────────────

/// Platform used to filter skills that only apply to one target family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillPlatform {
    Desktop,
    Android,
}

impl SkillPlatform {
    /// Platform of the running binary.
    pub fn current() -> Self {
        if cfg!(target_os = "android") {
            Self::Android
        } else {
            Self::Desktop
        }
    }

    /// Frontmatter label for this platform.
    fn label(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Android => "android",
        }
    }
}

/// One discovered skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillEntry {
    pub name: String,
    pub description: String,
    pub platforms: Vec<String>,
    /// Skill directory holding `SKILL.md` and asset folders.
    pub dir: PathBuf,
}

impl SkillEntry {
    /// Path of the canonical instruction file.
    pub fn skill_file(&self) -> PathBuf {
        self.dir.join(SKILL_FILE)
    }

    /// Whether this skill applies to `platform`. An omitted list means both.
    fn is_available_on(&self, platform: SkillPlatform) -> bool {
        self.platforms.is_empty()
            || self
                .platforms
                .iter()
                .any(|declared| declared == platform.label())
    }
}

/// Deterministic, alphabetically ordered skill index for one turn.
#[derive(Debug, Clone, Default)]
pub struct SkillCatalog {
    skills: Vec<SkillEntry>,
}

// ─── Trait Implementations ──────────────────────────────────────────────────

// ─── Inherent Implementations ───────────────────────────────────────────────

impl SkillCatalog {
    /// Discovers global and workspace skills, workspace overriding global by
    /// name, then filters by platform and sorts alphabetically.
    pub fn discover(
        global_root: &Path,
        workspace_root: Option<&Path>,
        platform: SkillPlatform,
    ) -> Self {
        let mut by_name: BTreeMap<String, SkillEntry> = BTreeMap::new();
        collect_skills(&global_root.join(GLOBAL_SKILLS_DIR), &mut by_name);
        if let Some(workspace) = workspace_root {
            collect_skills(&workspace.join(WORKSPACE_SKILLS_DIR), &mut by_name);
        }
        Self {
            skills: by_name
                .into_values()
                .filter(|skill| skill.is_available_on(platform))
                .collect(),
        }
    }

    /// Looks up one skill by canonical name.
    pub fn get(&self, name: &str) -> Option<&SkillEntry> {
        self.skills.iter().find(|skill| skill.name == name)
    }

    /// Renders the Tier 1 `<available_skills>` index under the token cap.
    ///
    /// Skills are dropped from the end until the serialized block fits, so the
    /// result is deterministic. `None` means no cap. Returns `None` when no
    /// skill fits.
    pub fn available_skills_xml(&self, max_tokens: Option<usize>) -> Option<String> {
        let mut included: Vec<&SkillEntry> = self.skills.iter().collect();
        loop {
            if included.is_empty() {
                return None;
            }
            let xml = render_available_skills(&included);
            match max_tokens {
                Some(cap) if estimate_tokens(&xml) > cap => {
                    included.pop();
                }
                _ => return Some(xml),
            }
        }
    }

    /// Token cap for the index: 5% of the usable budget.
    pub fn index_token_cap(usable_budget_tokens: Option<usize>) -> Option<usize> {
        usable_budget_tokens.map(|budget| budget / SKILLS_BUDGET_DIVISOR)
    }
}

// ─── Helper Functions ───────────────────────────────────────────────────────

/// Reads every `<name>/SKILL.md` under `root` into the name map.
fn collect_skills(root: &Path, out: &mut BTreeMap<String, SkillEntry>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(dir.join(SKILL_FILE)) else {
            continue;
        };
        let (frontmatter, _) = split_frontmatter(&content);
        let meta = frontmatter.map(parse_frontmatter).unwrap_or_default();
        let dir_name = dir
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_string();
        let name = meta
            .name
            .filter(|name| !name.is_empty())
            .unwrap_or(dir_name);
        if name.is_empty() {
            continue;
        }
        out.insert(
            name.clone(),
            SkillEntry {
                name,
                description: meta.description.unwrap_or_default(),
                platforms: meta.platforms,
                dir,
            },
        );
    }
}

/// Serializes the index block for the included skills.
fn render_available_skills(skills: &[&SkillEntry]) -> String {
    let mut xml = String::from("<available_skills>\n");
    for skill in skills {
        xml.push_str(&format!(
            "<skill name=\"{}\">{}</skill>\n",
            escape_xml(&skill.name),
            escape_xml(&skill.description)
        ));
    }
    xml.push_str("</available_skills>");
    xml
}

/// Minimal XML text escaping for frontmatter values.
fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Parsed frontmatter keys this catalog understands; unknown keys are ignored.
#[derive(Debug, Default, Clone)]
pub(crate) struct SkillFrontmatter {
    pub name: Option<String>,
    pub description: Option<String>,
    pub platforms: Vec<String>,
}

/// Splits a `SKILL.md` into optional frontmatter and the remaining body.
pub(crate) fn split_frontmatter(content: &str) -> (Option<&str>, &str) {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let Some(after_open) = content.strip_prefix("---") else {
        return (None, content);
    };
    let Some(after_open) = after_open
        .strip_prefix("\r\n")
        .or_else(|| after_open.strip_prefix('\n'))
    else {
        return (None, content);
    };

    let mut offset = 0;
    for line in after_open.split_inclusive('\n') {
        if line.trim() == "---" {
            return (
                Some(&after_open[..offset]),
                &after_open[offset + line.len()..],
            );
        }
        offset += line.len();
    }
    (None, content)
}

/// Parses `key: value` frontmatter lines: quotes, `[a, b]`, and comma lists.
pub(crate) fn parse_frontmatter(raw: &str) -> SkillFrontmatter {
    let mut meta = SkillFrontmatter::default();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match key.trim().to_lowercase().as_str() {
            "name" => meta.name = Some(unquote(value)),
            "description" => meta.description = Some(unquote(value)),
            "platforms" => meta.platforms = parse_list(value),
            _ => {}
        }
    }
    meta
}

/// Strips surrounding quotes and whitespace from one scalar value.
fn unquote(value: &str) -> String {
    value
        .trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .trim()
        .to_string()
}

/// Parses `[a, b]` and `a, b` list forms into lowercase items.
fn parse_list(value: &str) -> Vec<String> {
    value
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split(',')
        .map(unquote)
        .map(|item| item.to_lowercase())
        .filter(|item| !item.is_empty())
        .collect()
}
