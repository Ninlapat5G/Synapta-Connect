//! ตาราง node ในวงเดียวกับเครื่องนี้ (Connect เครื่องอื่น และบอร์ด SDP) คล้ายตาราง neighbor ของ OSPF
//!
//! ถามด้วย UDP แล้วจดผู้ตอบ: รอบเบาถาม broadcast กับ node ที่รู้จัก รอบเต็มถามทุกที่อยู่ในวงเล็ก
//! (access point บางรุ่นทิ้ง broadcast ระหว่างเครื่องใน Wi-Fi) node ที่เงียบเกิน UP_FOR ถือว่าขาดการติดต่อ
//!
//! คำตอบของ UDP ปลอมได้ ตารางนี้จึงบอกแค่ "ลองติดต่อได้ที่ไหน" — ตัวตนจริงตรวจที่ปลายทาง (mTLS ของ Connect, HMAC ของบอร์ด)

use crate::{
    config::{PORTABLE_DISCOVERY_PORT, Ports},
    netif, peer_hello,
};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::{net::UdpSocket, task::JoinSet};

const SDP_DISCOVERY_PORT: u16 = 52404;
const SDP_DEFAULT_PORT: u16 = 52410;
const CONNECT_PROBE: &str = r#"{"probe":"synapta-connect"}"#;
const SDP_PROBE: &str = r#"{"probe":"synapta-sdp"}"#;

/// เวลารอคำตอบหลังส่งคำถามชุดสุดท้าย
const ANSWER_WAIT: Duration = Duration::from_millis(1_000);
/// ยังตอบอยู่ภายในเวลานี้ = up (พลาดได้สองรอบเบา)
const UP_FOR: Duration = Duration::from_secs(45);
const FORGET_AFTER: Duration = Duration::from_secs(10 * 60);
/// ชื่อและรุ่นของเครื่องเปลี่ยนไม่บ่อย จึงอ่านใหม่ห่าง ๆ
const NAME_FRESH_FOR: Duration = Duration::from_secs(10 * 60);
/// วงใหญ่กว่า /22 (1,022 เครื่อง) ใช้ broadcast อย่างเดียว
const SWEEP_PREFIX: u8 = 22;
const MAX_NODES: usize = 512;
/// จำนวน ID บอร์ดที่จำไว้ถาม (ทุก client รวมกัน)
const MAX_WATCHED: usize = 128;
/// รอบเต็มไล่ถามทั้งวงเฉพาะบอร์ดที่ยังหาไม่เจอ และไม่เกินจำนวนนี้ (หนึ่งบอร์ด = หนึ่งแพ็กเก็ตต่อทุกที่อยู่)
const MAX_SWEPT_BOARDS: usize = 8;
const WATCH_FOR: Duration = Duration::from_secs(60 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Connect,
    Sdp,
}

/// วงเครือข่ายที่เครื่องนี้ต่ออยู่โดยตรง
#[derive(Clone, Debug, Serialize)]
pub struct Segment {
    pub network: String,
    pub interface: String,
    pub address: Ipv4Addr,
    pub kind: &'static str,
    #[serde(skip)]
    prefix: u8,
}

impl Segment {
    pub fn new(interface: &str, address: Ipv4Addr, prefix: u8, kind: &'static str) -> Self {
        let network = Ipv4Addr::from(u32::from(address) & mask(prefix));
        Self {
            network: format!("{network}/{prefix}"),
            interface: interface.into(),
            address,
            kind,
            prefix,
        }
    }

    fn contains(&self, address: Ipv4Addr) -> bool {
        (u32::from(address) ^ u32::from(self.address)) & mask(self.prefix) == 0
    }

    fn broadcast(&self) -> Ipv4Addr {
        Ipv4Addr::from(u32::from(self.address) | !mask(self.prefix))
    }

    /// ทุกที่อยู่ในวง ยกเว้นตัวเอง (ว่างเมื่อวงใหญ่เกิน)
    fn hosts(&self) -> Vec<Ipv4Addr> {
        if self.prefix < SWEEP_PREFIX {
            return vec![];
        }
        let network = u32::from(self.address) & mask(self.prefix);
        (network + 1..u32::from(self.broadcast()))
            .map(Ipv4Addr::from)
            .filter(|host| *host != self.address)
            .collect()
    }
}

