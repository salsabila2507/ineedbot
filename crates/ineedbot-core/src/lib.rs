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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ByokConfig {
    pub provider: ProviderKind,
    pub api_key: String,
    pub model: String,
    pub base_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AvatarConfig {
    pub name: String,
    /// "preset" | "image" | "orb"
    pub kind: String,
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
            accent_color: "#7C5CFC".to_string(),
            image_data_url: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentMode {
    Lokal,
    Cloud,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudProfile {
    pub id: String,
    pub label: String,
    pub endpoint: String,
    pub token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    #[default]
    Ask,
    AlwaysAsk,
    Turbo,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultEntry {
    pub id: String,
    pub label: String,
    pub key_name: String,
    pub secret: String,
    /// "shared" | "agent"
    pub scope: String,
    pub agent_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentProfile {
    pub id: String,
    pub name: String,
    pub role: String,
    pub avatar: AvatarConfig,
    pub agent_md: String,
    pub model_override: Option<String>,
    #[serde(default)]
    pub enabled_skills: Vec<String>,
    #[serde(default)]
    pub permission_mode: PermissionMode,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachmentPayload {
    pub name: String,
    pub mime: String,
    pub data_base64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortInfo {
    pub port: u16,
    pub process: String,
    pub preview_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduleJob {
    pub id: String,
    pub name: String,
    pub interval_mins: u64,
    pub prompt: String,
    pub enabled: bool,
    pub last_run: Option<String>,
    pub last_result: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowDef {
    pub id: String,
    pub name: String,
    pub description: String,
    pub steps: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillItem {
    pub id: String,
    pub name: String,
    pub description: String,
    pub instructions: String,
}

/// Client -> Cloud Gateway WebSocket message.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientEnvelope {
    RunTask {
        session_id: String,
        #[serde(default)]
        agent_id: Option<String>,
        prompt: String,
        byok: ByokConfig,
        #[serde(default)]
        agent_md: String,
        #[serde(default)]
        memory: String,
        #[serde(default)]
        history: Vec<ChatMessage>,
        #[serde(default)]
        vault_hints: Vec<String>,
        #[serde(default)]
        permission_mode: PermissionMode,
        #[serde(default)]
        approved: bool,
        #[serde(default)]
        attachments: Vec<AttachmentPayload>,
    },
    TermExec {
        cmd: String,
        #[serde(default)]
        agent_id: Option<String>,
    },
    ListPorts,
    ListFiles {
        #[serde(default)]
        subpath: String,
        #[serde(default)]
        agent_id: Option<String>,
    },
    ReadFile {
        path: String,
        #[serde(default)]
        agent_id: Option<String>,
    },
    ReadAgentMd {
        #[serde(default)]
        agent_id: Option<String>,
    },
    WriteAgentMd {
        content: String,
        #[serde(default)]
        agent_id: Option<String>,
    },
    ReadMemory {
        #[serde(default)]
        agent_id: Option<String>,
    },
    WriteMemory {
        content: String,
        #[serde(default)]
        agent_id: Option<String>,
    },
    ListVault {
        #[serde(default)]
        agent_id: Option<String>,
    },
    SaveVault {
        entry: VaultEntry,
    },
    DeleteVault {
        id: String,
    },
    ListSchedules,
    SaveSchedule {
        job: ScheduleJob,
    },
    DeleteSchedule {
        id: String,
    },
    ListWorkflows,
    SaveWorkflow {
        workflow: WorkflowDef,
    },
    RunWorkflow {
        id: String,
        session_id: String,
        byok: ByokConfig,
    },
    ListSkills,
    BrowserFetch {
        url: String,
        #[serde(default)]
        agent_id: Option<String>,
    },
    UploadClientLogs {
        logs: String,
    },
    ReadLogs,
    /// Screen-driven loop: look at the device, pick one action per step, repeat.
    Hand {
        session_id: String,
        goal: String,
        #[serde(default = "default_max_steps")]
        max_steps: u32,
        #[serde(default = "default_screenshot_every")]
        screenshot_every: u32,
        byok: ByokConfig,
        /// Set once the person approved typing credentials on screen.
        #[serde(default)]
        approved: bool,
    },
    Ping,
}

fn default_max_steps() -> u32 {
    20
}

fn default_screenshot_every() -> u32 {
    1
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
    FilesList {
        subpath: String,
        entries: Vec<WorkspaceEntry>,
    },
    FileContent {
        path: String,
        content: String,
    },
    AgentMdContent {
        content: String,
    },
    MemoryContent {
        agent_id: String,
        content: String,
    },
    VaultList {
        entries: Vec<VaultEntry>,
    },
    SchedulesList {
        jobs: Vec<ScheduleJob>,
    },
    WorkflowsList {
        workflows: Vec<WorkflowDef>,
    },
    SkillsList {
        skills: Vec<SkillItem>,
    },
    BrowserPage {
        url: String,
        title: String,
        status: u16,
        text_preview: String,
        html_preview: String,
        #[serde(default)]
        screenshot_base64: Option<String>,
    },
    LogsContent {
        node_logs: String,
        client_logs: String,
    },
    /// One executed (or attempted) step of a Hand run.
    HandStep {
        session_id: String,
        step: u32,
        action: String,
        note: String,
    },
    /// A screenshot the loop looked at, so the app can show what the agent saw.
    HandFrame {
        session_id: String,
        image_b64: String,
        width: u32,
        height: u32,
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

    #[test]
    fn roundtrip_hand() {
        let env = ClientEnvelope::Hand {
            session_id: "hand-1".into(),
            goal: "buka Pengaturan".into(),
            max_steps: 12,
            screenshot_every: 2,
            byok: ByokConfig {
                provider: ProviderKind::CustomOpenAi,
                api_key: "k".into(),
                model: "vlm".into(),
                base_url: Some("https://router.example/v1".into()),
            },
            approved: false,
        };
        let raw = serde_json::to_string(&env).unwrap();
        assert!(raw.contains("\"type\":\"hand\""));
        let dec: ClientEnvelope = serde_json::from_str(&raw).unwrap();
        match dec {
            ClientEnvelope::Hand {
                session_id,
                max_steps,
                screenshot_every,
                approved,
                ..
            } => {
                assert_eq!(session_id, "hand-1");
                assert_eq!(max_steps, 12);
                assert_eq!(screenshot_every, 2);
                assert!(!approved);
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn hand_defaults_are_bounded() {
        let raw = r#"{"type":"hand","session_id":"s","goal":"g",
            "byok":{"provider":"custom_open_ai","api_key":"k","model":"m","base_url":null}}"#;
        let dec: ClientEnvelope = serde_json::from_str(raw).unwrap();
        match dec {
            ClientEnvelope::Hand {
                max_steps,
                screenshot_every,
                approved,
                ..
            } => {
                assert_eq!(max_steps, 20);
                assert_eq!(screenshot_every, 1);
                assert!(!approved);
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn roundtrip_step_and_frame() {
        let step = AgentEvent::HandStep {
            session_id: "s".into(),
            step: 3,
            action: "tap 10,20".into(),
            note: "tekan ikon Pengaturan".into(),
        };
        let raw = serde_json::to_string(&step).unwrap();
        assert!(matches!(
            serde_json::from_str::<AgentEvent>(&raw).unwrap(),
            AgentEvent::HandStep { step: 3, .. }
        ));

        let frame = AgentEvent::HandFrame {
            session_id: "s".into(),
            image_b64: "iVBORw0KGgo=".into(),
            width: 1080,
            height: 2400,
        };
        let raw = serde_json::to_string(&frame).unwrap();
        match serde_json::from_str::<AgentEvent>(&raw).unwrap() {
            AgentEvent::HandFrame { width, height, .. } => {
                assert_eq!((width, height), (1080, 2400));
            }
            other => panic!("unexpected variant: {other:?}"),
        }
    }

    #[test]
    fn roundtrip_schedule_and_workflow() {
        let env = ClientEnvelope::SaveSchedule {
            job: ScheduleJob {
                id: "j1".into(),
                name: "Hourly check".into(),
                interval_mins: 60,
                prompt: "git status".into(),
                enabled: true,
                last_run: None,
                last_result: None,
            },
        };
        let raw = serde_json::to_string(&env).unwrap();
        let dec: ClientEnvelope = serde_json::from_str(&raw).unwrap();
        assert!(matches!(dec, ClientEnvelope::SaveSchedule { .. }));
    }

    #[test]
    fn roundtrip_vault_and_history_task() {
        let env = ClientEnvelope::RunTask {
            session_id: "s-1".into(),
            agent_id: Some("agent-1".into()),
            prompt: "cek port".into(),
            byok: ByokConfig {
                provider: ProviderKind::OpenAi,
                api_key: "k".into(),
                model: "m".into(),
                base_url: None,
            },
            agent_md: "rules".into(),
            memory: "user prefers port 8090".into(),
            history: vec![ChatMessage {
                role: "user".into(),
                content: "buat web".into(),
            }],
            vault_hints: vec!["SMTP_PASS (shared)".into()],
            permission_mode: PermissionMode::Ask,
            approved: false,
            attachments: vec![],
        };
        let raw = serde_json::to_string(&env).unwrap();
        let dec: ClientEnvelope = serde_json::from_str(&raw).unwrap();
        assert!(matches!(dec, ClientEnvelope::RunTask { .. }));

        let v = ClientEnvelope::SaveVault {
            entry: VaultEntry {
                id: "v1".into(),
                label: "Gmail".into(),
                key_name: "SMTP_USER".into(),
                secret: "sec".into(),
                scope: "agent".into(),
                agent_id: Some("agent-1".into()),
            },
        };
        let vraw = serde_json::to_string(&v).unwrap();
        let vdec: ClientEnvelope = serde_json::from_str(&vraw).unwrap();
        assert!(matches!(vdec, ClientEnvelope::SaveVault { .. }));
    }
}
