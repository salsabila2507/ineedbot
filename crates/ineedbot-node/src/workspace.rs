use base64::{engine::general_purpose::STANDARD as B64, Engine};
use ineedbot_core::{AttachmentPayload, PortInfo, WorkspaceEntry};
use std::{
    fs,
    io::Cursor,
    path::{Component, Path, PathBuf},
    process::Stdio,
};
use tokio::process::Command;

pub fn workspace_dir() -> PathBuf {
    std::env::var("INEEDBOT_WORKDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

pub fn agent_workdir(base: &Path, agent_id: Option<&str>) -> PathBuf {
    let Some(raw) = agent_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return base.to_path_buf();
    };
    let safe: String = raw
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    let dir = base.join("workspaces").join(safe);
    let _ = fs::create_dir_all(&dir);
    dir
}

pub async fn exec_shell(workdir: &Path, cmd: &str) -> (String, String, i32) {
    let mut command = if cfg!(target_os = "windows") {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(cmd);
        c
    } else {
        let mut c = Command::new("bash");
        c.arg("-lc").arg(cmd);
        c
    };

    command
        .current_dir(workdir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    match command.output().await {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
            let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
            let code = out.status.code().unwrap_or(-1);
            (stdout, stderr, code)
        }
        Err(e) => (String::new(), format!("Gagal menjalankan command: {e}"), -1),
    }
}

pub async fn list_listening_ports() -> Vec<PortInfo> {
    if cfg!(target_os = "windows") {
        return vec![];
    }

    let (stdout, _, _) = exec_shell(
        Path::new("."),
        "ss -tlnp 2>/dev/null | tail -n +2 | awk '{print $4, $6}'",
    )
    .await;

    let mut ports = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for line in stdout.lines() {
        let mut parts = line.split_whitespace();
        let Some(addr) = parts.next() else { continue };
        let proc_info = parts.next().unwrap_or("service");
        let Some(port_str) = addr.rsplit(':').next() else { continue };
        let Ok(port) = port_str.parse::<u16>() else { continue };
        if port == 22 || !seen.insert(port) {
            continue;
        }
        let process = proc_info
            .split('"')
            .nth(1)
            .unwrap_or("server")
            .to_string();
        ports.push(PortInfo {
            port,
            process,
            preview_path: format!("/proxy/{port}/"),
        });
    }
    ports.sort_by_key(|p| p.port);
    ports
}

fn resolve_safe_subpath(workdir: &Path, subpath: &str) -> Result<PathBuf, String> {
    let rel = Path::new(subpath.trim_start_matches(['/', '\\']));
    if rel
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
    {
        return Err("Path di luar workspace tidak diizinkan".to_string());
    }
    Ok(workdir.join(rel))
}

pub fn list_workspace_files(workdir: &Path, subpath: &str) -> Vec<WorkspaceEntry> {
    let Ok(dir) = resolve_safe_subpath(workdir, subpath) else {
        return vec![];
    };
    let Ok(rd) = fs::read_dir(&dir) else {
        return vec![];
    };
    let mut entries = Vec::new();
    for item in rd.flatten().take(200) {
        let name = item.file_name().to_string_lossy().into_owned();
        if name == "target" || name == "node_modules" || name == ".git" {
            continue;
        }
        let meta = item.metadata().ok();
        let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let rel_path = if subpath.trim().is_empty() {
            name.clone()
        } else {
            format!("{}/{}", subpath.trim_matches('/'), name)
        };
        entries.push(WorkspaceEntry {
            name,
            path: rel_path,
            is_dir,
            size,
        });
    }
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
    entries
}

pub fn read_workspace_file(workdir: &Path, rel_path: &str) -> Result<String, String> {
    let path = resolve_safe_subpath(workdir, rel_path)?;
    let bytes = fs::read(&path).map_err(|e| format!("Gagal membaca file: {e}"))?;
    let limit = bytes.len().min(64 * 1024);
    Ok(String::from_utf8_lossy(&bytes[..limit]).into_owned())
}

pub fn save_attachments(workdir: &Path, attachments: &[AttachmentPayload]) -> Vec<String> {
    if attachments.is_empty() {
        return vec![];
    }
    let upload_root = workdir.join(".ineedbot_uploads");
    let _ = fs::create_dir_all(&upload_root);

    let mut saved_notes = Vec::new();
    for att in attachments {
        let safe_name = Path::new(&att.name)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("attachment.bin");
        let Ok(bytes) = B64.decode(att.data_base64.trim()) else {
            continue;
        };

        let dest = upload_root.join(safe_name);
        if fs::write(&dest, &bytes).is_err() {
            continue;
        }

        let is_zip = safe_name.to_ascii_lowercase().ends_with(".zip")
            || att.mime.contains("zip");
        if is_zip {
            let extract_dir = upload_root.join(safe_name.trim_end_matches(".zip"));
            if let Ok(extracted) = extract_zip_safe(&bytes, &extract_dir) {
                saved_notes.push(format!(
                    "ZIP `{safe_name}` diekstrak ke `{}` ({} file)",
                    extract_dir.display(),
                    extracted
                ));
                continue;
            }
        }
        saved_notes.push(format!("File `{safe_name}` disimpan di `{}`", dest.display()));
    }
    saved_notes
}

fn extract_zip_safe(bytes: &[u8], dest_dir: &Path) -> Result<usize, String> {
    fs::create_dir_all(dest_dir).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| e.to_string())?;
    let mut count = 0usize;
    for i in 0..archive.len() {
        let mut file = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(rel) = file.enclosed_name() else {
            continue;
        };
        if rel
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
        {
            continue;
        }
        let out_path = dest_dir.join(rel);
        if file.is_dir() {
            let _ = fs::create_dir_all(&out_path);
        } else {
            if let Some(parent) = out_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Ok(mut out) = fs::File::create(&out_path) {
                if std::io::copy(&mut file, &mut out).is_ok() {
                    count += 1;
                }
            }
        }
    }
    Ok(count)
}

pub fn read_agent_md(workdir: &Path) -> String {
    for name in ["AGENT.md", "AGENTS.md"] {
        let p = workdir.join(name);
        if let Ok(text) = fs::read_to_string(p) {
            return text;
        }
    }
    String::new()
}

pub fn write_agent_md(workdir: &Path, content: &str) -> Result<(), String> {
    fs::write(workdir.join("AGENT.md"), content).map_err(|e| e.to_string())
}

pub fn read_memory_md(workdir: &Path) -> String {
    fs::read_to_string(workdir.join("MEMORY.md")).unwrap_or_default()
}

pub fn write_memory_md(workdir: &Path, content: &str) -> Result<(), String> {
    fs::write(workdir.join("MEMORY.md"), content).map_err(|e| e.to_string())
}