fn mask(prefix: u8) -> u32 {
    u32::MAX.checked_shl(32 - u32::from(prefix)).unwrap_or(0)
}

/// วงที่ส่งต่อได้: สาย/Wi-Fi และวงของเครื่องเสมือนในเครื่องนี้ ไม่รวม VPN เพราะในนั้นอาจมีคนนอก (เช่น Radmin ที่เป็น /8)
/// รวม virtual เพราะเครื่องที่เปิด Hyper-V มี IP ของ LAN จริงอยู่บนอะแดปเตอร์ชื่อ vEthernet
pub fn segments() -> Vec<Segment> {
    netif::list()
        .into_iter()
        .filter(|adapter| adapter.kind != "vpn" && (1..=30).contains(&adapter.prefix))
        .filter_map(|adapter| match adapter.ip {
            // 169.254.x.x = อะแดปเตอร์ที่ไม่ได้ต่อวงไหนอยู่
            IpAddr::V4(ip) if !ip.is_link_local() => {
                Some(Segment::new(&adapter.name, ip, adapter.prefix, adapter.kind))
            }
            _ => None,
        })
        .collect()
}

/// สิ่งที่ node บอกเกี่ยวกับตัวเองในคำตอบ
struct Announcement {
    id: String,
    kind: Kind,
    port: u16,
    pairing_mode: bool,
    portable: bool,
    name: Option<String>,
    project: Option<String>,
    paired: Option<bool>,
}

impl Announcement {
    fn parse(datagram: &[u8]) -> Option<Self> {
        let beacon: Value = serde_json::from_slice(datagram).ok()?;
        let port = beacon["port"]
            .as_u64()
            .and_then(|port| u16::try_from(port).ok())
            .filter(|port| *port > 0);
        match beacon["protocol"].as_str()? {
            "synapta-connect/v1" => {
                let id = beacon["host_pubkey_fingerprint"].as_str()?;
                is_fingerprint(id).then_some(())?;
                Some(Self {
                    id: id.into(),
                    kind: Kind::Connect,
                    port: port?,
                    pairing_mode: beacon["pairing_mode"] == true,
                    portable: beacon["portable"] == true,
                    name: beacon["name"].as_str().and_then(clean_name),
                    project: None,
                    paired: None,
                })
            }
            "sdp/v1" => {
                let id = beacon["deviceId"].as_str()?;
                is_board_id(id).then_some(())?;
                Some(Self {
                    id: id.into(),
                    kind: Kind::Sdp,
                    port: port.unwrap_or(SDP_DEFAULT_PORT),
                    pairing_mode: false,
                    portable: false,
                    name: None,
                    project: beacon["projectId"].as_str().and_then(clean_name),
                    paired: Some(beacon["paired"].as_bool()?),
                })
            }
            _ => None,
        }
    }
}

