use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentHomes {
    pub home: PathBuf,
    pub claude: PathBuf,
    pub claude_json: PathBuf,
    pub codex: PathBuf,
    pub gemini: PathBuf,
    pub proc_root: PathBuf,
    pub claude_memory_override: bool,
}

impl AgentHomes {
    pub fn under(home: &Path) -> Self {
        Self {
            home: home.to_owned(),
            claude: home.join(".claude"),
            claude_json: home.join(".claude.json"),
            codex: home.join(".codex"),
            gemini: home.join(".gemini"),
            proc_root: PathBuf::from(crate::platform::PROC_ROOT),
            claude_memory_override: false,
        }
    }

    pub fn with_proc_root(mut self, proc_root: &Path) -> Self {
        self.proc_root = proc_root.to_owned();
        self
    }

    pub fn from_env() -> Option<Self> {
        let home = crate::config::home_dir()?;
        let mut homes = Self::under(&home);
        if let Some(dir) = env_path("CLAUDE_CONFIG_DIR") {
            homes.claude_json = dir.join(".claude.json");
            homes.claude = dir;
        }
        if let Some(dir) = env_path("CODEX_HOME") {
            homes.codex = dir;
        }
        homes.claude_memory_override = [
            "CLAUDE_COWORK_MEMORY_PATH_OVERRIDE",
            "CLAUDE_CODE_REMOTE_MEMORY_DIR",
        ]
        .iter()
        .any(|name| env_path(name).is_some());
        Some(homes)
    }

    pub fn antigravity(&self) -> PathBuf {
        self.gemini.join("antigravity-cli")
    }
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}
