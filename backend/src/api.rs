//! ตาราง method ของ RPC — จุดเดียวที่บอกว่า agent มีคำสั่งอะไรบ้าง (รายละเอียดอยู่ใน docs/API.md)
//!
//! ใช้ร่วมกันระหว่าง POST /v1/rpc และ WebSocket /v1/ws

use crate::{
    app::App,
    browse, display, netif, profile, pty,
    rpc::{METHOD_NOT_FOUND, NOT_AVAILABLE, Res, RpcError, parse, to_value},
    run_as,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc::Sender;

/// ส่วนที่มีเฉพาะเมื่อเรียกผ่าน WebSocket: ช่องส่ง notification กลับ + PTY ของ connection นี้
pub struct WsCtx {
    pub out: Sender<String>,
    pub ptys: pty::Registry,
}

pub struct Ctx {
    pub session_id: String,
    pub ws: Option<WsCtx>,
}

#[derive(Deserialize)]
struct RevokeParams {
    /// ไม่ใส่ = ตัวเอง; ใส่ได้เฉพาะ id ของตัวเอง
    session_id: Option<String>,
}

pub async fn dispatch(app: &App, ctx: &Ctx, method: &str, params: Value) -> Res<Value> {
    dispatch_run(app, ctx, None, None, method, params).await
}

pub async fn dispatch_run(
    app: &App,
    ctx: &Ctx,
    agent_run: Option<&str>,
    peer: Option<std::net::IpAddr>,
    method: &str,
    params: Value,
) -> Res<Value> {
    if agent_run
        .is_some_and(|id| id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
    {
        return Err(RpcError::invalid(
            "agent_run must be 64 lowercase hexadecimal characters",
        ));
    }
    if matches!(
        method,
        "board.list"
            | "board.create"
            | "board.join"
            | "board.show"
            | "task.create"
            | "task.claim"
            | "task.report"
            | "task.handoff"
            | "task.accept"
            | "task.withdraw"
            | "task.submit"
            | "task.approve"
            | "task.return"
            | "job.start"
            | "job.status"
            | "job.output"
            | "job.cancel"
            | "artifact.publish"
            | "artifact.read"
    ) {
        let actor = app.access.principal(&ctx.session_id, agent_run)?;
        let _activity = app.access.track(&ctx.session_id, agent_run, peer, "workflow");
        let host = app.clone();
        let method = method.to_owned();
        // เลือกบัญชีก่อนล็อกกระดาน: อาจต้องรอเจ้าของกด UAC นานเป็นนาที
        let target = match method.as_str() {
            "task.claim" | "task.accept" | "job.start" => run_as::target(app).await?,
            _ => run_as::Target::Here,
        };
        let runtime = tokio::runtime::Handle::current();
        return tokio::task::spawn_blocking(move || {
            let perform = |step| runtime.block_on(run_as::workflow_step(&host, &target, step));
            host.workflow.rpc(
                &actor,
                &method,
                params,
                &crate::workflow::Host {
                    mode: host.config.mode,
                    owner_account: matches!(target, run_as::Target::Owner),
                    perform: &perform,
                },
                || host.auth.is_active(&actor.controller),
            )
        })
        .await?;
    }
    if matches!(
        method,
        "agent.capabilities" | "agent.open" | "agent.close" | "desktop.acquire" | "desktop.release" | "desktop.status"
    ) {
        let result = app.access.rpc(app, &ctx.session_id, agent_run, method, params).await;
        if method == "agent.open" && result.is_ok() {
            app.access.track(&ctx.session_id, agent_run, peer, "agent");
        }
        return result;
    }
    if let Some(run) = agent_run {
        app.access.validate(&ctx.session_id, run)?;
    }
    let action = match method {
        "exec.run" => Some("exec"),
        "pty.open" | "pty.close" | "pty.write" | "pty.resize" => Some("terminal"),
        "system.profile" | "system.network" | "relay.nodes" => Some("inspect"),
        "file.open_path" | "transfer.begin" | "transfer.finish" | "transfer.abort" | "transfer.stat" => Some("file"),
        "screen.snapshot" | "screen.list" => Some("screen"),
        "update.install" | "update.check" | "sdp.ota.upload" => Some("maintenance"),
        m if m.starts_with("input.") && display::is_display_method(m) => Some("input"),
        _ => None,
    };
    let _activity = action.and_then(|action| app.access.track(&ctx.session_id, agent_run, peer, action));
    let ws = || {
        ctx.ws
            .as_ref()
            .ok_or_else(|| RpcError::new(NOT_AVAILABLE, format!("{method} ใช้ได้เฉพาะผ่าน WebSocket (/v1/ws)")))
    };
    // บันทึกว่าใครสั่งอะไร (เฉพาะชื่อ method — ไม่บันทึก params ที่อาจมีความลับ; exec.run บันทึกคำสั่งเองใน exec.rs)
    if !matches!(method, "rpc.ping" | "pty.write" | "pty.resize" | "input.mouse_move") {
        tracing::info!(session = %ctx.session_id, method, "rpc");
    }
    match method {
        "rpc.ping" => Ok(json!({"pong": true})),

        "system.profile" => profile::get(parse(params)?, app.config.mode).await,
        "system.network" => to_value(netif::list()),
        "relay.nodes" => app.relay.nodes(app, params).await,

        // รันด้วยบัญชีไหน (service หรือเจ้าของผ่าน helper) ตัดสินใน run_as.rs
        "exec.run" => run_as::exec(app, params).await,
        "pty.open" => run_as::pty_open(app, ws()?, params).await,
        "pty.write" | "pty.resize" | "pty.close" => run_as::pty_control(app, ws()?, method, params).await,

        "file.open_path" => browse::open_path(parse(params)?, &app.config.file_roots).await,

        "update.status" | "update.check" | "update.install" => crate::update::remote::rpc(app, method, params).await,
        "sdp.ota.module" | "sdp.ota.status" | "sdp.ota.upload" => {
            app.sdp_ota.rpc(app, &ctx.session_id, method, params).await
        }

        "transfer.begin" | "transfer.finish" | "transfer.abort" | "transfer.stat" => {
            app.transfers.rpc(method, params).await
        }

        m if display::is_display_method(m) => {
            let result = match m {
                "screen.snapshot" => app.access.snapshot(app, &ctx.session_id, agent_run, params).await,
                m if m.starts_with("input.") => {
                    crate::access::Access::input(
                        app.clone(),
                        ctx.session_id.clone(),
                        agent_run.map(str::to_owned),
                        m.into(),
                        params,
                    )
                    .await
                }
                _ => app.display.call(app, m, params).await,
            };
            if m.starts_with("input.")
                && m != "input.mouse_move"
                && let Err(error) = &result
                && error.code == display::SCREEN_INPUT_UNAVAILABLE
            {
                tracing::warn!(session = %ctx.session_id, method = m, reason = %error.message, "input unavailable");
            }
            result
        }

        "session.list" => Ok(json!({"current": ctx.session_id, "sessions": app.auth.list()})),
        "session.revoke" => {
            // อุปกรณ์หนึ่งเพิกถอนอุปกรณ์อื่นไม่ได้ — ไม่งั้นอุปกรณ์ที่ถูกขโมยไปตัดเจ้าของตัวจริงออกได้
            // (เพิกถอนตัวอื่นทำที่หน้าจัดการบนเครื่องปลายทาง /api/v1/local/devices/{id}/revoke)
            let target = parse::<RevokeParams>(params)?
                .session_id
                .unwrap_or_else(|| ctx.session_id.clone());
            if target != ctx.session_id {
                return Err(RpcError::invalid(
                    "เพิกถอนได้เฉพาะอุปกรณ์ของตัวเอง — อุปกรณ์อื่นให้เจ้าของเครื่องปลายทางเพิกถอนที่หน้าจัดการ",
                ));
            }
            tracing::info!(device = %ctx.session_id, "session.revoke (ตัวเอง)");
            let revoked = app.auth.revoke(&target);
            if revoked {
                app.workflow.revoke(&target);
                app.access.revoked(&target).await?;
            }
            Ok(json!({"revoked": revoked}))
        }

        other => Err(RpcError::new(METHOD_NOT_FOUND, format!("ไม่มี method '{other}'"))),
    }
}