fn is_lower_hex(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn is_fingerprint(id: &str) -> bool {
    id.strip_prefix("SHA256:")
        .is_some_and(|hex| hex.len() == 64 && is_lower_hex(hex))
}

pub fn is_board_id(id: &str) -> bool {
    id.len() == 16 && is_lower_hex(id)
}

/// ชื่อที่มาจากเครือข่าย: ตัดตัวควบคุมและจำกัดความยาวก่อนนำไปแสดง
pub fn clean_name(name: &str) -> Option<String> {
    let name: String = name.chars().filter(|c| !c.is_control()).take(96).collect();
    let name = name.trim();
    (!name.is_empty()).then(|| name.into())
}

struct Question {
    port: u16,
    text: String,
    /// ส่งถึงทุกที่อยู่ในรอบเต็ม
    sweep: bool,
}

struct Entry {
    segment: Segment,
    address: Ipv4Addr,
    told: Announcement,
    heard: Instant,
    /// ชื่อและรุ่นที่อ่านผ่าน TLS หลังตรวจว่ากุญแจตรงกับ id
    hello: Option<peer_hello::Hello>,
    hello_at: Option<Instant>,
}

/// หนึ่งแถวของตาราง (รูปแบบเดียวกันทั้ง RPC และ panel)
#[derive(Clone, Debug, Serialize)]
pub struct Node {
    pub id: String,
    pub kind: Kind,
    pub name: Option<String>,
    pub version: Option<String>,
    pub address: Ipv4Addr,
    pub port: u16,
    pub network: String,
    pub interface: String,
    pub up: bool,
    pub last_seen_secs: u64,
    pub pairing_mode: bool,
    pub portable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paired: Option<bool>,
}

/// ที่อยู่ที่ต่อไปหา node ได้ พร้อม IP ของเครื่องนี้ในวงนั้น
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Route {
    pub local: Ipv4Addr,
    pub target: SocketAddr,
}

pub struct Neighbors {
    own_id: String,
    /// key = (id, วง): node ที่ต่อสองวงมีสองแถว
    table: Mutex<BTreeMap<(String, String), Entry>>,
    /// บอร์ดที่จับคู่แล้วตอบเฉพาะคำถามที่ระบุ ID (SDP 0.2.2) จึงต้องจำว่า client สนใจบอร์ดไหน
    watched: Mutex<BTreeMap<String, Instant>>,
    /// ค้นหาทีละรอบ (ค่า = เวลาเริ่มและชนิดของรอบล่าสุดที่เสร็จแล้ว)
    turn: tokio::sync::Mutex<()>,
    last_scan: Mutex<Option<LastScan>>,
}

#[derive(Clone, Copy)]
struct LastScan {
    started: Instant,
    full: bool,
}

impl Neighbors {
    pub fn new(own_id: String) -> Self {
        Self {
            own_id,
            table: Mutex::default(),
            watched: Mutex::default(),
            turn: tokio::sync::Mutex::default(),
            last_scan: Mutex::default(),
        }
    }

    /// จด ID บอร์ดที่ client อยากเห็น คืน true เมื่อมีตัวใหม่ (ควรค้นหาใหม่ทันที)
    pub fn watch(&self, ids: &[String]) -> bool {
        let now = Instant::now();
        let mut watched = self.watched.lock().unwrap();
        watched.retain(|_, at| now.duration_since(*at) < WATCH_FOR);
        let mut added = false;
        for id in ids {
            if watched.contains_key(id) || watched.len() < MAX_WATCHED {
                added |= watched.insert(id.clone(), now).is_none();
            }
        }
        added
    }

    /// ค้นหาหนึ่งรอบ — ผู้เรียกที่มาพร้อมกันใช้ผลของรอบที่เริ่มหลังคำขอของตัวเองร่วมกัน
    pub async fn scan(&self, full: bool, discovery_port: u16) {
        let asked = Instant::now();
        let _turn = self.turn.lock().await;
        let last = *self.last_scan.lock().unwrap();
        if last.is_some_and(|last| last.started >= asked && (last.full || !full)) {
            return;
        }
        let started = Instant::now();
        let asking = segments()
            .into_iter()
            .map(|segment| self.ask(segment, full, discovery_port));
        futures_util::future::join_all(asking).await;
        self.forget_silent();
        self.read_names().await;
        *self.last_scan.lock().unwrap() = Some(LastScan { started, full });
    }

    async fn ask(&self, segment: Segment, full: bool, discovery_port: u16) {
        // bind ที่ IP ของวงนั้น เพื่อให้ออกอะแดปเตอร์ที่ตั้งใจแม้มี VPN ประกาศเลขวงซ้ำ
        let Ok(socket) = UdpSocket::bind((segment.address, 0)).await else {
            return;
        };
        if socket.set_broadcast(true).is_err() {
            return;
        }
        let mut near = vec![segment.broadcast()];
        near.extend(self.known_hosts(&segment));
        let everyone = if full { segment.hosts() } else { vec![] };
        let questions = self.questions(discovery_port);
        let send = async {
            // วนทีละคำถาม ไม่ใช่ทีละเครื่อง: ระหว่างรอ ARP ระบบเก็บแพ็กเก็ตต่อปลายทางไว้แค่อันล่าสุด
            // ถ้าส่งทุกคำถามติดกันไปเครื่องเดียว คำถามแรก ๆ จะหาย
            for question in &questions {
                let everyone = if question.sweep { &everyone[..] } else { &[] };
                for (index, host) in near.iter().chain(everyone).enumerate() {
                    let _ = socket.send_to(question.text.as_bytes(), (*host, question.port)).await;
                    if index % 32 == 31 {
                        tokio::time::sleep(Duration::from_millis(4)).await;
                    }
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            tokio::time::sleep(ANSWER_WAIT).await;
        };
        let listen = async {
            let mut buffer = [0u8; 1024];
            loop {
                match socket.recv_from(&mut buffer).await {
                    Ok((length, from)) if questions.iter().any(|question| question.port == from.port()) => {
                        self.hear(&segment, from, &buffer[..length]);
                    }
                    Ok(_) => {}
                    // Windows คืน error ของแพ็กเก็ตที่ปลายทางปิดพอร์ต (10054) ที่นี่ — ไม่ใช่ socket เสีย
                    Err(_) => tokio::task::yield_now().await,
                }
            }
        };
        tokio::select! {
            () = send => {}
            () = listen => {}
        }
    }

    fn known_hosts(&self, segment: &Segment) -> Vec<Ipv4Addr> {
        let table = self.table.lock().unwrap();
        table
            .values()
            .filter(|entry| entry.segment.network == segment.network)
            .map(|entry| entry.address)
            .collect()
    }

    fn questions(&self, discovery_port: u16) -> Vec<Question> {
        let mut connect = vec![Ports::default().discovery_port, PORTABLE_DISCOVERY_PORT];
        if discovery_port != 0 && !connect.contains(&discovery_port) {
            connect.push(discovery_port);
        }
        let mut questions: Vec<_> = connect
            .into_iter()
            .map(|port| Question {
                port,
                text: CONNECT_PROBE.into(),
                sweep: true,
            })
            .collect();
        questions.push(Question {
            port: SDP_DISCOVERY_PORT,
            text: SDP_PROBE.into(),
            sweep: true,
        });
        let nodes = self.nodes();
        let mut missing = 0;
        for id in self.watched.lock().unwrap().keys() {
            let found = nodes.iter().any(|node| node.up && node.id == *id);
            let sweep = !found && missing < MAX_SWEPT_BOARDS;
            missing += usize::from(sweep);
            questions.push(Question {
                port: SDP_DISCOVERY_PORT,
                // เฟิร์มแวร์เทียบทั้งข้อความ: ห้ามมีช่องว่างหรือสลับ key
                text: format!(r#"{{"probe":"synapta-sdp","deviceId":"{id}"}}"#),
                sweep,
            });
        }
        questions
    }

    /// จดคำตอบหนึ่งก้อนลงตาราง
    pub fn hear(&self, segment: &Segment, from: SocketAddr, datagram: &[u8]) {
        let IpAddr::V4(address) = from.ip() else { return };
        let Some(told) = Announcement::parse(datagram) else {
            return;
        };
        if told.id == self.own_id || !segment.contains(address) {
            return;
        }
        let now = Instant::now();
        let key = (told.id.clone(), segment.network.clone());
        let mut table = self.table.lock().unwrap();
        if let Some(entry) = table.get_mut(&key) {
            // ที่อยู่เดิมยังตอบอยู่: ไม่ยอมให้อีกเครื่องที่อ้าง ID เดียวกันมาแย่งแถว (DHCP เปลี่ยนจริงจะรอไม่เกิน UP_FOR)
            let moved = entry.address != address;
            if moved && now.duration_since(entry.heard) < UP_FOR {
                return;
            }
            if moved || entry.told.port != told.port {
                entry.hello_at = None;
            }
            entry.segment = segment.clone();
            entry.address = address;
            entry.told = told;
            entry.heard = now;
        } else if table.len() < MAX_NODES {
            let entry = Entry {
                segment: segment.clone(),
                address,
                told,
                heard: now,
                hello: None,
                hello_at: None,
            };
            table.insert(key, entry);
        }
    }

    fn forget_silent(&self) {
        let now = Instant::now();
        self.table
            .lock()
            .unwrap()
            .retain(|_, entry| now.duration_since(entry.heard) < FORGET_AFTER);
    }

    /// beacon ไม่บอกชื่อเครื่อง จึงถามจาก /api/v1/hello ของ Connect ที่ยังไม่รู้ชื่อ
    async fn read_names(&self) {
        let now = Instant::now();
        let due: Vec<_> = {
            let table = self.table.lock().unwrap();
            table
                .iter()
                .filter(|(_, entry)| {
                    entry.told.kind == Kind::Connect
                        && now.duration_since(entry.heard) < UP_FOR
                        && entry.hello_at.is_none_or(|at| now.duration_since(at) >= NAME_FRESH_FOR)
                })
                .take(32)
                .map(|(key, entry)| (key.clone(), entry.route()))
                .collect()
        };
        let mut reading = JoinSet::new();
        for (key, route) in due {
            reading.spawn(async move {
                let hello = peer_hello::read(route, &key.0).await;
                (key, hello)
            });
        }
        while let Some(done) = reading.join_next().await {
            let Ok((key, hello)) = done else { continue };
            if let Some(entry) = self.table.lock().unwrap().get_mut(&key) {
                // อ่านไม่ได้ก็เว้นรอบเหมือนกัน (เช่น firewall ของเครื่องนั้นเปิดแค่ UDP) ชื่อเดิมยังใช้ต่อ
                entry.hello_at = Some(Instant::now());
                entry.hello = hello.or(entry.hello.take());
            }
        }
    }

    pub fn nodes(&self) -> Vec<Node> {
        let now = Instant::now();
        let table = self.table.lock().unwrap();
        table.values().map(|entry| entry.node(now)).collect()
    }

    /// เส้นทางไปหา node เรียงจากที่ตอบล่าสุด (`since` = เฉพาะที่ตอบหลังเวลานั้น)
    pub fn routes(&self, id: &str, since: Option<Instant>) -> Vec<Route> {
        let table = self.table.lock().unwrap();
        let mut found: Vec<_> = table
            .values()
            .filter(|entry| entry.told.id == id && since.is_none_or(|since| entry.heard >= since))
            .collect();
        found.sort_by_key(|entry| std::cmp::Reverse(entry.heard));
        found.into_iter().map(Entry::route).collect()
    }

    pub fn scanning(&self) -> bool {
        self.turn.try_lock().is_err()
    }

    /// เวลาตั้งแต่รอบล่าสุดที่ค้นเสร็จ (None = ยังไม่เคยเสร็จสักรอบ)
    pub fn scanned_ago(&self) -> Option<Duration> {
        self.last_scan.lock().unwrap().map(|last| last.started.elapsed())
    }
}

impl Entry {
    fn route(&self) -> Route {
        Route {
            local: self.segment.address,
            target: (self.address, self.told.port).into(),
        }
    }

    fn node(&self, now: Instant) -> Node {
        let silent = now.duration_since(self.heard);
        let hello = self.hello.as_ref();
        Node {
            id: self.told.id.clone(),
            kind: self.told.kind,
            name: hello.map(|hello| hello.name.clone()).or_else(|| self.told.name.clone()),
            version: hello.and_then(|hello| hello.version.clone()),
            address: self.address,
            port: self.told.port,
            network: self.segment.network.clone(),
            interface: self.segment.interface.clone(),
            up: silent < UP_FOR,
            last_seen_secs: silent.as_secs(),
            pairing_mode: self.told.pairing_mode,
            portable: self.told.portable,
            project: self.told.project.clone(),
            paired: self.told.paired,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lan() -> Segment {
        Segment::new("Wi-Fi", Ipv4Addr::new(192, 168, 1, 55), 24, "physical")
    }

    fn at(last: u8) -> SocketAddr {
        SocketAddr::from(([192, 168, 1, last], 52400))
    }

    fn connect(id: &str, port: u16) -> Vec<u8> {
        let id = id.repeat(64);
        format!(
            r#"{{"protocol":"synapta-connect/v1","host_pubkey_fingerprint":"SHA256:{id}","port":{port},"pairing_mode":true}}"#
        )
        .into_bytes()
    }

    #[test]
    fn segments_know_their_network_and_hosts() {
        let lan = lan();
        assert_eq!(lan.network, "192.168.1.0/24");
        assert_eq!(lan.broadcast(), Ipv4Addr::new(192, 168, 1, 255));
        assert_eq!(lan.hosts().len(), 253, "254 ที่อยู่ ไม่นับตัวเอง");
        assert!(lan.contains(Ipv4Addr::new(192, 168, 1, 1)));
        assert!(!lan.contains(Ipv4Addr::new(192, 168, 2, 1)));
        let small = Segment::new("vEthernet", Ipv4Addr::new(172, 30, 248, 1), 30, "virtual");
        assert_eq!(small.hosts(), [Ipv4Addr::new(172, 30, 248, 2)]);
        let wide = Segment::new("Ethernet", Ipv4Addr::new(10, 0, 0, 5), 16, "physical");
        assert!(wide.hosts().is_empty(), "วงใหญ่ต้องไม่ไล่ถามทุกที่อยู่");
    }

    #[test]
    fn answers_become_rows_and_foreign_or_broken_ones_do_not() {
        let neighbors = Neighbors::new(format!("SHA256:{}", "f".repeat(64)));
        neighbors.hear(&lan(), at(83), &connect("a", 52401));
        let board =
            br#"{"protocol":"sdp/v1","deviceId":"7d43eae7f7a29fb5","projectId":"bench","paired":true,"port":52410}"#;
        neighbors.hear(&lan(), at(79), board);
        neighbors.hear(&lan(), at(55), &connect("f", 52401)); // ตัวเอง
        neighbors.hear(&lan(), SocketAddr::from(([10, 0, 0, 9], 52400)), &connect("b", 52401)); // นอกวง
        neighbors.hear(&lan(), at(90), &connect("c", 0));
        neighbors.hear(&lan(), at(91), b"not json");
        let nodes = neighbors.nodes();
        assert_eq!(nodes.len(), 2, "{nodes:?}");
        let board = nodes.iter().find(|node| node.kind == Kind::Sdp).unwrap();
        assert_eq!((board.port, board.paired), (52410, Some(true)));
        let pc = nodes.iter().find(|node| node.kind == Kind::Connect).unwrap();
        assert!(pc.up && pc.pairing_mode);
        assert_eq!(pc.network, "192.168.1.0/24");
    }

    #[test]
    fn a_live_address_is_not_taken_over_but_a_silent_one_moves() {
        let neighbors = Neighbors::new(String::new());
        let id = format!("SHA256:{}", "a".repeat(64));
        let address = || neighbors.routes(&id, None)[0].target.ip();
        neighbors.hear(&lan(), at(83), &connect("a", 52401));
        neighbors.hear(&lan(), at(99), &connect("a", 52401));
        assert_eq!(address(), at(83).ip(), "ที่อยู่ที่ยังตอบต้องไม่ถูกแย่ง");

        for entry in neighbors.table.lock().unwrap().values_mut() {
            entry.heard = Instant::now().checked_sub(UP_FOR).unwrap();
        }
        assert!(!neighbors.nodes()[0].up);
        neighbors.hear(&lan(), at(99), &connect("a", 52401));
        assert_eq!(address(), at(99).ip(), "DHCP เปลี่ยนที่อยู่แล้วต้องตามไป");
    }

    #[test]
    fn paired_boards_are_asked_by_id_with_the_exact_text() {
        let neighbors = Neighbors::new(String::new());
        assert!(neighbors.watch(&["7d43eae7f7a29fb5".into()]));
        assert!(!neighbors.watch(&["7d43eae7f7a29fb5".into()]), "ตัวเดิมไม่ต้องค้นใหม่");
        let text = r#"{"probe":"synapta-sdp","deviceId":"7d43eae7f7a29fb5"}"#;
        let named = || {
            let mut questions = neighbors.questions(52400).into_iter();
            questions.find(|question| question.text == text).unwrap()
        };
        assert_eq!(named().port, SDP_DISCOVERY_PORT);
        assert!(named().sweep, "ยังหาไม่เจอ ต้องไล่ถามทั้งวง");
        let board = br#"{"protocol":"sdp/v1","deviceId":"7d43eae7f7a29fb5","projectId":"bench","paired":true}"#;
        neighbors.hear(&lan(), at(79), board);
        assert!(!named().sweep, "เจอแล้ว ถามแค่ที่อยู่ที่รู้จัก");
        let questions = neighbors.questions(52400);
        assert_eq!(questions.iter().filter(|question| question.port == 52400).count(), 1);
    }

    #[test]
    fn names_from_the_network_are_cleaned() {
        assert_eq!(clean_name("  PC\u{1b}[31m\n "), Some("PC[31m".into()));
        assert_eq!(clean_name("\n"), None);
        assert_eq!(clean_name(&"x".repeat(500)).unwrap().len(), 96);
    }
}
