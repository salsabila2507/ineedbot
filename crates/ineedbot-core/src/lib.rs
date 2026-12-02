use serde::{Deserialize, Serialize};

/// Supported LLM providers for BYOK (Bring Your Own Key).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    OpenAi,
    Anthropic,
    Gemini,
    OpenRouter,
    CustomOpenAi,
}

impl ProviderKind {
    pub fn default_base_url(&self) -> &'static str {
        match self {
            ProviderKind::OpenAi => "https://api.openai.com/v1",
            ProviderKind::Anthropic => "https://api.anthropic.com/v1",
            ProviderKind::Gemini => "https://generativelanguage.googleapis.com/v1beta/openai",
            ProviderKind::OpenRouter => "https://openrouter.ai/api/v1",
            ProviderKind::CustomOpenAi => "https://api.openai.com/v1",
        }
    }

    pub fn default_model(&self) -> &'static str {
        match self {
            ProviderKind::OpenAi => "gpt-4o-mini",
            ProviderKind::Anthropic => "claude-sonnet-4-20250514",
            ProviderKind::Gemini => "gemini-2.5-flash",
            ProviderKind::OpenRouter => "openai/gpt-4o-mini",
            ProviderKind::CustomOpenAi => "gpt-4o-mini",
        }
    }
}

/// User-supplied BYOK configuration stored locally on device.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ByokConfig {
    pub provider: ProviderKind,
    pub api_key: String,
    pub model: String,
    pub base_url: Option<String>,
}

/// Customizable avatar configuration: built-in InNeedHood preset, uploaded image, or accent color.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AvatarConfig {
    pub name: String,
    /// "preset" | "image" | "orb"
    pub kind: String,
    /// e.g. "./avatars/hood-0.png"
    pub preset_path: String,
    pub accent_color: String,
    pub image_data_url: Option<String>,
}

impl Default for AvatarConfig {
    fn default() -> Self {
        Self {
            name: "ineedbot".to_string(),
            kind: "preset".to_string(),
            preset_path: "./avatars/hood-0.png".to_string(),
            accent_color: "#6960F1".to_string(),
            image_data_url: None,
        }
    }
}

/// Execution mode: Lokal (on-phone) or Cloud (connected to a VPS running `ineedbot-node`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentMode {
    Lokal,
    Cloud,
}

/// A saved Cloud (VPS) connection profile. Users can add and switch between multiple Clouds.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudProfile {
    pub id: String,
    pub label: String,
    pub endpoint: String,
    pub token: String,
}

/// Multi-agent profile: each agent has its own avatar, role/AGENT.md instructions, and model override.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentProfile {
    pub id: String,
    pub name: String,
    pub role: String,
    pub avatar: AvatarConfig,
    pub agent_md: String,
    pub model_override: Option<String>,
}

/// File/Image/ZIP attachment sent with a prompt.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachmentPayload {
    pub name: String,
    pub mime: String,
    /// Base64-encoded file bytes.
    pub data_base64: String,
}

/// Listening TCP port discovered on the Cloud VPS.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortInfo {
    pub port: u16,
    pub process: String,
    pub preview_path: String,
}

/// Client -> Cloud Gateway WebSocket message.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientEnvelope {
    RunTask {
        session_id: String,
        prompt: String,
        byok: ByokConfig,
        #[serde(default)]
        agent_md: String,
        #[serde(default)]
        attachments: Vec<AttachmentPayload>,
    },
    TermExec {
        cmd: String,
    },
    ListPorts,
    ReadAgentMd,
    WriteAgentMd {
        content: String,
    },
    Ping,
}

/// Cloud Gateway (`ineedbot-node`) / Lokal Agent -> Mobile UI streaming events.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    Ready {
        node_version: String,
        ineed_connected: bool,
    },
    Started {
        session_id: String,
        text: String,
    },
    Note {
        session_id: String,
        text: String,
    },
    Tool {
        session_id: String,
        name: String,
    },
    Text {
        session_id: String,
        text: String,
    },
    Done {
        session_id: String,
        text: String,
        changed: Vec<String>,
        aborted: bool,
    },
    Error {
        session_id: String,
        text: String,
    },
    TermOutput {
        stdout: String,
        stderr: String,
        exit_code: i32,
    },
    PortsList {
        ports: Vec<PortInfo>,
    },
    AgentMdContent {
        content: String,
    },
    Pong,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_agent_event() {
        let ev = AgentEvent::Tool {
            session_id: "s1".into(),
            name: "read_file".into(),
        };
        let json = serde_json::to_string(&ev).unwrap();
        let parsed: AgentEvent = serde_json::from_str(&json).unwrap();
        match parsed {
            AgentEvent::Tool { session_id, name } => {
                assert_eq!(session_id, "s1");
                assert_eq!(name, "read_file");
            }
            _ => panic!("unexpected variant"),
        }
    }
}
