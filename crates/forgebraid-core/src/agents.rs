use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Agent {
    ClaudeCode,
    Codex,
    Antigravity,
}

impl Agent {
    pub const ALL: [Agent; 3] = [Agent::ClaudeCode, Agent::Codex, Agent::Antigravity];

    pub fn name(self) -> &'static str {
        match self {
            Agent::ClaudeCode => "Claude Code",
            Agent::Codex => "Codex",
            Agent::Antigravity => "Antigravity",
        }
    }

    pub fn short(self) -> char {
        match self {
            Agent::ClaudeCode => 'C',
            Agent::Codex => 'X',
            Agent::Antigravity => 'A',
        }
    }

    pub fn setup_files(self) -> &'static [&'static str] {
        match self {
            Agent::ClaudeCode => &["CLAUDE.md", "CLAUDE.local.md", ".claude"],
            Agent::Codex => &["AGENTS.md", "AGENTS.override.md", ".codex"],
            Agent::Antigravity => &["GEMINI.md", ".agents", ".agent"],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentSetup {
    pub agent: Agent,
    #[serde(serialize_with = "crate::lossy::paths")]
    pub files: Vec<PathBuf>,
}

pub fn detect(dir: &Path) -> Vec<AgentSetup> {
    Agent::ALL
        .into_iter()
        .filter_map(|agent| {
            let files: Vec<PathBuf> = agent
                .setup_files()
                .iter()
                .map(PathBuf::from)
                .filter(|name| dir.join(name).symlink_metadata().is_ok())
                .collect();
            (!files.is_empty()).then_some(AgentSetup { agent, files })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_each_agent_by_its_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("AGENTS.md"), "").unwrap();
        std::fs::create_dir(dir.path().join(".claude")).unwrap();
        let found = detect(dir.path());
        assert_eq!(
            found,
            vec![
                AgentSetup {
                    agent: Agent::ClaudeCode,
                    files: vec![".claude".into()],
                },
                AgentSetup {
                    agent: Agent::Codex,
                    files: vec!["AGENTS.md".into()],
                },
            ]
        );
    }
}
