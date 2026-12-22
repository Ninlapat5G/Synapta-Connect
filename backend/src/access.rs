//! Owner-managed desktop reservations and activity reported by authenticated Connect clients.

use crate::{
    app::App,
    auth::now_secs,
    config::Mode,
    fsutil,
    rpc::{BUSY, CONFLICT, NOT_AVAILABLE, Res, RpcError, UNKNOWN_RUN, parse},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, VecDeque},
    io,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};

const MAX_RUNS: usize = 64;
/// รุ่นความสามารถของ input.*: 1 = view_id, observe, snapshot, drag, focus_window, scroll ตามจุด (0.3.26+)
const DESKTOP_CONTROL: u32 = 1;
const MAX_RECENT: usize = 128;
/// เจ้าของเพิ่งกด Resume มือยังอยู่บนเมาส์ — ยังไม่นับว่ารับช่วง ไม่งั้นจะพักซ้ำทันที
const RESUME_GRACE: Duration = Duration::from_secs(5);
/// ครบเท่านี้แล้วบอก agent ให้เปลี่ยนวิธี
const UNCHANGED_LIMIT: u32 = 3;

#[derive(Clone, Serialize, Deserialize)]
struct Run {
    id: String,
    controller: String,
    label: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Stored {
    enabled: bool,
    paused: bool,
    needs_recovery: bool,
    /// พักเพราะเจ้าของใช้เมาส์/คีย์บอร์ดเอง (ไม่ใช่กดปุ่มพัก)
    paused_by_input: bool,
    holder: Option<String>,
    queue: VecDeque<String>,
    runs: BTreeMap<String, Run>,
}

#[derive(Default)]
struct Seen {
    at: u64,
    source_ip: Option<std::net::IpAddr>,
    last: String,
    active: BTreeMap<String, usize>,
    /// input ติดกันกี่ครั้งที่หน้าจอไม่เปลี่ยน
    unchanged: u32,
}

/// สิทธิ์ส่ง input หนึ่งครั้ง ผูกกับภาพที่ผู้ถือจอเพิ่งเห็น
struct Frame {
    id: String,
    view_id: Option<String>,
}

#[derive(Default)]
struct Live {
    seen: BTreeMap<(String, Option<String>), Seen>,
    frame: Option<Frame>,
    resumed_at: Option<Instant>,
}

pub(crate) struct Access {
    path: PathBuf,
    stored: Mutex<Stored>,
    live: Mutex<Live>,
    // Every change of holder and every input effect use the same execution gate.
    turn: tokio::sync::Mutex<()>,
}

#[derive(Deserialize)]
struct Open {
    label: String,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(crate) enum OwnerAction {
    Enable,
    Disable,
    Pause,
    Resume,
    TakeOver,
    Release,
    Forget { id: String },
}

impl Access {
    pub fn load(data_dir: &Path, mode: Mode) -> io::Result<Self> {
        let path = data_dir.join("agent_access.json");
        let mut stored: Stored = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Stored::default(),
            Err(error) => return Err(error),
        };
        // An input sent before the service stopped may still be completing in the helper.
        // Keep the saved reservation and require the ordered helper barrier before granting input again.
        if mode == Mode::Service && stored.enabled && stored.holder.is_some() {
            stored.needs_recovery = true;
        }
        Ok(Self {
            path,
            stored: Mutex::new(stored),
            live: Mutex::default(),
            turn: tokio::sync::Mutex::new(()),
        })
    }

    fn update<T>(&self, change: impl FnOnce(&mut Stored) -> Res<T>) -> Res<T> {
        let mut stored = self.stored.lock().unwrap();
        let mut next = stored.clone();
        let result = change(&mut next)?;
        if next.holder != stored.holder || next.paused != stored.paused || next.enabled != stored.enabled {
            self.invalidate_frame();
        }
        fsutil::write_json(&self.path, &next)?;
        *stored = next;
        Ok(result)
    }

    fn invalidate_frame(&self) {
        self.live.lock().unwrap().frame = None;
    }

