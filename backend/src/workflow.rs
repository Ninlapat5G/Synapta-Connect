//! Durable task ownership, handoff and managed jobs on a single Connect Host.

use crate::{
    auth::now_secs,
    config::Mode,
    file_access::display_path,
    fsutil,
    hex::random_id,
    jobs,
    rpc::{BUSY, CONFLICT, NOT_AVAILABLE, Res, RpcError, parse, to_value},
    workspace::{Step, remove_tree},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Seek, SeekFrom},
    path::{Component, Path, PathBuf},
    sync::Mutex,
};

const MAX_BOARDS: usize = 16;
const MAX_TASKS: usize = 128;
const MAX_MEMBERS: usize = 32;
const MAX_JOBS: usize = 256;
const MAX_ACTIVE: usize = 8;
const MAX_EVENTS: usize = 256;
/// จำนวนเหตุการณ์ล่าสุดที่ส่งให้ agent / panel (โน้ตยาวได้ถึง 8 KB ต่อเหตุการณ์)
const AGENT_EVENTS: usize = 30;
const PANEL_EVENTS: usize = 12;
const MAX_ARTIFACT: u64 = 16 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Member {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub controller: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Stage {
    Ready,
    Running,
    Handoff,
    Review,
    Done,
}

#[derive(Clone, Serialize, Deserialize)]
struct Task {
    id: String,
    title: String,
    description: String,
    dependencies: Vec<String>,
    revision: u64,
    stage: Stage,
    assignee: Option<String>,
    handoff_to: Option<String>,
    note: String,
    jobs: Vec<String>,
    artifacts: Vec<Artifact>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Artifact {
    id: String,
    name: String,
    bytes: u64,
    published_by: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct Event {
    at: u64,
    actor: String,
    kind: String,
    task: String,
    note: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct Board {
    id: String,
    title: String,
    source: Option<PathBuf>,
    lead: String,
    invite: String,
    members: BTreeMap<String, Member>,
    tasks: BTreeMap<String, Task>,
    events: Vec<Event>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Job {
    id: String,
    board: String,
    task: String,
    actor: String,
    controller: String,
    request_id: String,
    #[serde(default)]
    request_fingerprint: String,
    created_at: u64,
    #[serde(default)]
    ports: Vec<u16>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct State {
    boards: BTreeMap<String, Board>,
    jobs: BTreeMap<String, Job>,
}

pub(crate) struct Workflow {
    root: PathBuf,
    state: Mutex<State>,
}

/// สิ่งที่กระดานต้องใช้จากเครื่องนี้ในคำขอหนึ่งครั้ง
pub(crate) struct Host<'a> {
    pub mode: Mode,
    /// คำสั่งของคำขอนี้รันด้วยบัญชีเจ้าของผ่าน helper
    pub owner_account: bool,
    pub perform: &'a dyn Fn(Step) -> Res<()>,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(crate) enum OwnerAction {
    Create {
        title: String,
        source: Option<String>,
    },
    CancelJob {
        job_id: String,
    },
    RecoverJob {
        job_id: String,
    },
    ReviewTask {
        board_id: String,
        task_id: String,
        revision: u64,
        accepted: bool,
    },
    ResetTask {
        board_id: String,
        task_id: String,
        revision: u64,
    },
    RotateInvite {
        board_id: String,
    },
    DeleteBoard {
        board_id: String,
    },
}

#[derive(Deserialize)]
#[serde(default)]
#[derive(Default)]
struct Fields {
    board_id: String,
    task_id: String,
    job_id: String,
    artifact_id: String,
    title: String,
    description: String,
    dependencies: Vec<String>,
    revision: u64,
    note: String,
    target: String,
    invite: String,
    command: String,
    shell: Option<String>,
    request_id: String,
    stream: String,
    offset: u64,
    path: String,
    ports: Vec<u16>,
}

fn reject(message: &str) -> RpcError {
    RpcError::new(CONFLICT, message)
}

fn required(value: &str, max: usize, label: &str) -> Res<String> {
    let value = value.trim();
    if value.is_empty() || value.len() > max {
        return Err(RpcError::invalid(format!("{label} must contain 1–{max} bytes")));
    }
    Ok(value.into())
}

impl Workflow {
    pub fn load(data_dir: &Path) -> std::io::Result<Self> {
        // ไม่ใช้รูป \\?\ ที่ canonicalize คืนมา: cmd และเครื่องมือหลายตัวใช้เป็นโฟลเดอร์ทำงานหรือ TEMP ไม่ได้
        let root = PathBuf::from(display_path(&fs::canonicalize(data_dir)?)).join("workflow");
        let state = match fs::read(root.join("state.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(std::io::Error::other)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => State::default(),
            Err(error) => return Err(error),
        };
        Ok(Self {
            root,
            state: Mutex::new(state),
        })
    }

    /// service กับ helper ของเจ้าของใช้พื้นที่งานและผลลัพธ์ร่วมกัน — โฟลเดอร์ข้อมูลปกติเจ้าของเข้าไม่ได้
    #[cfg(windows)]
    pub fn share_with(&self, owner: &str) -> std::io::Result<()> {
        for name in ["jobs", "workspaces"] {
            let dir = self.root.join(name);
            fs::create_dir_all(&dir)?;
            if !crate::platform::win::share_directory(&dir, owner) {
                tracing::warn!("ให้ {owner} ใช้ {} ไม่สำเร็จ — งานบนกระดานอาจเริ่มไม่ได้", dir.display());
            }
        }
        Ok(())
    }

    fn write(&self, saved: &mut State, state: State) -> Res<()> {
        fs::create_dir_all(&self.root)?;
        fsutil::write_json(&self.root.join("state.json"), &state)?;
        *saved = state;
        Ok(())
    }

    fn job_dir(&self, id: &str) -> PathBuf {
        self.root.join("jobs").join(id)
    }

    fn task_dir(&self, board: &str, task: &str) -> PathBuf {
        self.root.join("workspaces").join(board).join(task)
    }

    fn job_view(&self, job: &Job) -> Value {
        match jobs::status(&self.job_dir(&job.id)) {
            Ok(status) => json!({"id": job.id, "board_id": job.board, "task_id": job.task, "actor": job.actor,
                "created_at": job.created_at, "ports":job.ports, "status": status}),
            Err(_) => json!({"id": job.id, "board_id": job.board, "task_id": job.task, "actor": job.actor,
                "created_at": job.created_at, "ports":job.ports, "status": {"phase":"needs_recovery"}}),
        }
    }

    fn active(&self, job_id: &str) -> bool {
        jobs::status(&self.job_dir(job_id)).map_or(true, |status| status.phase.blocks_workspace())
    }

    fn idle(&self, task: &Task) -> Res<()> {
        if task.jobs.iter().any(|id| self.active(id)) {
            return Err(RpcError::new(
                BUSY,
                "Wait for the managed job to finish, or cancel it before handing off the task",
            ));
        }
        Ok(())
    }

    /// งานที่จบแล้วและเก่าที่สุด — ลบเพื่อเปิดที่ให้งานใหม่เมื่อเต็ม
    fn oldest_finished(&self, state: &State) -> Option<String> {
        state
            .jobs
            .values()
            .filter(|job| !self.active(&job.id))
            .min_by_key(|job| job.created_at)
            .map(|job| job.id.clone())
    }

    fn board_view(&self, saved: &State, board: &Board, owner: bool, leader: bool) -> Value {
        let shown = if owner { PANEL_EVENTS } else { AGENT_EVENTS };
        let events = &board.events[board.events.len().saturating_sub(shown)..];
        json!({"id":board.id, "title":board.title, "source": board.source.as_deref().filter(|_| owner).map(display_path),
            "invite": (owner || leader).then_some(&board.invite), "lead":board.lead,
            "members":board.members.values().map(|member| json!({"id":member.id,"label":member.label})).collect::<Vec<_>>(),
            "tasks":board.tasks.values().collect::<Vec<_>>(), "events": events,
            "jobs":saved.jobs.values().filter(|job| job.board == board.id).map(|job| self.job_view(job)).collect::<Vec<_>>()})
    }

    pub fn panel(&self) -> Value {
        let state = self.state.lock().unwrap();
        json!({"boards": state.boards.values().map(|board| self.board_view(&state, board, true, true)).collect::<Vec<_>>()})
    }

    fn create(state: &mut State, title: &str, source: Option<PathBuf>, member: Option<&Member>) -> Res<String> {
        if state.boards.len() >= MAX_BOARDS {
            return Err(RpcError::new(
                BUSY,
                "Board limit reached. The owner can delete a finished board in the Connect panel",
            ));
        }
        let title = required(title, 160, "title")?;
        let id = random_id(12);
        let mut members = BTreeMap::new();
        if let Some(member) = member {
            members.insert(member.id.clone(), member.clone());
        }
        state.boards.insert(
            id.clone(),
            Board {
                id: id.clone(),
                title,
                source,
                lead: member.map_or_else(String::new, |member| member.id.clone()),
                invite: random_id(24),
                members,
                tasks: BTreeMap::new(),
                events: vec![],
            },
        );
        Ok(id)
    }

    pub fn owner(&self, action: OwnerAction, perform: &dyn Fn(Step) -> Res<()>) -> Res<Value> {
        let mut saved = self.state.lock().unwrap();
        let mut state = saved.clone();
        let value = match action {
            OwnerAction::Create { title, source } => {
                let source = source
                    .filter(|path| !path.trim().is_empty())
                    .map(|path| -> Res<PathBuf> {
                        let path = PathBuf::from(path);
                        if !path.is_absolute() {
                            return Err(RpcError::invalid("Use an absolute Git repository path"));
                        }
                        let path = fs::canonicalize(path)?;
                        if !path.is_dir() || !path.join(".git").exists() {
                            return Err(RpcError::invalid("Choose the root of a Git worktree"));
                        }
                        Ok(path)
                    })
                    .transpose()?;
                let id = Self::create(&mut state, &title, source, None)?;
                self.board_view(&state, &state.boards[&id], true, true)
            }
            OwnerAction::CancelJob { job_id } => {
                let job = state.jobs.get(&job_id).ok_or_else(|| reject("Unknown job"))?;
                return to_value(jobs::cancel(&self.job_dir(&job.id))?);
            }
            OwnerAction::RecoverJob { job_id } => {
                let job = state.jobs.get(&job_id).ok_or_else(|| reject("Unknown job"))?;
                return to_value(jobs::reconcile(&self.job_dir(&job.id))?);
            }
            OwnerAction::ReviewTask {
                board_id,
                task_id,
                revision,
                accepted,
            } => {
                let board = state.boards.get_mut(&board_id).ok_or_else(|| reject("Unknown board"))?;
                let task = get_task(board, &task_id, revision)?;
                if task.stage != Stage::Review {
                    return Err(reject("This task is not waiting for review"));
                }
                task.stage = if accepted { Stage::Done } else { Stage::Running };
                task.revision += 1;
                let value = to_value(&*task)?;
                event(
                    board,
                    "owner",
                    if accepted { "task.approve" } else { "task.return" },
                    &task_id,
                    "",
                );
                value
            }
            OwnerAction::ResetTask {
                board_id,
                task_id,
                revision,
            } => {
                let board = state.boards.get_mut(&board_id).ok_or_else(|| reject("Unknown board"))?;
                let task = get_task(board, &task_id, revision)?;
                if task.stage == Stage::Done {
                    return Err(reject("Completed tasks are kept for dependent work"));
                }
                self.idle(task)?;
                task.stage = Stage::Ready;
                task.assignee = None;
                task.handoff_to = None;
                task.revision += 1;
                let value = to_value(&*task)?;
                event(board, "owner", "task.reset", &task_id, "");
                value
            }
            OwnerAction::RotateInvite { board_id } => {
                let board = state.boards.get_mut(&board_id).ok_or_else(|| reject("Unknown board"))?;
                board.invite = random_id(24);
                json!({"invite":board.invite})
            }
            OwnerAction::DeleteBoard { board_id } => {
                let board = state.boards.remove(&board_id).ok_or_else(|| reject("Unknown board"))?;
                let jobs: Vec<String> = board.tasks.values().flat_map(|task| task.jobs.clone()).collect();
                let running =
                    |id: &String| jobs::status(&self.job_dir(id)).is_ok_and(|status| status.phase.blocks_workspace());
                if jobs.iter().any(running) {
                    return Err(RpcError::new(BUSY, "Stop the jobs on this board before deleting it"));
                }
                // ลบพื้นที่งานก่อนบันทึก: ถ้าลบไม่ได้ กระดานยังอยู่ให้ลองใหม่
                perform(Step::Remove {
                    root: self.root.join("workspaces").join(&board_id),
                    source: board.source,
                })?;
                state.jobs.retain(|_, job| job.board != board_id);
                self.write(&mut saved, state)?;
                for id in &jobs {
                    discard(&self.job_dir(id));
                }
                discard(&self.root.join("artifacts").join(&board_id));
                return Ok(json!({"deleted": board_id}));
            }
        };
        self.write(&mut saved, state)?;
        Ok(value)
    }

    pub fn revoke(&self, controller: &str) {
        let state = self.state.lock().unwrap();
        for job in state.jobs.values().filter(|job| job.controller == controller) {
            if let Err(error) = jobs::cancel(&self.job_dir(&job.id)) {
                tracing::warn!(job = %job.id, error = %error.message, "could not cancel a job during pairing revocation");
            }
        }
    }

    pub fn rpc(
        &self,
        actor: &Member,
        method: &str,
        params: Value,
        host: &Host,
        active_controller: impl FnOnce() -> bool,
    ) -> Res<Value> {
        if host.mode == Mode::Portable {
            return Err(RpcError::new(NOT_AVAILABLE, "Workflows require the installed Host"));
        }
        let fields: Fields = parse(params)?;
        let mut saved = self.state.lock().unwrap();
        if !active_controller() {
            return Err(RpcError::new(NOT_AVAILABLE, "Controller access was revoked"));
        }
        match method {
            "board.list" => {
                return Ok(json!({"member":actor.id, "boards":saved.boards.values()
                .filter(|board| board.members.contains_key(&actor.id)).map(|board| json!({"id":board.id,"title":board.title})).collect::<Vec<_>>()}));
            }
            "board.show" => {
                let board = member_board(&saved, &fields.board_id, actor)?;
                return Ok(self.board_view(&saved, board, false, board.lead == actor.id));
            }
            "job.status" | "job.output" | "job.cancel" => {
                let job = saved.jobs.get(&fields.job_id).ok_or_else(|| reject("Unknown job"))?;
                member_board(&saved, &job.board, actor)?;
                let dir = self.job_dir(&job.id);
                return match method {
                    "job.status" => Ok(self.job_view(job)),
                    "job.output" => jobs::output(&dir, &fields.stream, fields.offset),
                    _ if job.actor == actor.id => to_value(jobs::cancel(&dir)?),
                    _ => Err(reject("Only the job owner can cancel it")),
                };
            }
            "artifact.read" => return self.read_artifact(&saved, actor, &fields),
            _ => {}
        }
        let mut state = saved.clone();
        let mut launch = None;
        let mut replaced = None;
        let value = match method {
            "board.create" => {
                let id = Self::create(&mut state, &fields.title, None, Some(actor))?;
                self.board_view(&state, &state.boards[&id], false, true)
            }
            "board.join" => {
                let board = state
                    .boards
                    .values_mut()
                    .find(|board| board.invite == fields.invite)
                    .ok_or_else(|| reject("Unknown board invitation"))?;
                if board.members.len() >= MAX_MEMBERS && !board.members.contains_key(&actor.id) {
                    return Err(RpcError::new(BUSY, "Board member limit reached"));
                }
                board.members.insert(actor.id.clone(), actor.clone());
                if board.lead.is_empty() {
                    board.lead = actor.id.clone();
                }
                json!({"id":board.id,"member":actor.id})
            }
            "job.start" => {
                let board = member_board(&state, &fields.board_id, actor)?;
                let request_id = required(&fields.request_id, 96, "request_id")?;
                let request_fingerprint = crate::hex::to_hex(&Sha256::digest(serde_json::to_vec(&(
                    &fields.command,
                    &fields.shell,
                    &fields.ports,
                ))?));
                if let Some(job) = state.jobs.values().find(|job| {
                    job.board == board.id
                        && job.task == fields.task_id
                        && job.actor == actor.id
                        && job.request_id == request_id
                }) {
                    if job.request_fingerprint != request_fingerprint {
                        return Err(reject("This request_id already belongs to a different job command"));
                    }
                    let mut response = self.job_view(job);
                    response["revision"] = json!(board.tasks[&job.task].revision);
                    return Ok(response);
                }
                if state.jobs.values().filter(|job| self.active(&job.id)).count() >= MAX_ACTIVE {
                    return Err(RpcError::new(
                        BUSY,
                        format!("{MAX_ACTIVE} jobs are already running on this Host"),
                    ));
                }
                let task = board.tasks.get(&fields.task_id).ok_or_else(|| reject("Unknown task"))?;
                edit(task, fields.revision, actor)?;
                self.idle(task)?;
                if fields.ports.len() > 8
                    || fields
                        .ports
                        .iter()
                        .enumerate()
                        .any(|(index, port)| *port == 0 || fields.ports[..index].contains(port))
                {
                    return Err(RpcError::invalid(
                        "Specify up to eight distinct TCP ports between 1 and 65535",
                    ));
                }
                for port in &fields.ports {
                    let reserved = state
                        .jobs
                        .values()
                        .any(|job| job.ports.contains(port) && self.active(&job.id));
                    if reserved || std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, *port)).is_err() {
                        return Err(RpcError::new(BUSY, format!("TCP port {port} is occupied")));
                    }
                }
                let workspace = self.prepare_workspace(board, task, host)?;
                let id = random_id(12);
                fs::create_dir_all(self.root.join("jobs"))?;
                let dir = self.job_dir(&id);
                jobs::prepare(
                    &dir,
                    &jobs::Spec {
                        command: fields.command,
                        shell: fields.shell,
                        workspace,
                        service: host.mode == Mode::Service && !host.owner_account,
                        ports: fields.ports.clone(),
                    },
                    host.owner_account,
                )?;
                let job = Job {
                    id: id.clone(),
                    board: board.id.clone(),
                    task: task.id.clone(),
                    actor: actor.id.clone(),
                    controller: actor.controller.clone(),
                    request_id,
                    request_fingerprint,
                    created_at: now_secs(),
                    ports: fields.ports,
                };
                let board = state.boards.get_mut(&fields.board_id).expect("authorized board");
                let task = board.tasks.get_mut(&fields.task_id).expect("authorized task");
                task.jobs.push(id.clone());
                task.revision += 1;
                let revision = task.revision;
                event(board, &actor.id, "job.start", &fields.task_id, &id);
                if state.jobs.len() >= MAX_JOBS
                    && let Some(old) = self.oldest_finished(&state)
                    && let Some(old) = state.jobs.remove(&old)
                {
                    if let Some(task) = state
                        .boards
                        .get_mut(&old.board)
                        .and_then(|board| board.tasks.get_mut(&old.task))
                    {
                        task.jobs.retain(|id| *id != old.id);
                    }
                    replaced = Some(self.job_dir(&old.id));
                }
                state.jobs.insert(id.clone(), job);
                launch = Some(dir);
                json!({"id":id,"revision":revision,"phase":"starting"})
            }
            _ => {
                member_board(&state, &fields.board_id, actor)?;
                self.task_rpc(
                    state.boards.get_mut(&fields.board_id).expect("authorized board"),
                    actor,
                    method,
                    fields,
                    host,
                )?
            }
        };
        if let Err(error) = self.write(&mut saved, state) {
            if let Some(dir) = launch {
                let _ = fs::remove_file(dir.join("request.json"));
            }
            return Err(error);
        }
        if let Some(dir) = replaced {
            discard(&dir);
        }
        if let Some(dir) = launch
            && let Err(error) = (host.perform)(Step::StartWorker { dir: dir.clone() })
        {
            jobs::fail_start(&dir, &error.message)?;
        }
        Ok(value)
    }

    fn task_rpc(&self, board: &mut Board, actor: &Member, method: &str, args: Fields, host: &Host) -> Res<Value> {
        if method == "task.create" {
            if board.tasks.len() >= MAX_TASKS {
                return Err(RpcError::new(BUSY, "Task limit reached"));
            }
            if args.dependencies.len() > 16
                || args.dependencies.iter().any(|id| !board.tasks.contains_key(id))
                || args.description.len() > 8_000
            {
                return Err(RpcError::invalid(
                    "Choose existing task dependencies and a description of at most 8000 bytes",
                ));
            }
            let id = random_id(12);
            let task = Task {
                id: id.clone(),
                title: required(&args.title, 160, "title")?,
                description: args.description,
                dependencies: args.dependencies,
                revision: 1,
                stage: Stage::Ready,
                assignee: None,
                handoff_to: None,
                note: String::new(),
                jobs: vec![],
                artifacts: vec![],
            };
            let value = to_value(&task)?;
            board.tasks.insert(id.clone(), task);
            event(board, &actor.id, method, &id, "");
            return Ok(value);
        }
        if args.note.len() > 8_000 {
            return Err(RpcError::invalid("Note exceeds 8000 bytes"));
        }
        let is_member = board.members.contains_key(&args.target) && args.target != actor.id;
        let has_dependencies = board
            .tasks
            .get(&args.task_id)
            .is_some_and(|task| task.dependencies.iter().any(|id| board.tasks[id].stage != Stage::Done));
        let work = self.task_dir(&board.id, &args.task_id);
        let board_id = board.id.clone();
        let workspace = board
            .tasks
            .get(&args.task_id)
            .filter(|task| {
                task.revision == args.revision
                    && ((method == "task.claim" && task.stage == Stage::Ready && !has_dependencies)
                        || (method == "task.accept"
                            && task.stage == Stage::Handoff
                            && task.handoff_to.as_deref() == Some(&actor.id)))
            })
            .map(|task| self.prepare_workspace(board, task, host))
            .transpose()?;
        let task = get_task(board, &args.task_id, args.revision)?;
        match method {
            "task.claim" if task.stage == Stage::Ready && !has_dependencies => {
                task.assignee = Some(actor.id.clone());
                task.stage = Stage::Running;
            }
            "task.report" => edit(task, args.revision, actor)?,
            "task.handoff" if is_member => {
                edit(task, args.revision, actor)?;
                self.idle(task)?;
                task.stage = Stage::Handoff;
                task.handoff_to = Some(args.target);
            }
            "task.accept" if task.stage == Stage::Handoff && task.handoff_to.as_deref() == Some(&actor.id) => {
                task.assignee = Some(actor.id.clone());
                task.handoff_to = None;
                task.stage = Stage::Running;
            }
            "task.withdraw" if task.stage == Stage::Handoff && task.assignee.as_deref() == Some(&actor.id) => {
                task.handoff_to = None;
                task.stage = Stage::Running;
            }
            "task.submit" => {
                edit(task, args.revision, actor)?;
                self.idle(task)?;
                task.stage = Stage::Review;
            }
            "task.approve" | "task.return"
                if task.stage == Stage::Review
                    && task.assignee.as_deref() != Some(&actor.id)
                    && task.assignee.is_some() =>
            {
                task.stage = if method == "task.approve" {
                    Stage::Done
                } else {
                    Stage::Running
                };
            }
            "artifact.publish" => {
                edit(task, args.revision, actor)?;
                self.idle(task)?;
                if task.artifacts.len() >= 16 {
                    return Err(RpcError::new(BUSY, "Task artifact limit reached"));
                }
                task.artifacts
                    .push(self.publish(&board_id, &task.id, &work, &args.path, actor)?);
            }
            _ => {
                return Err(reject(
                    "Task state, membership or dependencies do not allow this action",
                ));
            }
        }
        task.revision += 1;
        if !args.note.is_empty() {
            task.note = args.note.clone();
        }
        let mut value = to_value(&*task)?;
        if let Some(workspace) = workspace {
            value["workspace"] = json!(display_path(&workspace));
        }
        event(board, &actor.id, method, &args.task_id, &args.note);
        Ok(value)
    }

    fn prepare_workspace(&self, board: &Board, task: &Task, host: &Host) -> Res<PathBuf> {
        let workspace = self.task_dir(&board.id, &task.id);
        if workspace.is_dir() {
            return Ok(workspace);
        }
        let parent = workspace.parent().expect("workspace has parent");
        fs::create_dir_all(parent)?;
        (host.perform)(Step::Create {
            path: workspace.clone(),
            source: board.source.clone(),
        })?;
        Ok(workspace)
    }

    fn publish(&self, board: &str, task: &str, workspace: &Path, relative: &str, actor: &Member) -> Res<Artifact> {
        let relative = Path::new(relative);
        if !relative.components().all(|part| matches!(part, Component::Normal(_))) {
            return Err(RpcError::invalid(
                "Artifact path must be relative to the task workspace",
            ));
        }
        let root = fs::canonicalize(workspace)?;
        let path = fs::canonicalize(root.join(relative))?;
        if !path.starts_with(&root) || !path.is_file() {
            return Err(RpcError::invalid("Artifact must be a file inside the workspace"));
        }
        let name = required(relative.to_str().unwrap_or_default(), 512, "artifact path")?;
        let id = random_id(12);
        let mut bytes = vec![];
        fs::File::open(path)?.take(MAX_ARTIFACT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_ARTIFACT {
            return Err(RpcError::invalid("Artifact limit is 16 MiB"));
        }
        let dir = self.root.join("artifacts").join(board).join(task);
        fs::create_dir_all(&dir)?;
        fsutil::atomic_write(&dir.join(&id), &bytes)?;
        Ok(Artifact {
            id,
            name,
            bytes: bytes.len() as u64,
            published_by: actor.id.clone(),
        })
    }

    fn read_artifact(&self, state: &State, actor: &Member, args: &Fields) -> Res<Value> {
        let board = member_board(state, &args.board_id, actor)?;
        let task = board.tasks.get(&args.task_id).ok_or_else(|| reject("Unknown task"))?;
        let artifact = task
            .artifacts
            .iter()
            .find(|item| item.id == args.artifact_id)
            .ok_or_else(|| reject("Unknown artifact"))?;
        let mut file = fs::File::open(
            self.root
                .join("artifacts")
                .join(&board.id)
                .join(&task.id)
                .join(&artifact.id),
        )?;
        file.seek(SeekFrom::Start(args.offset))?;
        let mut bytes = vec![];
        file.take(jobs::OUTPUT_PAGE as u64).read_to_end(&mut bytes)?;
        use base64::{Engine, engine::general_purpose::STANDARD};
        Ok(
            json!({"name":artifact.name,"size":artifact.bytes,"data_b64":STANDARD.encode(&bytes),"next_offset":args.offset.saturating_add(bytes.len() as u64)}),
        )
    }
}

fn member_board<'a>(state: &'a State, id: &str, actor: &Member) -> Res<&'a Board> {
    state
        .boards
        .get(id)
        .filter(|board| board.members.contains_key(&actor.id))
        .ok_or_else(|| reject("Join this board before accessing it"))
}

fn get_task<'a>(board: &'a mut Board, id: &str, revision: u64) -> Res<&'a mut Task> {
    board
        .tasks
        .get_mut(id)
        .filter(|task| task.revision == revision)
        .ok_or_else(|| reject("Task changed. Call board.show before retrying"))
}

fn edit(task: &Task, revision: u64, actor: &Member) -> Res<()> {
    if task.stage == Stage::Running && task.revision == revision && task.assignee.as_deref() == Some(&actor.id) {
        return Ok(());
    }
    Err(reject("Task changed or belongs to another agent. Call board.show"))
}

/// ลบผลของงานที่ไม่มีใครอ้างถึงแล้ว — ลบไม่ได้แค่เสียพื้นที่ดิสก์
fn discard(dir: &Path) {
    if let Err(error) = remove_tree(dir) {
        tracing::warn!("ลบ {} ไม่สำเร็จ: {error}", dir.display());
    }
}

fn event(board: &mut Board, actor: &str, kind: &str, task: &str, note: &str) {
    if board.events.len() >= MAX_EVENTS {
        board.events.remove(0);
    }
    board.events.push(Event {
        at: now_secs(),
        actor: actor.into(),
        kind: kind.into(),
        task: task.into(),
        note: note.into(),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_tasks_use_distinct_worktrees_without_editing_the_source() {
        let dir = std::env::temp_dir().join(format!("synapta-workflow-git-{}", random_id(8)));
        let repo = dir.join("repo");
        fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        };
        git(&["init", "--quiet"]);
        fs::write(repo.join("sample.txt"), "original").unwrap();
        git(&["add", "sample.txt"]);
        git(&[
            "-c",
            "user.name=Connect test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--quiet",
            "-m",
            "Fixture",
        ]);
        let flow = Workflow::load(&dir).unwrap();
        let perform = |step| crate::workspace::perform(step, Mode::Console, Path::new("unused"));
        let host = Host {
            mode: Mode::Console,
            owner_account: false,
            perform: &perform,
        };
        let board = flow
            .owner(
                OwnerAction::Create {
                    title: "Shared repository".into(),
                    source: Some(repo.display().to_string()),
                },
                &perform,
            )
            .unwrap();
        let id = board["id"].as_str().unwrap();
        let actor = Member {
            id: "builder".into(),
            label: "Builder".into(),
            controller: "fixture".into(),
        };
        let call = |method, params| flow.rpc(&actor, method, params, &host, || true).unwrap();
        call("board.join", json!({"invite":board["invite"]}));
        let claim = |title| {
            let task = call("task.create", json!({"board_id":id,"title":title}));
            let claimed = call("task.claim", json!({"board_id":id,"task_id":task["id"],"revision":1}));
            PathBuf::from(claimed["workspace"].as_str().unwrap())
        };
        let first = claim("First task");
        let second = claim("Second task");
        assert_ne!(first, second);
        fs::write(first.join("sample.txt"), "first change").unwrap();
        assert_eq!(fs::read_to_string(second.join("sample.txt")).unwrap(), "original");
        assert_eq!(fs::read_to_string(repo.join("sample.txt")).unwrap(), "original");
        assert!(!first.to_string_lossy().starts_with(r"\\?\"));

        flow.owner(OwnerAction::DeleteBoard { board_id: id.into() }, &perform)
            .unwrap();
        assert!(!first.exists() && !second.exists());
        assert!(flow.panel()["boards"].as_array().unwrap().is_empty());
        let worktrees = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(["worktree", "list", "--porcelain"])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&worktrees.stdout).matches("worktree ").count(),
            1
        );
        assert!(
            fs::canonicalize(&dir)
                .unwrap()
                .starts_with(fs::canonicalize(std::env::temp_dir()).unwrap())
        );
        remove_tree(&dir).unwrap();
    }

    #[test]
    fn a_full_job_list_replaces_the_oldest_finished_job_and_a_failed_start_is_recorded() {
        let dir = std::env::temp_dir().join(format!("synapta-workflow-jobs-{}", random_id(8)));
        fs::create_dir_all(&dir).unwrap();
        let flow = Workflow::load(&dir).unwrap();
        // Worker ที่เริ่มไม่ได้: ทุกงานจบทันทีเป็น failed
        let perform = |step| match step {
            Step::StartWorker { .. } => Err(RpcError::new(NOT_AVAILABLE, "helper is gone")),
            other => crate::workspace::perform(other, Mode::Console, Path::new("unused")),
        };
        let host = Host {
            mode: Mode::Console,
            owner_account: false,
            perform: &perform,
        };
        let actor = Member {
            id: "builder".into(),
            label: "Builder".into(),
            controller: "fixture".into(),
        };
        let call = |method, params| flow.rpc(&actor, method, params, &host, || true).unwrap();
        let board = call("board.create", json!({"title":"Many jobs"}));
        let task = call("task.create", json!({"board_id":board["id"],"title":"Loop"}));
        call(
            "task.claim",
            json!({"board_id":board["id"],"task_id":task["id"],"revision":1}),
        );
        let mut revision = json!(2);
        let mut start = |number: usize| {
            let job = call(
                "job.start",
                json!({"board_id":board["id"],"task_id":task["id"],"revision":revision,
                    "request_id":number.to_string(),"command":"echo ok"}),
            );
            revision = job["revision"].clone();
            job["id"].as_str().unwrap().to_owned()
        };
        let first = start(0);
        let status = call("job.status", json!({"job_id":first}));
        assert_eq!(status["status"]["phase"], "failed");
        assert_eq!(status["status"]["error"], "helper is gone");
        {
            let mut state = flow.state.lock().unwrap();
            state.jobs.get_mut(&first).unwrap().created_at = 0;
            let template = state.jobs[&first].clone();
            for number in state.jobs.len()..MAX_JOBS {
                let id = format!("filler-{number}");
                fs::create_dir_all(flow.job_dir(&id)).unwrap();
                fs::copy(
                    flow.job_dir(&first).join("state.json"),
                    flow.job_dir(&id).join("state.json"),
                )
                .unwrap();
                let job = Job {
                    id: id.clone(),
                    created_at: 1,
                    ..template.clone()
                };
                state.jobs.insert(id, job);
            }
        }
        let newest = start(1);
        let state = flow.state.lock().unwrap();
        assert_eq!(state.jobs.len(), MAX_JOBS);
        assert!(state.jobs.contains_key(&newest) && !state.jobs.contains_key(&first));
        assert!(!flow.job_dir(&first).exists());
        drop(state);
        fs::remove_dir_all(dir).unwrap();
    }
}
