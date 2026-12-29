use serde::{Deserialize, Serialize};

pub mod cad_tool;
pub mod installer;
pub mod mcp_config;
pub mod preflight;
pub mod process;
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
