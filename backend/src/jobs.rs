//! A worker owns one process tree and its output, independently of the client and the Host listener.

use crate::{
    auth::now_secs,
    config::Mode,
    exec, fsutil,
    kill_tree::TreeGuard,
    rpc::{Res, RpcError},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{File, OpenOptions, TryLockError},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

const OUTPUT_LIMIT: u64 = 8 * 1024 * 1024;
pub(crate) const OUTPUT_PAGE: usize = 64 * 1024;

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    Starting,
    Running,
    CancelRequested,
    Succeeded,
    Failed,
    Cancelled,
    Interrupted,
    Recovered,
}

impl Phase {
    pub fn active(self) -> bool {
        matches!(self, Self::Starting | Self::Running | Self::CancelRequested)
    }
    pub fn blocks_workspace(self) -> bool {
        self.active() || self == Self::Interrupted
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Status {
    pub phase: Phase,
    started_at: Option<u64>,
    finished_at: Option<u64>,
    exit_code: Option<i32>,
    error: Option<String>,
    output_truncated: bool,
    /// บัญชีที่คำสั่งรันจริง (เจ้าของเครื่อง หรือบัญชี service เมื่อไม่มีใครล็อกอิน)
    #[serde(default)]
    run_as: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Spec {
    pub command: String,
    pub shell: Option<String>,
    pub workspace: PathBuf,
    pub service: bool,
    pub ports: Vec<u16>,
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Res<T> {
    Ok(serde_json::from_slice(&std::fs::read(path)?)?)
}

fn save(dir: &Path, state: &Status) -> Res<()> {
    fsutil::write_json(&dir.join("state.json"), state)?;
    Ok(())
}

pub(crate) fn prepare(dir: &Path, spec: &Spec, owner_account: bool) -> Res<()> {
    exec::shell_invocation(spec.shell.as_deref(), &spec.command)?;
    if spec.command.is_empty() || spec.command.len() > 24_000 || spec.command.contains('\0') {
        return Err(RpcError::invalid("The command must be 1–24000 bytes"));
    }
    std::fs::create_dir(dir)?;
    let state = Status {
        phase: Phase::Starting,
        started_at: None,
        finished_at: None,
        exit_code: None,
        error: None,
        output_truncated: false,
        run_as: None,
    };
    // The worker discards the command after loading it. A worker under the owner's account must be able to read and
    // delete the file, so there the ACL of the jobs folder is the boundary (Workflow::share_with).
    let request = dir.join("request.json");
    if owner_account {
        fsutil::write_json(&request, spec)?;
    } else {
        crate::platform::write_private(&request, &serde_json::to_vec(spec)?)?;
    }
    save(dir, &state)
}

pub(crate) fn spawn_worker(dir: &Path, binary: &Path) -> Res<()> {
    let mut command = std::process::Command::new(binary);
    command
        .arg("--job-worker")
        .arg(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0000_0008 | 0x0000_0200); // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    match command.spawn() {
        Ok(mut worker) => {
            // Reap the worker on Unix while this Host remains running. The OS adopts it after a restart.
            std::thread::spawn(move || {
                let _ = worker.wait();
            });
            Ok(())
        }
        Err(error) => fail_start(dir, &error.to_string()),
    }
}

/// บันทึกว่างานเริ่มไม่ได้ — worker ที่มาช้ากว่านี้จะเห็นว่าไม่ใช่ Starting แล้วเลิกเอง
pub(crate) fn fail_start(dir: &Path, reason: &str) -> Res<()> {
    let worker = lock(dir)?;
    if worker.try_lock().is_err() {
        return Ok(()); // worker เริ่มแล้ว
    }
    let mut state: Status = read(&dir.join("state.json"))?;
    if state.phase != Phase::Starting {
        return Ok(());
    }
    let _ = std::fs::remove_file(dir.join("request.json"));
    state.phase = Phase::Failed;
    state.error = Some(reason.into());
    state.finished_at = Some(now_secs());
    save(dir, &state)
}

fn lock(dir: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("worker.lock"))
}

pub(crate) fn status(dir: &Path) -> Res<Status> {
    let mut state: Status = read(&dir.join("state.json"))?;
    if state.phase == Phase::Running {
        match lock(dir)?.try_lock() {
            Ok(()) => {
                // The worker might have completed between the first read and acquiring its lock.
                state = read(&dir.join("state.json"))?;
                if state.phase == Phase::Running {
                    state.phase = Phase::Interrupted;
                }
            }
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
    }
    if state.phase.active() && dir.join("cancel").exists() {
        state.phase = Phase::CancelRequested;
    }
    Ok(state)
}

pub(crate) fn cancel(dir: &Path) -> Res<Status> {
    let state = status(dir)?;
    if state.phase.active() {
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("cancel"))?;
        let worker = lock(dir)?;
        if worker.try_lock().is_ok() {
            let mut stored: Status = read(&dir.join("state.json"))?;
            if stored.phase == Phase::Starting {
                let _ = std::fs::remove_file(dir.join("request.json"));
                stored.phase = Phase::Cancelled;
                stored.finished_at = Some(now_secs());
                save(dir, &stored)?;
            }
        }
    }
    status(dir)
}

pub(crate) fn output(dir: &Path, stream: &str, offset: u64) -> Res<Value> {
    let name = match stream {
        "stdout" => "stdout.log",
        "stderr" => "stderr.log",
        _ => return Err(RpcError::invalid("stream must be stdout or stderr")),
    };
    let mut bytes = vec![];
    match File::open(dir.join(name)) {
        Ok(mut file) => {
            file.seek(SeekFrom::Start(offset))?;
            file.take(OUTPUT_PAGE as u64).read_to_end(&mut bytes)?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    use base64::{Engine, engine::general_purpose::STANDARD};
    Ok(
        json!({"data_b64": STANDARD.encode(&bytes), "next_offset": offset.saturating_add(bytes.len() as u64), "bytes": bytes.len()}),
    )
}

pub(crate) fn reconcile(dir: &Path) -> Res<Status> {
    let worker = lock(dir)?;
    worker
        .try_lock()
        .map_err(|_| RpcError::invalid("The worker is still running"))?;
    let mut state: Status = read(&dir.join("state.json"))?;
    if state.phase != Phase::Running {
        return Err(RpcError::invalid("The job does not need recovery"));
    }
    state.phase = Phase::Recovered;
    state.finished_at = Some(now_secs());
    save(dir, &state)?;
    Ok(state)
}

async fn pipe(mut input: impl AsyncRead + Unpin, mut file: tokio::fs::File) -> std::io::Result<bool> {
    let mut left = OUTPUT_LIMIT;
    let mut truncated = false;
    let mut chunk = [0; 16384];
    loop {
        let n = input.read(&mut chunk).await?;
        if n == 0 {
            return Ok(truncated);
        }
        let kept = n.min(left as usize);
        truncated |= n > kept;
        if kept > 0 {
            file.write_all(&chunk[..kept]).await?;
            file.flush().await?;
            left -= kept as u64;
        }
    }
}

async fn finish_pipe(mut reader: tokio::task::JoinHandle<std::io::Result<bool>>) -> bool {
    match tokio::time::timeout(Duration::from_secs(2), &mut reader).await {
        Ok(Ok(Ok(truncated))) => truncated,
        _ => {
            reader.abort();
            true
        }
    }
}

async fn execute(dir: &Path, spec: Spec, state: &mut Status) -> Res<()> {
    let mode = if spec.service { Mode::Service } else { Mode::Console };
    let (program, args) = exec::shell_invocation(spec.shell.as_deref(), &spec.command)?;
    let out = tokio::fs::File::create(dir.join("stdout.log")).await?;
    let err = tokio::fs::File::create(dir.join("stderr.log")).await?;
    let temp = dir.join("tmp");
    tokio::fs::create_dir_all(&temp).await?;
    let ports = spec.ports.iter().map(u16::to_string).collect::<Vec<_>>().join(",");
    let mut child = exec::shell_command(&program, args, mode)
        .current_dir(spec.workspace)
        .env("TEMP", &temp)
        .env("TMP", &temp)
        .env("TMPDIR", &temp)
        .env("SYNAPTA_JOB_PORTS", ports)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let process_tree = TreeGuard::attach(&child);
    let stdout = tokio::spawn(pipe(child.stdout.take().expect("piped stdout"), out));
    let stderr = tokio::spawn(pipe(child.stderr.take().expect("piped stderr"), err));
    let stop = dir.join("cancel");
    let poll_stop = async {
        while !stop.exists() {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    };
    let outcome = tokio::select! { biased;
        status = child.wait() => Some(status),
        _ = poll_stop => None,
    };
    drop(process_tree);
    match outcome {
        Some(status) => {
            let status = status?;
            state.exit_code = status.code();
            state.phase = if status.success() {
                Phase::Succeeded
            } else {
                Phase::Failed
            };
        }
        None => {
            if child.try_wait()?.is_none() {
                child.kill().await?;
            }
            state.phase = Phase::Cancelled;
        }
    }
    let (out, err) = tokio::join!(finish_pipe(stdout), finish_pipe(stderr));
    state.output_truncated = out || err;
    Ok(())
}

/// Internal entry point shared by the installed agent and regular console binary.
pub async fn worker(dir: &Path) -> anyhow::Result<()> {
    let worker = lock(dir)?;
    worker.lock()?;
    let error = |e: RpcError| anyhow::anyhow!(e.message);
    let mut state: Status = read(&dir.join("state.json")).map_err(error)?;
    if state.phase != Phase::Starting {
        return Ok(());
    }
    let request = dir.join("request.json");
    if dir.join("cancel").exists() {
        state.phase = Phase::Cancelled;
        let _ = std::fs::remove_file(request);
    } else {
        let result: Res<()> = async {
            let spec = read(&request)?;
            std::fs::remove_file(request)?;
            state.phase = Phase::Running;
            state.started_at = Some(now_secs());
            state.run_as = crate::platform::account();
            save(dir, &state)?;
            execute(dir, spec, &mut state).await
        }
        .await;
        if let Err(error) = result {
            state.phase = Phase::Failed;
            state.error = Some(error.message);
        }
    }
    state.finished_at = Some(now_secs());
    save(dir, &state).map_err(error)
}
