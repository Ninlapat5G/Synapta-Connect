//! ส่งต่อการเชื่อมต่อจากเครื่องที่จับคู่แล้วไปยัง node ในวงเดียวกัน ที่เครื่องนั้นต่อเองไม่ถึง (เช่น ไม่ได้ลง VPN เดียวกัน)
//!
//! ส่งแค่ byte ไปมา: Connect ปลายทางยังทำ mTLS ตรงกับ client ข้างในช่องนี้ เครื่องนี้จึงอ่านหรือแก้คำสั่งไม่ได้
//! ต่อได้เฉพาะ node ที่ตอบ protocol ของเราในตาราง neighbors เท่านั้น — client เลือก IP หรือพอร์ตเองไม่ได้
//! ปิดไว้เป็นค่าเริ่มต้น เจ้าของเครื่องเปิดเองที่ panel

use crate::{
    app::App,
    auth::now_secs,
    config::Mode,
    neighbors::{self, Neighbors, Route},
    rpc::{BUSY, NOT_AVAILABLE, Res, RpcError, UNREACHABLE, parse},
    tls,
};
use axum::{
    body::Bytes,
    extract::ws::{Message, WebSocket},
};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpSocket, TcpStream},
    sync::{Notify, OwnedSemaphorePermit, Semaphore, watch},
};

const MAX_TUNNELS: usize = 64;
const MAX_LINKS: usize = 64;
const MAX_BOARD_IDS: usize = 64;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const HELLO_EVERY: Duration = Duration::from_secs(15);
const SWEEP_EVERY: Duration = Duration::from_secs(120);
/// หน้า panel ที่เปิดดูอยู่ทำให้ตารางยังอัปเดตแม้ปิดการส่งต่อ
const VIEWED_FOR: Duration = Duration::from_secs(60);
const PING_EVERY: Duration = Duration::from_secs(30);

/// การใช้งานรวมของ client หนึ่งไปยัง node หนึ่ง (client เปิดหลาย connection พร้อมกันเป็นปกติ)
#[derive(Default)]
struct Link {
    open: AtomicU64,
    bytes: AtomicU64,
    last_at: AtomicU64,
}

pub struct Relay {
    pub neighbors: Neighbors,
    slots: Arc<Semaphore>,
    /// key = (client, node)
    links: Mutex<BTreeMap<(String, String), Arc<Link>>>,
    /// เปลี่ยนค่า = ตัดทุกช่องที่เปิดอยู่ (เจ้าของปิดการส่งต่อ)
    stopped: watch::Sender<u64>,
    wake: Notify,
    viewed: Mutex<Option<Instant>>,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct NodesParams {
    /// บอร์ด SDP ที่ client จับคู่ไว้ (บอร์ดที่จับคู่แล้วตอบเฉพาะเมื่อถูกถามด้วย ID)
    sdp_ids: Vec<String>,
    refresh: bool,
}

/// ช่องที่ต่อถึง node แล้ว รอเริ่มส่งข้อมูล
pub struct Tunnel {
    tcp: TcpStream,
    stopped: watch::Receiver<u64>,
    seat: Seat,
}

/// ที่นั่งของช่องหนึ่งช่อง — คืนเองเมื่อช่องจบ ไม่ว่าจบแบบไหน
struct Seat {
    link: Arc<Link>,
    _slot: OwnedSemaphorePermit,
}

impl Seat {
    fn count(&self, bytes: usize) {
        self.link.bytes.fetch_add(bytes as u64, Ordering::Relaxed);
        self.link.last_at.store(now_secs(), Ordering::Relaxed);
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        self.link.open.fetch_sub(1, Ordering::Relaxed);
    }
}

fn enabled(app: &App) -> bool {
    app.config.mode != Mode::Portable && app.settings.get().relay.enabled
}

impl Relay {
    pub fn new(own_id: String) -> Self {
        Self {
            neighbors: Neighbors::new(own_id),
            slots: Arc::new(Semaphore::new(MAX_TUNNELS)),
            links: Mutex::default(),
            stopped: watch::Sender::new(0),
            wake: Notify::new(),
            viewed: Mutex::default(),
        }
    }