    fn require_run<'a>(state: &'a Stored, controller: &str, handle: Option<&str>) -> Res<&'a Run> {
        let handle = handle
            .ok_or_else(|| RpcError::new(NOT_AVAILABLE, "Open an agent run with this paired controller first"))?;
        state
            .runs
            .get(handle)
            .filter(|run| run.controller == controller)
            .ok_or_else(|| RpcError::new(UNKNOWN_RUN, "This agent run is closed. Call agent.open to continue"))
    }

    pub fn validate(&self, controller: &str, handle: &str) -> Res<()> {
        Self::require_run(&self.stored.lock().unwrap(), controller, Some(handle)).map(|_| ())
    }

    pub(crate) fn principal(&self, controller: &str, handle: Option<&str>) -> Res<crate::workflow::Member> {
        let state = self.stored.lock().unwrap();
        let run = Self::require_run(&state, controller, handle)?;
        Ok(crate::workflow::Member {
            id: run.id.clone(),
            controller: run.controller.clone(),
            label: run.label.clone(),
        })
    }

    /// คืนที่ให้รอบงานใหม่เมื่อเต็ม: เอารอบที่เงียบนานที่สุดออก ยกเว้นรอบที่ถือจอ รอคิว หรือกำลังทำงาน
    /// client ส่วนใหญ่ไม่เคยปิดรอบ (เซสชันที่ถูกปิดทิ้ง) ถ้าไม่คืนที่ แม้แต่ exec ก็จะถูกปฏิเสธเมื่อครบ MAX_RUNS
    fn make_room(&self, state: &mut Stored) -> Res<()> {
        if state.runs.len() < MAX_RUNS {
            return Ok(());
        }
        let live = self.live.lock().unwrap();
        let idle = state
            .runs
            .iter()
            .filter(|(handle, _)| state.holder.as_ref() != Some(*handle) && !state.queue.contains(*handle))
            .filter_map(|(handle, run)| {
                let seen = live.seen.get(&(run.controller.clone(), Some(handle.clone())));
                seen.is_none_or(|seen| seen.active.is_empty())
                    .then(|| (seen.map_or(0, |seen| seen.at), handle.clone()))
            })
            .min();
        let (_, handle) = idle.ok_or_else(|| RpcError::new(BUSY, "Agent run limit reached"))?;
        state.runs.remove(&handle);
        Ok(())
    }

    pub fn track<'a>(
        &'a self,
        controller: &str,
        handle: Option<&str>,
        source_ip: Option<std::net::IpAddr>,
        action: &'static str,
    ) -> Option<Activity<'a>> {
        let mut live = self.live.lock().unwrap();
        let key = (controller.to_owned(), handle.map(str::to_owned));
        if !live.seen.contains_key(&key) && live.seen.len() >= MAX_RECENT {
            let oldest = live
                .seen
                .iter()
                .filter(|(_, value)| value.active.is_empty())
                .min_by_key(|(_, value)| value.at)
                .map(|(key, _)| key.clone())?;
            live.seen.remove(&oldest);
        }
        let seen = live.seen.entry(key.clone()).or_default();
        seen.at = now_secs();
        seen.source_ip = source_ip.or(seen.source_ip);
        seen.last = action.into();
        *seen.active.entry(action.into()).or_default() += 1;
        Some(Activity {
            access: self,
            key,
            action,
        })
    }

    pub fn panel(&self, app: &App) -> Value {
        let devices = app.auth.list();
        let stored = self.stored.lock().unwrap();
        let live = self.live.lock().unwrap();
        let make_row = |run: Option<&Run>, handle: Option<&str>, device: &crate::auth::Device| {
            let seen = live.seen.get(&(device.id.clone(), handle.map(str::to_owned)));
            let queue = handle.and_then(|handle| stored.queue.iter().position(|entry| entry == handle));
            json!({
                "id": run.map_or(&device.id, |run| &run.id), "agent": run.map(|run| &run.label),
                "client": device.client_name, "controller_id": device.id,
                "source_ip": seen.and_then(|seen| seen.source_ip),
                "last_seen": seen.map(|seen| seen.at), "last_action": seen.map(|seen| &seen.last),
                "active": seen.map(|seen| &seen.active), "queue_position": queue.map(|index| index + 1),
                "holds_desktop": handle.is_some() && stored.holder.as_deref() == handle,
            })
        };
        let mut rows = vec![];
        for device in &devices {
            for (handle, run) in stored.runs.iter().filter(|(_, run)| run.controller == device.id) {
                rows.push(make_row(Some(run), Some(handle), device));
            }
            if live.seen.contains_key(&(device.id.clone(), None)) {
                rows.push(make_row(None, None, device));
            }
        }
        json!({ "supported": app.config.mode != Mode::Portable, "enabled": stored.enabled, "paused": stored.paused,
            "paused_by_input": stored.paused_by_input, "needs_recovery": stored.needs_recovery, "agents": rows })
    }

    pub async fn rpc(
        &self,
        app: &App,
        controller: &str,
        handle: Option<&str>,
        method: &str,
        params: Value,
    ) -> Res<Value> {
        if method == "agent.capabilities" {
            let state = self.stored.lock().unwrap();
            return Ok(
                json!({"named_runs": true, "workflows": app.config.mode != Mode::Portable, "desktop_supported": app.config.mode != Mode::Portable,
                "desktop_managed": state.enabled, "desktop_paused": state.paused, "desktop_control": DESKTOP_CONTROL}),
            );
        }
        let _turn = self.turn.lock().await;
        if !app.auth.is_active(controller) {
            return Err(RpcError::new(NOT_AVAILABLE, "Controller access was revoked"));
        }
        let handle = handle.ok_or_else(|| RpcError::invalid("agent_run is required"))?;
        match method {
            "agent.open" => {
                let label = parse::<Open>(params)?.label.trim().to_owned();
                if !(1..=80).contains(&label.chars().count()) || label.chars().any(char::is_control) {
                    return Err(RpcError::invalid("Agent label must contain 1–80 printable characters"));
                }
                self.update(|state| {
                    if let Some(run) = state.runs.get(handle) {
                        if run.controller != controller || run.label != label {
                            return Err(RpcError::new(CONFLICT, "Agent run already registered"));
                        }
                        return Ok(json!({"id": run.id}));
                    }
                    self.make_room(state)?;
                    let id = public_id(handle);
                    state.runs.insert(
                        handle.into(),
                        Run {
                            id: id.clone(),
                            controller: controller.into(),
                            label,
                        },
                    );
                    Ok(json!({"id": id}))
                })
            }
            "agent.close" | "desktop.release" => self.update(|state| {
                Self::require_run(state, controller, Some(handle))?;
                remove_reservation(state, handle);
                if method == "agent.close" {
                    state.runs.remove(handle);
                }
                Ok(json!({"ok": true}))
            }),
            "desktop.status" => {
                let state = self.stored.lock().unwrap();
                Self::require_run(&state, controller, Some(handle))?;
                Ok(reservation(&state, handle))
            }
            "desktop.acquire" => self.update(|state| {
                Self::require_run(state, controller, Some(handle))?;
                if !state.enabled || state.paused || state.needs_recovery || !input_allowed(app) {
                    return Err(RpcError::new(
                        NOT_AVAILABLE,
                        "Managed desktop control is unavailable or paused",
                    ));
                }
                if state.holder.as_deref() != Some(handle) && !state.queue.iter().any(|entry| entry == handle) {
                    state.queue.push_back(handle.into());
                }
                // The next agent claims explicitly. Releasing a turn never grants it to a disconnected agent.
                if state.holder.is_none() && state.queue.front().is_some_and(|entry| entry == handle) {
                    state.holder = state.queue.pop_front();
                }
                Ok(reservation(state, handle))
            }),
            _ => unreachable!(),
        }
    }

    pub async fn owner(&self, app: &App, action: OwnerAction) -> Res<()> {
        if app.config.mode == Mode::Portable {
            return Err(RpcError::new(
                NOT_AVAILABLE,
                "Managed control is unavailable in Portable mode",
            ));
        }
        let _turn = self.turn.lock().await;
        if matches!(action, OwnerAction::Enable | OwnerAction::Resume | OwnerAction::Disable)
            && app.config.mode == Mode::Service
            && (self.stored.lock().unwrap().needs_recovery || matches!(action, OwnerAction::Enable))
        {
            app.display.input_barrier().await?;
        }
        if matches!(action, OwnerAction::Enable | OwnerAction::Resume) {
            self.live.lock().unwrap().resumed_at = Some(Instant::now());
        }
        self.update(|state| {
            if !matches!(action, OwnerAction::Release | OwnerAction::Forget { .. }) {
                state.paused_by_input = false;
            }
            match action {
                OwnerAction::Enable => {
                    state.enabled = true;
                    state.needs_recovery = false;
                }
                OwnerAction::Disable => {
                    state.enabled = false;
                    state.paused = false;
                    state.needs_recovery = false;
                    state.holder = None;
                    state.queue.clear();
                }
                OwnerAction::Pause => {
                    state.paused = true;
                }
                OwnerAction::Resume => {
                    state.paused = false;
                    state.needs_recovery = false;
                }
                OwnerAction::TakeOver => {
                    state.paused = true;
                    state.holder = None;
                }
                OwnerAction::Release => {
                    state.holder = None;
                }
                OwnerAction::Forget { id } => {
                    let handle = state
                        .runs
                        .iter()
                        .find(|(_, run)| run.id == id)
                        .map(|(handle, _)| handle.clone())
                        .ok_or_else(|| RpcError::new(CONFLICT, "Agent run was already removed"))?;
                    remove_reservation(state, &handle);
                    state.runs.remove(&handle);
                }
            }
            Ok(())
        })
    }

    /// เจ้าของขยับเมาส์/กดปุ่มเอง: พักคิวแต่ให้ agent เดิมถือที่ไว้ เจ้าของกด Resume แล้วทำต่อได้
    /// ไม่รอ `turn` เพราะ input ที่กำลังทำอยู่ตรวจสถานะไปแล้ว และตัวถัดไปต้องถูกปฏิเสธทันที
    pub fn owner_took_over(&self) {
        let paused = self.update(|state| {
            if state.enabled && !state.paused && state.holder.is_some() {
                state.paused = true;
                state.paused_by_input = true;
            }
            Ok(())
        });
        if let Err(error) = paused {
            tracing::warn!(reason = %error.message, "pause after owner input failed");
        }
    }

    pub async fn pause_if_managed(&self, app: &App) -> Res<()> {
        let enabled = self.stored.lock().unwrap().enabled;
        if enabled {
            self.owner(app, OwnerAction::Pause).await?;
        }
        Ok(())
    }

    pub async fn revoked(&self, controller: &str) -> Res<()> {
        let _turn = self.turn.lock().await;
        self.update(|state| {
            state.runs.retain(|_, run| run.controller != controller);
            state.queue.retain(|handle| state.runs.contains_key(handle));
            if state
                .holder
                .as_ref()
                .is_some_and(|handle| !state.runs.contains_key(handle))
            {
                state.holder = None;
            }
            Ok(())
        })
    }

    pub async fn snapshot(&self, app: &App, controller: &str, handle: Option<&str>, params: Value) -> Res<Value> {
        // Allow observers to capture screens concurrently. Only the current holder gets an input frame.
        let holder = self.stored.lock().unwrap().holder.as_deref() == handle && handle.is_some();
        if !holder {
            return app.display.call(app, "screen.snapshot", params).await;
        }
        let permit = self.turn.lock().await;
        let mut params = if params.is_null() { json!({}) } else { params };
        remember(&mut params);
        let mut response = app.display.call(app, "screen.snapshot", params).await?;
        self.grant_frame(app, controller, handle, &mut response);
        drop(permit);
        Ok(response)
    }

    /// ออก `frame_id` ให้ภาพที่ผู้ถือจอเพิ่งได้ ใช้ส่ง input ได้หนึ่งครั้ง
    fn grant_frame(&self, app: &App, controller: &str, handle: Option<&str>, shot: &mut Value) {
        let state = self.stored.lock().unwrap();
        if state.enabled
            && !state.paused
            && !state.needs_recovery
            && state.holder.as_deref() == handle
            && Self::require_run(&state, controller, handle).is_ok()
            && app.auth.is_active(controller)
        {
            let id = crate::hex::random_id(16);
            shot["frame_id"] = json!(id);
            let view_id = shot["view_id"].as_str().map(str::to_owned);
            self.live.lock().unwrap().frame = Some(Frame { id, view_id });
        }
    }

    /// นับครั้งที่หน้าจอไม่เปลี่ยนติดกัน และเตือนเมื่อ agent ทำซ้ำโดยไม่ได้ผล
    fn count_unchanged(&self, controller: &str, handle: Option<&str>, reply: &mut Value) {
        let mut live = self.live.lock().unwrap();
        let Some(seen) = live.seen.get_mut(&(controller.to_owned(), handle.map(str::to_owned))) else {
            return;
        };
        match reply["effect"].as_str() {
            Some("unchanged") => seen.unchanged += 1,
            Some("changed") => seen.unchanged = 0,
            _ => return,
        }
        if seen.unchanged > 0 {
            reply["unchanged_count"] = json!(seen.unchanged);
        }
        if seen.unchanged >= UNCHANGED_LIMIT {
            reply["warning"] = json!(format!(
                "The last {} inputs did not change the screen. Stop repeating them: capture the screen and try another way.",
                seen.unchanged
            ));
        }
    }

    pub async fn input(
        app: App,
        controller: String,
        handle: Option<String>,
        method: String,
        mut params: Value,
    ) -> Res<Value> {
        let managed = app.access.stored.lock().unwrap().enabled;
        if !managed && app.config.mode == Mode::Portable {
            return app.display.call(&app, &method, params).await;
        }
        // An HTTP disconnect may drop the request, but must never release the execution gate early.
        tokio::spawn(async move {
            let _turn = if managed {
                app.access
                    .turn
                    .try_lock()
                    .map_err(|_| RpcError::new(BUSY, "Desktop action in progress"))?
            } else {
                app.access.turn.lock().await
            };
            if !app.auth.is_active(&controller) || !input_allowed(&app) {
                return Err(RpcError::new(NOT_AVAILABLE, "Desktop input is unavailable"));
            }
            let managed = {
                let state = app.access.stored.lock().unwrap();
                if state.paused_by_input {
                    return Err(RpcError::new(
                        NOT_AVAILABLE,
                        "The owner is using this computer, so desktop control is paused until they press Resume in Synapta Connect",
                    ));
                }
                if state.paused || state.needs_recovery {
                    return Err(RpcError::new(
                        NOT_AVAILABLE,
                        "Desktop control is paused or requires recovery",
                    ));
                }
                if state.enabled {
                    if handle.is_none() {
                        return Err(RpcError::new(
                            NOT_AVAILABLE,
                            "เครื่องนี้เปิดคิวควบคุมจอของ Agent อยู่ ผู้ที่ไม่ได้เข้าคิวควบคุมจอไม่ได้ ปิดคิวในหน้า Synapta Connect ก่อนถ้าต้องการควบคุมเอง",
                        ));
                    }
                    Self::require_run(&state, &controller, handle.as_deref())?;
                    if state.holder.as_deref() != handle.as_deref() {
                        return Err(RpcError::new(BUSY, "This run does not hold desktop control"));
                    }
                    let frame = params.as_object_mut().and_then(|params| params.remove("frame_id"));
                    let current = app.access.live.lock().unwrap().frame.take();
                    let current = current
                        .filter(|current| frame.as_ref().and_then(Value::as_str) == Some(&current.id))
                        .ok_or_else(|| {
                            RpcError::new(CONFLICT, "Capture a fresh frame before sending desktop input")
                        })?;
                    if let Some(view_id) = current.view_id {
                        params["view_id"] = json!(view_id);
                    }
                    if let Some(snapshot) = params.get_mut("snapshot") {
                        remember(snapshot);
                    }
                }
                state.enabled
            };
            if let Some(params) = params.as_object_mut() {
                let resumed = app.access.live.lock().unwrap().resumed_at;
                let settled = resumed.is_none_or(|at| at.elapsed() >= RESUME_GRACE);
                params.insert("watch_owner".into(), json!(managed && settled));
            }
            let mut result = if managed && app.config.mode == Mode::Service {
                let result = app.display.ordered_input(&method, params).await;
                if result
                    .as_ref()
                    .is_err_and(|error| error.code == crate::display::INPUT_OUTCOME_UNKNOWN)
                {
                    let mut state = app.access.stored.lock().unwrap();
                    state.needs_recovery = true;
                    fsutil::write_json(&app.access.path, &*state)?;
                }
                result
            } else {
                app.display.call(&app, &method, params).await
            };
            if let Ok(reply) = &mut result {
                // การเลื่อนเมาส์เปล่า ๆ มักไม่เปลี่ยนจออยู่แล้ว
                if method != "input.mouse_move" {
                    app.access.count_unchanged(&controller, handle.as_deref(), reply);
                }
                if managed && let Some(shot) = reply.get_mut("screen") {
                    app.access.grant_frame(&app, &controller, handle.as_deref(), shot);
                }
            }
            result
        })
        .await?
    }
}

