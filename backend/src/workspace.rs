//! ขั้นตอนของกระดานงานที่แตะไฟล์และโปรเซสบนเครื่อง: เปิดพื้นที่งาน, เริ่ม worker, ลบพื้นที่งาน
//!
//! กับดัก: ขั้นตอนพวกนี้ต้องรันด้วยบัญชีเดียวกับ exec (run_as.rs เลือกให้) ถ้ารันด้วยบัญชี service
//! git จะปฏิเสธ repo ของเจ้าของ ("dubious ownership") และคำสั่งจะไม่เห็นเครื่องมือในโปรไฟล์ของเจ้าของ

use crate::{
    config::Mode,
    file_access::display_path,
    jobs,
    rpc::{NOT_AVAILABLE, Res, RpcError},
};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub(crate) enum Step {
    /// โฟลเดอร์ใหม่ของงาน หรือ Git worktree เมื่อกระดานผูกกับ repo
    Create { path: PathBuf, source: Option<PathBuf> },
    /// worker ที่ถือคำสั่งของงานในโฟลเดอร์ `dir`
    StartWorker { dir: PathBuf },
    /// ลบพื้นที่งานทั้งหมดของกระดาน
    Remove { root: PathBuf, source: Option<PathBuf> },
}

pub(crate) fn perform(step: Step, mode: Mode, binary: &Path) -> Res<()> {
    match step {
        Step::Create { path, source: None } => Ok(std::fs::create_dir(path)?),
        Step::Create {
            path,
            source: Some(source),
        } => git(
            &source,
            mode,
            &["worktree", "add", "--detach", "--", &display_path(&path), "HEAD"],
        ),
        Step::StartWorker { dir } => jobs::spawn_worker(&dir, binary),
        Step::Remove { root, source } => {
            remove_tree(&root)?;
            // โฟลเดอร์หายไปแล้ว เหลือแค่ให้ repo ลืม worktree เหล่านั้น — repo ถูกย้าย/ลบไปแล้วก็ไม่เป็นไร
            if let Some(source) = source
                && let Err(error) = git(&source, mode, &["worktree", "prune"])
            {
                tracing::warn!("git worktree prune: {}", error.message);
            }
            Ok(())
        }
    }
}

fn git(repo: &Path, mode: Mode, args: &[&str]) -> Res<()> {
    let mut command = Command::new("git");
    command.arg("-C").arg(display_path(repo)).args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        if let Some(path) = crate::platform::win::terminal_path(mode) {
            command.env("Path", path);
        }
    }
    #[cfg(not(windows))]
    let _ = mode;
    let output = command
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| RpcError::new(NOT_AVAILABLE, format!("Could not run git on this computer: {error}")))?;
    if output.status.success() {
        return Ok(());
    }
    let reason: String = String::from_utf8_lossy(&output.stderr)
        .trim()
        .chars()
        .take(400)
        .collect();
    Err(RpcError::new(
        NOT_AVAILABLE,
        format!("git {} failed: {reason}", args[0]),
    ))
}

/// ลบทั้งโฟลเดอร์ ไม่มีอยู่แล้ว = สำเร็จ
pub(crate) fn remove_tree(path: &Path) -> std::io::Result<()> {
    let removed = match std::fs::remove_dir_all(path) {
        // Windows Server 2016 ลบไฟล์ read-only ไม่ได้ (ไฟล์ใน .git/objects เป็นแบบนี้ทุกไฟล์)
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            clear_read_only(path)?;
            std::fs::remove_dir_all(path)
        }
        other => other,
    };
    match removed {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

fn clear_read_only(path: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let meta = entry.metadata()?; // ไม่ตามลิงก์: ห้ามแตะไฟล์นอกโฟลเดอร์นี้
        if meta.is_dir() {
            clear_read_only(&entry.path())?;
        } else if meta.is_file() && meta.permissions().readonly() {
            let mut permissions = meta.permissions();
            #[allow(clippy::permissions_set_readonly_false)] // ไฟล์กำลังจะถูกลบ
            permissions.set_readonly(false);
            std::fs::set_permissions(entry.path(), permissions)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remove_tree_deletes_read_only_files_and_accepts_a_missing_folder() {
        let root = std::env::temp_dir().join(format!("synapta-workspace-{}", crate::hex::random_id(8)));
        let file = root.join("objects/pack");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "data").unwrap();
        let mut permissions = std::fs::metadata(&file).unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&file, permissions).unwrap();
        clear_read_only(&root).unwrap();
        assert!(!std::fs::metadata(&file).unwrap().permissions().readonly());
        remove_tree(&root).unwrap();
        assert!(!root.exists());
        remove_tree(&root).unwrap();
    }
}
