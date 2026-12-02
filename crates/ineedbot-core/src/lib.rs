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

/// User-supplied BYOK configuration stored locally on device and forwarded per-session when needed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ByokConfig {
    pub provider: ProviderKind,
    pub api_key: String,
    pub model: String,
    pub base_url: Option<String>,
}

/// User-customizable avatar configuration (preset icon/eyes, color, or custom image data URL).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AvatarConfig {
    pub name: String,
    /// "eyes" | "orb" | "image"
    pub kind: String,
    pub accent_color: String,
    pub image_data_url: Option<String>,
}

impl Default for AvatarConfig {
    fn default() -> Self {
        Self {
            name: "ineedbot".to_string(),
            kind: "eyes".to_string(),
            accent_color: "#6960F1".to_string(),
            image_data_url: None,
        }
    }
}

/// Connection profile for an `ineedbot-node` VPS gateway.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VpsProfile {
    pub id: String,
    pub label: String,
    /// e.g. "https://bot.yourdomain.com" or "http://1.2.3.4:8787"
    pub endpoint: String,
    pub token: String,
}

/// Execution mode selected in the mobile UI.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentMode {
    /// Direct BYOK chat from the mobile app without touching a VPS.
    LocalDirect,
    /// Super-power mode routed through `ineedbot-node` on VPS -> `ineed` (`ineedcodes`).
    VpsIneed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: String,
    pub role: String,
    pub content: String,
    pub timestamp_ms: u64,
}

/// Client -> VPS Gateway WebSocket/HTTP request.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientEnvelope {
    RunTask {
        session_id: String,
        prompt: String,
        byok: ByokConfig,
    },
    Ping,
}

/// VPS Gateway (`ineedbot-node`) / Local Agent -> Mobile UI streaming events.
/// Mirrors `ineed serve` events (`started`, `note`, `tool`, `text`, `done`, `error`).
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
