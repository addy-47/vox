//! ============================================================================
//! skill_catalog_test.rs — Progressive Skill Discovery & `load_skill` Seam
//! ============================================================================
//! Category  : Integration (Seam) / Component
//! Component : harness/skills.rs + harness/tools/load_skill.rs
//!             + harness/tools/registry.rs
//! Binary    : skill_catalog_test
//! Prereqs   : none (temporary skill roots, isolated temporary database)
//! Run       : cargo nextest run --test skill_catalog_test --release --test-threads=1
//! ============================================================================

mod common;

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use serde_json::json;
use vox_core::{
    core::events::PipelineMode,
    harness::{
        skills::{SkillCatalog, SkillPlatform},
        tools::LoadSkillTool,
        ToolDefinition, ToolError, ToolExecutionContext, ToolRegistry,
    },
    services::memory::ml::estimate_tokens,
};

// ─── Helpers ────────────────────────────────────────────────────────────────

/// Writes `<skills_root>/<dir>/SKILL.md` and returns the skill directory.
fn write_skill(skills_root: &Path, dir: &str, frontmatter: Option<&str>, body: &str) -> PathBuf {
    let skill_dir = skills_root.join(dir);
    std::fs::create_dir_all(&skill_dir).expect("create skill dir");
    let content = match frontmatter {
        Some(frontmatter) => format!("---\n{frontmatter}\n---\n{body}"),
        None => body.to_string(),
    };
    std::fs::write(skill_dir.join("SKILL.md"), content).expect("write SKILL.md");
    skill_dir
}

