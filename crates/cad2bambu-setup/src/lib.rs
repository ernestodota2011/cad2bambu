use serde::{Deserialize, Serialize};

pub mod cad_tool;
pub mod connections;
pub mod installer;
pub mod mcp_config;
pub mod preflight;
pub mod process;
#[cfg(windows)]
pub mod running_apps;
mod skill;
pub mod versions;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum AgentClientKind {
    ClaudeDesktop,
    ClaudeCli,
    OpenAiDesktop,
    CodexCli,
    AntigravityDesktop,
    AgyCli,
}

impl AgentClientKind {
    pub const ALL: [Self; 6] = [
        Self::ClaudeDesktop,
        Self::ClaudeCli,
        Self::OpenAiDesktop,
        Self::CodexCli,
        Self::AntigravityDesktop,
        Self::AgyCli,
    ];

    /// El nombre que usan `setup --clients` y el instalador de Windows.
    pub fn option_name(&self) -> &'static str {
        match self {
            Self::ClaudeDesktop => "claude-desktop",
            Self::ClaudeCli => "claude-cli",
            Self::OpenAiDesktop => "chatgpt-desktop",
            Self::CodexCli => "codex-cli",
            Self::AntigravityDesktop => "antigravity-desktop",
            Self::AgyCli => "agy-cli",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckItem {
    pub id: String,
    pub title: String,
    pub passed: bool,
    pub detail: String,
    pub official_url: Option<String>,
    pub manual_steps: Vec<String>,
    pub auto_install_cmd: Option<String>,
}