    /// `relay.nodes` — วงและ node ที่เครื่องนี้มองเห็น (ปิดการส่งต่ออยู่ = ไม่บอกอะไรเกี่ยวกับวง)
    pub async fn nodes(&self, app: &App, params: Value) -> Res<Value> {
        let params: NodesParams = parse(params)?;
        if params.sdp_ids.len() > MAX_BOARD_IDS || !params.sdp_ids.iter().all(|id| neighbors::is_board_id(id)) {
            return Err(RpcError::invalid(
                "sdp_ids must hold at most 64 IDs of 16 lowercase hexadecimal characters",
            ));
        }
        if !enabled(app) {
            return Ok(json!({"enabled": false, "networks": [], "nodes": []}));
        }
        let new_boards = self.neighbors.watch(&params.sdp_ids);
        if params.refresh || new_boards || self.neighbors.scanned_ago().is_none() {
            self.scan(app, true).await;
        }
        Ok(json!({"enabled": true, "networks": neighbors::segments(), "nodes": self.neighbors.nodes()}))
    }

    async fn scan(&self, app: &App, full: bool) {
        let discovery_port = app.network.state().ports.discovery_port;
        self.neighbors.scan(full, discovery_port).await;
    }

    /// ข้อมูลของหน้า panel (เห็น node ได้แม้ยังไม่เปิดการส่งต่อ)
    pub fn panel(&self, app: &App) -> Value {
        let last_view = self.viewed.lock().unwrap().replace(Instant::now());
        if last_view.is_none_or(|at| at.elapsed() >= VIEWED_FOR) {
            self.wake.notify_one();
        }
        let devices = app.auth.list();
        let client_name = |id: &str| {
            let device = devices.iter().find(|device| device.id == id);
            device.map_or_else(|| id.to_owned(), |device| device.client_name.clone())
        };
        let links: Vec<_> = self
            .links
            .lock()
            .unwrap()
            .iter()
            .map(|((client, node), link)| {
                json!({
                    "client": client_name(client), "client_id": client, "node": node,
                    "open": link.open.load(Ordering::Relaxed), "bytes": link.bytes.load(Ordering::Relaxed),
                    "last_at": link.last_at.load(Ordering::Relaxed),
                })
            })
            .collect();
        json!({
            "enabled": enabled(app),
            "self": {"id": app.host.fingerprint(), "name": app.config.name, "version": env!("CARGO_PKG_VERSION")},
            "networks": neighbors::segments(), "nodes": self.neighbors.nodes(), "links": links,
            "scanned_secs": self.neighbors.scanned_ago().map(|ago| ago.as_secs()),
            "scanning": self.neighbors.scanning(),
        })
    }

    /// ปุ่มค้นหาของ panel: เริ่มแล้วตอบเลย เพราะวงใหญ่ใช้เวลานานกว่าที่ panel รอ — panel ดู `scanning` เอง
    pub fn scan_for_panel(&self, app: &App) -> Value {
        let background = app.clone();
        tokio::spawn(async move { background.relay.scan(&background, true).await });
        self.panel(app)
    }

    pub fn set_enabled(&self, app: &App, on: bool) -> std::io::Result<()> {
        app.settings.update(|settings| settings.relay.enabled = on)?;
        tracing::info!(enabled = on, "relay setting changed");
        if on {
            self.wake.notify_one();
        } else {
            self.stopped.send_modify(|round| *round += 1);
        }
        Ok(())
    }

    /// อัปเดตตารางเป็นระยะ เฉพาะตอนที่เปิดการส่งต่อหรือมีคนเปิดหน้า panel ดูอยู่
    pub async fn run(app: App) {
        let relay = &app.relay;
        let mut swept: Option<Instant> = None;
        loop {
            let viewed = relay.viewed.lock().unwrap().is_some_and(|at| at.elapsed() < VIEWED_FOR);
            if !viewed && !enabled(&app) {
                relay.wake.notified().await;
                continue;
            }
            let full = swept.is_none_or(|at| at.elapsed() >= SWEEP_EVERY);
            if full {
                swept = Some(Instant::now());
            }
            relay.scan(&app, full).await;
            let _ = tokio::time::timeout(HELLO_EVERY, relay.wake.notified()).await;
        }
    }

    /// ต่อไปยัง node ก่อนตอบรับ WebSocket เพื่อให้ client ได้เหตุผลที่ชัดเจนเมื่อไม่สำเร็จ
    pub async fn open(&self, app: &App, client: &str, node: &str) -> Res<Tunnel> {
        if !neighbors::is_fingerprint(node) && !neighbors::is_board_id(node) {
            return Err(RpcError::invalid(
                "node must be a Connect fingerprint or an SDP device ID",
            ));
        }
        // เริ่มฟังก่อนเช็คสวิตช์: ถ้าเจ้าของปิดระหว่างที่กำลังต่อ ช่องนี้ต้องถูกตัดด้วย
        let stopped = self.stopped.subscribe();
        if !enabled(app) {
            return Err(RpcError::new(
                NOT_AVAILABLE,
                "Relaying is off on this computer. Its owner can turn it on in the Synapta Connect panel",
            ));
        }
        let slot = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| RpcError::new(BUSY, "Too many relayed connections"))?;
        let tcp = self.reach(app, node).await?;
        tls::detect_dead_peers(&tcp);
        let link = self.link(client, node);
        link.last_at.store(now_secs(), Ordering::Relaxed);
        if link.open.fetch_add(1, Ordering::Relaxed) == 0 {
            tracing::info!(session = %client, node, "relay opened");
        }
        let seat = Seat { link, _slot: slot };
        Ok(Tunnel { tcp, stopped, seat })
    }