/// Skill names rendered in the Tier 1 index, in document order.
fn indexed_names(xml: &str) -> Vec<String> {
    xml.split("<skill name=\"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next().map(str::to_string))
        .collect()
}

// ─── Catalog Discovery ─────────────────────────────────────────────────────

/// PURPOSE:  Catch frontmatter being ignored or an unnamed skill disappearing
///           instead of defaulting to its directory name.
/// SCENARIO: One skill declares a quoted name and description; one skill has no
///           frontmatter at all.
/// ASSERTS:  The declared name and description are indexed; the bare skill is
///           indexed under its directory name with an empty description.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   In `collect_skills`, always use `dir_name` instead of `meta.name`.
#[test]
fn discovery_reads_frontmatter_and_falls_back_to_directory_name() {
    let global = tempfile::tempdir().expect("temp global root");
    let skills = global.path().join("skills");
    write_skill(
        &skills,
        "alpha-dir",
        Some("name: \"Alpha Skill\"\ndescription: Does alpha things"),
        "Alpha body",
    );
    write_skill(&skills, "beta", None, "Beta body");

    let catalog = SkillCatalog::discover(global.path(), None, SkillPlatform::Desktop);

    let alpha = catalog
        .get("Alpha Skill")
        .expect("declared name is indexed");
    assert_eq!(alpha.description, "Does alpha things");
    let beta = catalog.get("beta").expect("directory name is the fallback");
    assert_eq!(beta.description, "");
    assert!(beta.platforms.is_empty(), "no platforms key means both");
}

/// PURPOSE:  Catch workspace skills not overriding a global skill of the same
///           name, which hides the project-specific instructions.
/// SCENARIO: `alpha` exists in both the global and the workspace root.
/// ASSERTS:  Exactly one `alpha` entry is indexed and it carries the workspace
///           description and directory.
/// CLASS:    regression
/// REQUIRES: none
/// MUTANT:   In `discover`, collect the workspace root before the global root.
#[test]
fn workspace_skill_overrides_global_skill_with_same_name() {
    let global = tempfile::tempdir().expect("temp global root");
    let workspace = tempfile::tempdir().expect("temp workspace root");
    write_skill(
        &global.path().join("skills"),
        "alpha",
        Some("description: Global alpha"),
        "Global body",
    );
    let workspace_dir = write_skill(
        &workspace.path().join(".agents/skills"),
        "alpha",
        Some("description: Workspace alpha"),
        "Workspace body",
    );

    let catalog = SkillCatalog::discover(
        global.path(),
        Some(workspace.path()),
        SkillPlatform::Desktop,
    );

    let alpha = catalog.get("alpha").expect("alpha is indexed once");
    assert_eq!(alpha.description, "Workspace alpha");
    assert_eq!(alpha.dir, workspace_dir);
    let xml = catalog.available_skills_xml(None).expect("index");
    assert_eq!(
        xml.matches("name=\"alpha\"").count(),
        1,
        "override must not duplicate the entry: {xml}"
    );
}

/// PURPOSE:  Catch nondeterministic directory-order output in the skills index.
/// SCENARIO: Skills are created on disk as zeta, alpha, mu.
/// ASSERTS:  The rendered index lists alpha, mu, zeta.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Replace the `BTreeMap` with a `HashMap`.
#[test]
fn catalog_renders_skills_in_alphabetical_order() {
    let global = tempfile::tempdir().expect("temp global root");
    let skills = global.path().join("skills");
    for name in ["zeta", "alpha", "mu"] {
        write_skill(&skills, name, None, "body");
    }

    let catalog = SkillCatalog::discover(global.path(), None, SkillPlatform::Desktop);
    let xml = catalog.available_skills_xml(None).expect("index");

    assert_eq!(indexed_names(&xml), ["alpha", "mu", "zeta"]);
}

/// PURPOSE:  Catch a desktop-only skill leaking onto Android or an
///           android-only skill leaking onto desktop.
/// SCENARIO: One skill declares `desktop`, one declares `[android]`, one omits
///           the key.
/// ASSERTS:  Each platform sees its own skill plus the unrestricted one and
///           never the other platform's skill.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   In `is_available_on`, return `true` when the list is non-empty.
#[test]
fn platform_filter_excludes_skills_declared_for_the_other_platform() {
    let global = tempfile::tempdir().expect("temp global root");
    let skills = global.path().join("skills");
    write_skill(&skills, "desk", Some("platforms: desktop"), "body");
    write_skill(&skills, "droid", Some("platforms: [android]"), "body");
    write_skill(&skills, "both", None, "body");

    let desktop = SkillCatalog::discover(global.path(), None, SkillPlatform::Desktop);
    assert!(desktop.get("desk").is_some());
    assert!(desktop.get("both").is_some());
    assert!(desktop.get("droid").is_none());

    let android = SkillCatalog::discover(global.path(), None, SkillPlatform::Android);
    assert!(android.get("droid").is_some());
    assert!(android.get("both").is_some());
    assert!(android.get("desk").is_none());

    let droid = android.get("droid").expect("android skill");
    assert_eq!(
        droid.platforms,
        vec!["android".to_string()],
        "bracket list is parsed"
    );
}

/// PURPOSE:  Catch the Tier 1 index exceeding its 5% budget or dropping skills
///           from the front, which would starve the highest-priority entries.
/// SCENARIO: Three skills with long descriptions and a cap of half the full index.
/// ASSERTS:  The capped index stays under the cap, keeps a prefix of the sorted
///           names, drops the tail deterministically, and returns `None` at zero.
/// CLASS:    edge-case
/// REQUIRES: none
/// MUTANT:   In `available_skills_xml`, pop from the front of `included`.
#[test]
fn budget_cap_drops_skills_from_the_end_until_the_index_fits() {
    let global = tempfile::tempdir().expect("temp global root");
    let skills = global.path().join("skills");
    let long = "detail ".repeat(80);
    for name in ["alpha", "mu", "zeta"] {
        write_skill(&skills, name, Some(&format!("description: {long}")), "body");
    }
    let catalog = SkillCatalog::discover(global.path(), None, SkillPlatform::Desktop);

    let full = catalog.available_skills_xml(None).expect("uncapped index");
    assert_eq!(indexed_names(&full), ["alpha", "mu", "zeta"]);

    let cap = estimate_tokens(&full) / 2;
    let capped = catalog
        .available_skills_xml(Some(cap))
        .expect("some skill still fits");
    assert!(estimate_tokens(&capped) <= cap, "cap is respected");
    let kept = indexed_names(&capped);
    assert!(!kept.is_empty() && kept.len() < 3, "tail dropped: {kept:?}");
    assert_eq!(kept[..], indexed_names(&full)[..kept.len()], "prefix kept");

    assert_eq!(
        catalog.available_skills_xml(Some(usize::MAX)).as_deref(),
        Some(full.as_str())
    );
    assert!(catalog.available_skills_xml(Some(0)).is_none());
    assert_eq!(SkillCatalog::index_token_cap(Some(1000)), Some(50));
    assert_eq!(SkillCatalog::index_token_cap(None), None);
}

/// PURPOSE:  Catch a directory without SKILL.md being indexed as an empty skill.
/// SCENARIO: A skill directory exists but holds no SKILL.md.
/// ASSERTS:  The catalog is empty and renders no index block.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   In `collect_skills`, default missing content to an empty string.
#[test]
fn discovery_skips_directories_without_a_skill_file() {
    let global = tempfile::tempdir().expect("temp global root");
    std::fs::create_dir_all(global.path().join("skills/empty")).expect("create dir");

    let catalog = SkillCatalog::discover(global.path(), None, SkillPlatform::Desktop);

    assert!(catalog.get("empty").is_none());
    assert!(catalog.available_skills_xml(None).is_none());
}

// ─── `load_skill` Tool Integrity ────────────────────────────────────────────

/// PURPOSE:  Catch `load_skill` returning raw frontmatter, hiding sibling
///           asset paths, or reading outside the catalog-resolved directory.
/// SCENARIO: A workspace skill has frontmatter, a body, and both asset folders.
/// ASSERTS:  The observation is wrapped in `<skill_content name>`, contains the
///           body, omits the frontmatter, and names references/ and scripts/.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   In `load_skill`, return `content` instead of the split body.
#[tokio::test]
async fn load_skill_returns_body_without_frontmatter_and_asset_paths() {
    let (_guard, _ports, state) = common::harness::setup_isolated_app_state().await;
    let global = tempfile::tempdir().expect("temp global root");
    let workspace = tempfile::tempdir().expect("temp workspace root");
    let skill_dir = write_skill(
        &workspace.path().join(".agents/skills"),
        "alpha",
        Some("name: alpha\ndescription: Alpha description"),
        "Alpha body line.",
    );
    std::fs::create_dir_all(skill_dir.join("references")).expect("create references");
    std::fs::create_dir_all(skill_dir.join("scripts")).expect("create scripts");
    let catalog = SkillCatalog::discover(
        global.path(),
        Some(workspace.path()),
        SkillPlatform::current(),
    );
    let ctx =
        ToolExecutionContext::new(Arc::clone(&state), 1, 1, state.pipeline.turn_cancel_token())
            .with_skill_catalog(catalog);

    let result = LoadSkillTool
        .execute(PipelineMode::Modular, json!({ "name": "alpha" }), &ctx)
        .await
        .expect("load_skill must succeed for a catalogued skill");

    assert!(result.content.starts_with("<skill_content name=\"alpha\">"));
    assert!(result.content.contains("Alpha body line."));
    assert!(
        !result.content.contains("description: Alpha description"),
        "frontmatter must be stripped: {}",
        result.content
    );
    assert!(result.content.contains(&format!(
        "references/: {}",
        skill_dir.join("references").display()
    )));
    assert!(result.content.contains(&format!(
        "scripts/: {}",
        skill_dir.join("scripts").display()
    )));
}

/// PURPOSE:  Catch `load_skill` reading a skill that the catalog never offered,
///           which would bypass the Tier 1 disclosure gate.
/// SCENARIO: The catalog holds `alpha`; the model calls `load_skill("ghost")`.
/// ASSERTS:  The call fails with InvalidArguments naming the unknown skill.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   In `load_skill`, resolve `ctx.skill_catalog.get(name)` with
///           `unwrap_or(&SkillEntry::default())`.
#[tokio::test]
async fn load_skill_rejects_name_absent_from_catalog() {
    let (_guard, _ports, state) = common::harness::setup_isolated_app_state().await;
    let global = tempfile::tempdir().expect("temp global root");
    let skills = global.path().join("skills");
    write_skill(&skills, "alpha", None, "body");
    let catalog = SkillCatalog::discover(global.path(), None, SkillPlatform::current());
    let ctx =
        ToolExecutionContext::new(Arc::clone(&state), 1, 1, state.pipeline.turn_cancel_token())
            .with_skill_catalog(catalog);

    let err = LoadSkillTool
        .execute(PipelineMode::Modular, json!({ "name": "ghost" }), &ctx)
        .await
        .expect_err("unknown skill must be rejected");

    assert!(
        matches!(&err, ToolError::InvalidArguments(message) if message.contains("Unknown skill 'ghost'")),
        "unexpected error: {err}"
    );
}

/// PURPOSE:  Catch an empty skill name reaching catalog lookup and matching a
///           default entry.
/// SCENARIO: The model calls `load_skill` with an empty `name`.
/// ASSERTS:  The call fails with InvalidArguments before any lookup.
/// CLASS:    error-path
/// REQUIRES: none
/// MUTANT:   Remove the `name.is_empty()` guard in `load_skill`.
#[tokio::test]
async fn load_skill_rejects_empty_name() {
    let (_guard, _ports, state) = common::harness::setup_isolated_app_state().await;
    let ctx =
        ToolExecutionContext::new(Arc::clone(&state), 1, 1, state.pipeline.turn_cancel_token());

    let err = LoadSkillTool
        .execute(PipelineMode::Modular, json!({ "name": "  " }), &ctx)
        .await
        .expect_err("empty name must be rejected");

    assert!(
        matches!(&err, ToolError::InvalidArguments(message) if message.contains("non-empty")),
        "unexpected error: {err}"
    );
}

// ─── Registry Surface ───────────────────────────────────────────────────────

/// PURPOSE:  Catch `load_skill` being unregistered or a platform-only tool
///           leaking into the wrong target's default registry.
/// SCENARIO: The default registry is filtered for Modular mode.
/// ASSERTS:  `load_skill` is present and the count is 6 on desktop, 5 on Android.
/// CLASS:    contract
/// REQUIRES: none
/// MUTANT:   Remove `reg.register(Arc::new(LoadSkillTool))` from
///           `with_default_tools`.
#[test]
fn default_registry_exposes_load_skill_and_matches_target_tool_count() {
    let defs = ToolRegistry::with_default_tools().canonical_definitions(PipelineMode::Modular);

    assert!(
        defs.iter().any(|tool| tool.name == "load_skill"),
        "load_skill must be registered: {:?}",
        defs.iter().map(|tool| &tool.name).collect::<Vec<_>>()
    );
    let expected = if cfg!(any(target_os = "android", target_os = "ios")) {
        5
    } else {
        6
    };
    assert_eq!(defs.len(), expected, "unexpected Modular tool count");
}
