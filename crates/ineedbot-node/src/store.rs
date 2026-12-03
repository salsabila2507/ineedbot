use ineedbot_core::{ScheduleJob, SkillItem, VaultEntry, WorkflowDef};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn state_dir(workdir: &Path) -> PathBuf {
    let dir = workdir.join(".ineedbot_state");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn load_schedules(workdir: &Path) -> Vec<ScheduleJob> {
    let p = state_dir(workdir).join("schedules.json");
    if let Ok(raw) = fs::read_to_string(p) {
        if let Ok(list) = serde_json::from_str::<Vec<ScheduleJob>>(&raw) {
            return list;
        }
    }
    vec![ScheduleJob {
        id: "sched-health".to_string(),
        name: "Cek Status Repo".to_string(),
        interval_mins: 60,
        prompt: "Jalankan git status dan laporkan apakah ada perubahan.".to_string(),
        enabled: false,
        last_run: None,
        last_result: None,
    }]
}

pub fn save_schedules(workdir: &Path, jobs: &[ScheduleJob]) {
    let p = state_dir(workdir).join("schedules.json");
    if let Ok(raw) = serde_json::to_string_pretty(jobs) {
        let _ = fs::write(p, raw);
    }
}

pub fn load_workflows(workdir: &Path) -> Vec<WorkflowDef> {
    let p = state_dir(workdir).join("workflows.json");
    if let Ok(raw) = fs::read_to_string(p) {
        if let Ok(list) = serde_json::from_str::<Vec<WorkflowDef>>(&raw) {
            return list;
        }
    }
    vec![
        WorkflowDef {
            id: "wf-review".to_string(),
            name: "Review & Test Workspace".to_string(),
            description: "Cek struktur file, jalankan test, dan rangkum temuan.".to_string(),
            steps: vec![
                "Periksa daftar file dan git status di workspace.".to_string(),
                "Jalankan unit test yang tersedia lalu laporkan hasilnya secara singkat.".to_string(),
            ],
        },
        WorkflowDef {
            id: "wf-deploy-check".to_string(),
            name: "Cek Port & Layanan Aktif".to_string(),
            description: "Scan port yang berjalan dan pastikan endpoint sehat.".to_string(),
            steps: vec![
                "Cek proses dan port yang sedang listening di VPS.".to_string(),
                "Pastikan semua layanan penting merespons normal.".to_string(),
            ],
        },
    ]
}

pub fn save_workflows(workdir: &Path, workflows: &[WorkflowDef]) {
    let p = state_dir(workdir).join("workflows.json");
    if let Ok(raw) = serde_json::to_string_pretty(workflows) {
        let _ = fs::write(p, raw);
    }
}

pub fn builtin_skills() -> Vec<SkillItem> {
    vec![
        SkillItem {
            id: "skill-rust".to_string(),
            name: "Rust & Cargo Engineer".to_string(),
            description: "Fokus pada Rust idiomatik, cargo check/test, dan keamanan memori.".to_string(),
            instructions: "Selalu verifikasi kode Rust dengan cargo test/check dan jaga fungsi tetap modular.".to_string(),
        },
        SkillItem {
            id: "skill-android".to_string(),
            name: "Android & ADB Specialist".to_string(),
            description: "Inspeksi APK, adb logcat, dan uji UI di emulator/perangkat.".to_string(),
            instructions: "Gunakan adb untuk verifikasi nyata di perangkat/emulator sebelum melapor selesai.".to_string(),
        },
        SkillItem {
            id: "skill-web-ports".to_string(),
            name: "Web & Port Debugger".to_string(),
            description: "Debug server lokal, port proxy, dan endpoint HTTP/WebSocket.".to_string(),
            instructions: "Periksa port yang listening, status HTTP, dan log server saat debugging web.".to_string(),
        },
        SkillItem {
            id: "skill-concise-id".to_string(),
            name: "Ringkas Bahasa Indonesia".to_string(),
            description: "Jawaban singkat, jelas, langsung ke inti dalam Bahasa Indonesia.".to_string(),
            instructions: "Jawab singkat, padat, dan hanya laporkan fakta yang benar-benar terverifikasi.".to_string(),
        },
    ]
}

pub fn load_vault(workdir: &Path) -> Vec<VaultEntry> {
    let p = state_dir(workdir).join("vault.json");
    if let Ok(raw) = fs::read_to_string(p) {
        if let Ok(list) = serde_json::from_str::<Vec<VaultEntry>>(&raw) {
            return list;
        }
    }
    vec![]
}

pub fn save_vault(workdir: &Path, entries: &[VaultEntry]) {
    let p = state_dir(workdir).join("vault.json");
    if let Ok(raw) = serde_json::to_string_pretty(entries) {
        let _ = fs::write(p, raw);
    }
}

pub fn append_node_log(workdir: &Path, line: &str) {
    let p = state_dir(workdir).join("node.log");
    let mut existing = fs::read_to_string(&p).unwrap_or_default();
    existing.push_str(line);
    if !line.ends_with('\n') {
        existing.push('\n');
    }
    if existing.len() > 64_000 {
        let cut = existing.len() - 48_000;
        existing = existing[cut..].to_string();
    }
    let _ = fs::write(p, existing);
}

pub fn read_node_logs(workdir: &Path) -> String {
    fs::read_to_string(state_dir(workdir).join("node.log")).unwrap_or_default()
}

pub fn save_client_logs(workdir: &Path, logs: &str) {
    let p = state_dir(workdir).join("client.log");
    let trimmed: String = if logs.len() > 64_000 {
        logs[logs.len() - 64_000..].to_string()
    } else {
        logs.to_string()
    };
    let _ = fs::write(p, trimmed);
}

pub fn read_client_logs(workdir: &Path) -> String {
    fs::read_to_string(state_dir(workdir).join("client.log")).unwrap_or_default()
}