    async fn reach(&self, app: &App, node: &str) -> Res<TcpStream> {
        let known = self.neighbors.routes(node, None);
        if let Some(tcp) = connect_any(&known).await {
            return Ok(tcp);
        }
        // ปลายทางอาจเพิ่งได้ IP ใหม่หรือกำลังรีบูต (บอร์ดหลังอัปโหลด) — ถามในวงอีกครั้ง แล้วลองเฉพาะที่ตอบรอบนี้
        if neighbors::is_board_id(node) {
            self.neighbors.watch(&[node.to_owned()]);
        }
        let asked = Instant::now();
        self.scan(app, known.is_empty()).await;
        let fresh = self.neighbors.routes(node, Some(asked));
        connect_any(&fresh).await.ok_or_else(|| {
            RpcError::new(
                UNREACHABLE,
                "This computer cannot reach that node on its local networks",
            )
        })
    }

    fn link(&self, client: &str, node: &str) -> Arc<Link> {
        let mut links = self.links.lock().unwrap();
        let key = (client.to_owned(), node.to_owned());
        if !links.contains_key(&key) && links.len() >= MAX_LINKS {
            let oldest = links
                .iter()
                .filter(|(_, link)| link.open.load(Ordering::Relaxed) == 0)
                .min_by_key(|(_, link)| link.last_at.load(Ordering::Relaxed))
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                links.remove(&oldest);
            }
        }
        links.entry(key).or_default().clone()
    }
}

async fn connect_any(routes: &[Route]) -> Option<TcpStream> {
    for route in routes {
        let connect = async {
            let socket = TcpSocket::new_v4()?;
            // ออกจาก IP ในวงนั้นเสมอ: VPN ที่ประกาศเลขวงซ้ำกันต้องไม่ดึงไปผิดเครื่อง
            socket.bind((route.local, 0).into())?;
            socket.connect(route.target).await
        };
        if let Ok(Ok(tcp)) = tokio::time::timeout(CONNECT_TIMEOUT, connect).await {
            let _ = tcp.set_nodelay(true);
            return Some(tcp);
        }
    }
    None
}

/// ส่ง byte ไปมาระหว่าง WebSocket กับ node จนฝั่งใดฝั่งหนึ่งปิด ถูกยกเลิกสิทธิ์ หรือเจ้าของปิดการส่งต่อ
pub async fn pipe(app: App, client: String, tunnel: Tunnel, socket: WebSocket) {
    let kills = app.auth.subscribe_kills();
    if !app.auth.is_active(&client) {
        return;
    }
    let client = Some(client);
    let Tunnel { tcp, mut stopped, seat } = tunnel;
    let (mut from_node, mut to_node) = tcp.into_split();
    let (mut sink, mut stream) = socket.split();
    let upward = async {
        while let Some(Ok(message)) = stream.next().await {
            match message {
                Message::Binary(data) => {
                    if to_node.write_all(&data).await.is_err() {
                        break;
                    }
                    seat.count(data.len());
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        let _ = to_node.shutdown().await;
    };
    let downward = async {
        let mut buffer = vec![0u8; 32 * 1024];
        let mut ping = tokio::time::interval(PING_EVERY);
        loop {
            let sent = tokio::select! {
                read = from_node.read(&mut buffer) => match read {
                    Ok(length) if length > 0 => {
                        seat.count(length);
                        sink.send(Message::Binary(Bytes::copy_from_slice(&buffer[..length]))).await
                    }
                    _ => break,
                },
                _ = ping.tick() => sink.send(Message::Ping(Bytes::new())).await,
            };
            if sent.is_err() {
                return;
            }
        }
        let _ = sink.send(Message::Close(None)).await;
    };
    tokio::select! {
        () = upward => {}
        () = downward => {}
        () = tls::wait_for_kill(&app, &client, kills) => {}
        _ = stopped.changed() => {}
    }
}
