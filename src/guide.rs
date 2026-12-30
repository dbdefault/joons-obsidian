//! notes.guide: official Obsidian skills, bundled unchanged.
//!
//! Source: obsidianmd/obsidian-skills (MIT), commit
//! 43d0e1faa2c671b07264cfd5e2406d6f5745eba5. See
//! skills/obsidian/SOURCE.md for the duplicate check against
//! existing JOONS tools. This module adds no execution code for
//! the skills: the AI reads the guide, then uses existing tools.

use serde_json::{Value, json};

use crate::tools::{ObsidianError, Result};

pub const SOURCE_COMMIT: &str = "43d0e1faa2c671b07264cfd5e2406d6f5745eba5";

const INDEX: &str = include_str!("../skills/obsidian/SOURCE.md");
const MARKDOWN: &str = concat!(
    include_str!("../skills/obsidian/obsidian-markdown/SKILL.md"),
    "\n\n--- references/PROPERTIES.md ---\n\n",
    include_str!("../skills/obsidian/obsidian-markdown/references/PROPERTIES.md"),
    "\n\n--- references/EMBEDS.md ---\n\n",
    include_str!("../skills/obsidian/obsidian-markdown/references/EMBEDS.md"),
    "\n\n--- references/CALLOUTS.md ---\n\n",
    include_str!("../skills/obsidian/obsidian-markdown/references/CALLOUTS.md"),
);
const BASES: &str = concat!(
    include_str!("../skills/obsidian/obsidian-bases/SKILL.md"),
    "\n\n--- references/FUNCTIONS_REFERENCE.md ---\n\n",
    include_str!("../skills/obsidian/obsidian-bases/references/FUNCTIONS_REFERENCE.md"),
);
const CANVAS: &str = concat!(
    include_str!("../skills/obsidian/json-canvas/SKILL.md"),
    "\n\n--- references/EXAMPLES.md ---\n\n",
    include_str!("../skills/obsidian/json-canvas/references/EXAMPLES.md"),
);
const PROPERTIES: &str =
    include_str!("../skills/obsidian/obsidian-markdown/references/PROPERTIES.md");
const CLI: &str = include_str!("../skills/obsidian/obsidian-cli/SKILL.md");
const HEADLESS: &str = include_str!("../skills/obsidian/obsidian-headless/SKILL.md");
const DEFUDDLE: &str = include_str!("../skills/obsidian/defuddle/SKILL.md");
const KNAP: &str = include_str!("../skills/obsidian/knap/SKILL.md");

/// Topic names accepted by notes.guide (short and official names).
pub const TOPICS: &[&str] = &[
    "index", "markdown", "bases", "canvas", "cli", "headless", "defuddle", "knap", "vaults",
];

fn vaults_guide() -> Result<Value> {
    let registered_names = crate::mcp::registered_vault_names()?;
    Ok(json!({
        "topic": "vaults",
        "skill": "vaults",
        "registered_names": registered_names,
        "usage": "Specify vault and target_pc explicitly. notes.search_cli uses a running Obsidian vault name.",
    }))
}

fn lookup(topic: &str) -> Option<(&'static str, &'static str)> {
    match topic.trim().to_ascii_lowercase().as_str() {
        "" | "index" | "skills" | "obsidian-skills" => Some(("index", INDEX)),
        "markdown" | "obsidian-markdown" => Some(("obsidian-markdown", MARKDOWN)),
        "properties" | "yaml" => Some(("obsidian-markdown/properties", PROPERTIES)),
        "bases" | "obsidian-bases" | "base" => Some(("obsidian-bases", BASES)),
        "canvas" | "json-canvas" => Some(("json-canvas", CANVAS)),
        "cli" | "obsidian-cli" => Some(("obsidian-cli", CLI)),
        "headless" | "obsidian-headless" => Some(("obsidian-headless", HEADLESS)),
        "defuddle" => Some(("defuddle", DEFUDDLE)),
        "knap" => Some(("knap", KNAP)),
        _ => None,
    }
}

/// notes.guide: read one official Obsidian skill guide.
/// No topic (or topic=index) returns the index with the
/// duplicate check against existing JOONS tools.
pub fn guide(topic: Option<&str>) -> Result<Value> {
    let topic = topic.unwrap_or("index");
    if topic.trim().eq_ignore_ascii_case("vaults") {
        return vaults_guide();
    }
    let (skill, content) = lookup(topic).ok_or_else(|| {
        ObsidianError::Invalid(format!(
            "INVALID_ARGUMENT: unknown guide topic '{topic}'; allowed topics: {}",
            TOPICS.join(", ")
        ))
    })?;
    let mut result = json!({
        "topic": topic,
        "skill": skill,
        "source": "https://github.com/obsidianmd/obsidian-skills",
        "source_commit": SOURCE_COMMIT,
        "license": "MIT",
        "content": content,
    });
    if skill == "obsidian-markdown" {
        result["recording_policy"] = json!(
            "JOONS policy, not an Obsidian requirement: read the shared recording manual, vault settings, templates and related originals first. Create UTF-8 notes with typed YAML title, date (YYYY-MM-DD), tags and aliases lists, one H1, real file links and dated sources. Quote YAML wikilinks. Separate facts, analysis and unknowns. Append only after reading; never duplicate frontmatter. Use the canonical vault unless a local target is requested. Verify the saved path, complete notes.read content, properties, evidence and link targets. Preserve originals; existing-note cleanup and manual digest require separate requests. Read original sources for each digest and include source and updated. Never store secrets."
        );
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_policy_is_separate_from_the_official_skill() {
        let guide = guide(Some("obsidian-markdown")).unwrap();
        assert_eq!(guide["content"], MARKDOWN);
        let policy = guide["recording_policy"].as_str().unwrap();
        for term in ["aliases", "source", "notes.read", "manual digest"] {
            assert!(policy.contains(term), "{term}");
        }
    }

    #[test]
    fn index_lists_all_seven_skills() {
        let v = guide(None).unwrap();
        let content = v["content"].as_str().unwrap();
        for name in [
            "obsidian-markdown",
            "obsidian-bases",
            "json-canvas",
            "obsidian-cli",
            "obsidian-headless",
            "defuddle",
            "knap",
        ] {
            assert!(content.contains(name), "index missing {name}");
        }
    }

    #[test]
    fn every_topic_returns_its_official_skill() {
        for topic in TOPICS.iter().skip(1).filter(|topic| **topic != "vaults") {
            let v = guide(Some(topic)).unwrap();
            let content = v["content"].as_str().unwrap();
            assert!(content.len() > 500, "{topic} guide too short");
            assert_eq!(v["source_commit"], SOURCE_COMMIT);
        }
        // Official long names work too.
        assert!(guide(Some("obsidian-markdown")).is_ok());
        assert!(guide(Some("json-canvas")).is_ok());
    }

    #[test]
    fn unknown_topic_lists_vaults_and_vaults_lists_registered_names() {
        let message = guide(Some("bogus-topic-xyz")).unwrap_err().to_string();
        assert!(
            message.contains("allowed topics: index, markdown, bases, canvas, cli, headless, defuddle, knap, vaults"),
            "{message}"
        );
        assert!(TOPICS.contains(&"vaults"));
        let vaults = guide(Some("vaults")).unwrap();
        assert_eq!(vaults["topic"], "vaults");
        assert_eq!(vaults["skill"], "vaults");
        assert!(vaults["registered_names"].is_array());
    }

    #[test]
    fn unknown_topic_is_an_error_not_a_substitute() {
        assert!(guide(Some("serena")).is_err());
        assert!(guide(Some("markdownn")).is_err());
    }
}