/// ตัวตนที่คนอื่นเห็น (สมาชิกกระดาน) — คำนวณจาก handle เพื่อให้รอบที่ถูกคืนที่แล้วเปิดใหม่ยังเป็นสมาชิกคนเดิม
fn public_id(handle: &str) -> String {
    let digest = Sha256::digest(format!("synapta-connect/run-id/v1:{handle}"));
    crate::hex::to_hex(&digest[..12])
}

/// ขอให้ helper จำภาพนี้ไว้ตรวจก่อนส่ง input ครั้งถัดไป
fn remember(snapshot: &mut Value) {
    if let Some(snapshot) = snapshot.as_object_mut() {
        snapshot.insert("remember".into(), json!(true));
    }
}

fn input_allowed(app: &App) -> bool {
    app.config.mode != Mode::Service || app.settings.get().screen_input.enabled
}

fn reservation(state: &Stored, handle: &str) -> Value {
    json!({"enabled": state.enabled, "paused": state.paused, "needs_recovery": state.needs_recovery,
        "held": state.holder.as_deref() == Some(handle),
        "queue_position": state.queue.iter().position(|entry| entry == handle).map(|index| index + 1)})
}

fn remove_reservation(state: &mut Stored, handle: &str) {
    if state.holder.as_deref() == Some(handle) {
        state.holder = None;
    }
    state.queue.retain(|entry| entry != handle);
}

