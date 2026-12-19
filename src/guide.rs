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
const CLI: &str = include_str!("../skills/obsidian/obsidian-cli/SKILL.md");
const HEADLESS: &str = include_str!("../skills/obsidian/obsidian-headless/SKILL.md");
const DEFUDDLE: &str = include_str!("../skills/obsidian/defuddle/SKILL.md");
const KNAP: &str = include_str!("../skills/obsidian/knap/SKILL.md");

/// Topic names accepted by notes.guide (short and official names).
pub const TOPICS: &[&str] = &[
    "index", "markdown", "bases", "canvas", "cli", "headless", "defuddle", "knap",
];

fn lookup(topic: &str) -> Option<(&'static str, &'static str)> {
    match topic.trim().to_ascii_lowercase().as_str() {
        "" | "index" | "skills" | "obsidian-skills" => Some(("index", INDEX)),
        "markdown" | "obsidian-markdown" => Some(("obsidian-markdown", MARKDOWN)),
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
    let (skill, content) = lookup(topic).ok_or_else(|| {
        ObsidianError::Invalid(format!(
            "unknown guide topic '{topic}'; use one of: {}",
            TOPICS.join(", ")
        ))
    })?;
    Ok(json!({
        "topic": topic,
        "skill": skill,
        "source": "https://github.com/obsidianmd/obsidian-skills",
        "source_commit": SOURCE_COMMIT,
        "license": "MIT",
        "content": content,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        for topic in TOPICS.iter().skip(1) {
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
    fn unknown_topic_is_an_error_not_a_substitute() {
        assert!(guide(Some("serena")).is_err());
        assert!(guide(Some("markdownn")).is_err());
    }
}