pub(crate) struct Activity<'a> {
    access: &'a Access,
    key: (String, Option<String>),
    action: &'static str,
}

impl Drop for Activity<'_> {
    fn drop(&mut self) {
        let mut live = self.access.live.lock().unwrap();
        if let Some(seen) = live.seen.get_mut(&self.key) {
            seen.at = now_secs();
            if let Some(count) = seen.active.get_mut(self.action) {
                *count -= 1;
                if *count == 0 {
                    seen.active.remove(self.action);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_run_list_drops_the_quietest_run_but_never_one_using_the_screen() {
        let dir = std::env::temp_dir().join(format!("synapta-access-{}", crate::hex::random_id(8)));
        std::fs::create_dir(&dir).unwrap();
        let access = Access::load(&dir, Mode::Console).unwrap();
        let mut state = Stored::default();
        for number in 0..MAX_RUNS {
            let handle = format!("run-{number:02}");
            let run = Run {
                id: public_id(&handle),
                controller: "pc".into(),
                label: "agent".into(),
            };
            state.runs.insert(handle, run);
        }
        state.holder = Some("run-00".into());
        state.queue.push_back("run-01".into());
        let busy = access.track("pc", Some("run-02"), None, "exec");
        drop(access.track("pc", Some("run-03"), None, "exec"));

        access.make_room(&mut state).unwrap();
        assert_eq!(state.runs.len(), MAX_RUNS - 1);
        for kept in ["run-00", "run-01", "run-02", "run-03"] {
            assert!(state.runs.contains_key(kept), "{kept}");
        }
        assert!(!state.runs.contains_key("run-04"));
        drop(busy);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn service_restart_keeps_the_reservation_and_requires_helper_recovery() {
        let dir = std::env::temp_dir().join(format!("synapta-access-{}", crate::hex::random_id(8)));
        std::fs::create_dir(&dir).unwrap();
        let stored = Stored {
            enabled: true,
            holder: Some("first".into()),
            queue: VecDeque::from(["second".into()]),
            ..Stored::default()
        };
        fsutil::write_json(&dir.join("agent_access.json"), &stored).unwrap();

        let console = Access::load(&dir, Mode::Console).unwrap().stored.into_inner().unwrap();
        assert!(!console.needs_recovery);
        let service = Access::load(&dir, Mode::Service).unwrap().stored.into_inner().unwrap();
        assert!(service.needs_recovery);
        assert_eq!(service.holder, stored.holder);
        assert_eq!(service.queue, stored.queue);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
