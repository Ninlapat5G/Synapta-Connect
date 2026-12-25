# ส่งต่อผ่าน LAN: สิ่งที่ต้องรู้ก่อนทำฝั่ง SynaptaOS

เขียน 2026-12-26 หลังออก Connect Windows 0.3.27, Connect Linux 0.3.21 และ SynaptaCode 1.0.150

## เป้าหมายฝั่ง SynaptaOS

MSI มองเห็นและสั่งงานเครื่องที่ไม่มี Tailscale ได้ โดยผ่านเครื่องที่อยู่วง LAN เดียวกับมัน กรณีที่เจ้าของเจอบ่อยคือ
มือถือที่ลง SynaptaOS: มือถืออยู่ใน Tailscale กับ MSI และอยู่ LAN เดียวกับเครื่องปลายทางที่ลง Connect หรือบอร์ด SDP

```
MSI ──Tailscale──▶ มือถือ (SynaptaOS) ──LAN──▶ Connect (52401) หรือบอร์ด SDP (52410)
```

## ทำเสร็จแล้วในรุ่น Standalone

| เรื่อง | ที่อยู่ |
|---|---|
| สัญญา API ของการส่งต่อ (`relay.nodes`, `GET /api/v1/relay/{node}`) | `docs/API.md` §5.1 |
| ตาราง node ในวง และการค้นหา | `backend/src/neighbors.rs` |
| ท่อส่งต่อ | `backend/src/relay.rs` |
| หน้า "Node ในวง" | `frontend/src/nodes.jsx` |
| ฝั่ง client | SynaptaCode: `server/src/connect/Relays.ts`, `ConnectLink.ts`, `localForward.ts` |
| ผังวงและป้าย "ส่งต่อมาจากไหน" | SynaptaCode: `web/src/features/connect/NetworkMap.tsx`, `ViaLine.tsx` |

กติกาที่ต้องคงไว้: ปิดเป็นค่าเริ่มต้น · ส่งต่อทอดเดียว · client ระบุได้แค่ ID ของ node ไม่ใช่ IP ·
เครื่องส่งต่อเห็นแค่ byte เพราะ client ทำ mTLS และจับคู่กับปลายทางเอง

ลองกับของจริงแล้ว (MSI ส่งต่อไป Pi 5 และ ESP32): จับคู่, คำสั่ง, ไฟล์ 40 MB, ลงเฟิร์มแวร์, 12 และ 24 คำสั่งพร้อมกัน

## สถานะรุ่น OS (ดูเมื่อ 2026-12-26)

- `SynaptaOS/products/connect` อยู่ที่ branch `merge/standalone-0.3.26` (a2bfcc3) ยังไม่มีการส่งต่อ
- `SynaptaOS/products/synaptacode` รวม Standalone 1.0.149 แล้ว ยังไม่มี 1.0.150
- Connect ที่ติดตั้งบน MSI เป็นรุ่น OS 0.3.20 **ห้ามลงรุ่น Standalone ทับ** (จะเสียระบบสิทธิ์ของ SynaptaOS)
- ตัวอัปเดตของรุ่น OS ชี้ไปที่ repo `SynaptaConnect-OS` ซึ่งยังไม่มี release และเป็น private: เช็กอัปเดตแล้วได้ 404 ทุกครั้ง
  ต้องตัดสินว่าจะปล่อยรุ่น OS ทางไหน

## ลำดับที่แนะนำ

1. รวม Connect 0.3.27 เข้ารุ่น OS: ใน `SynaptaOS/products/connect` รัน `git fetch upstream --tags` แล้ว `git merge v0.3.27`
2. จัดสิทธิ์ใน `backend/src/rights.rs` ของรุ่น OS ให้ `relay.nodes` และ `GET /api/v1/relay/{node}`
   (method ที่ไม่ได้จัดต้องใช้สิทธิ์สั่งคำสั่ง; route WebSocket ไม่ได้ผ่าน RPC จึงต้องตรวจแยก)
3. รวม SynaptaCode v1.0.150 เข้ารุ่น OS
4. ทำให้มือถือเป็นตัวส่งต่อ มือถือไม่มี Connect จึงต้องเลือกว่าจะให้ node ของ SynaptaOS พูด API เดียวกับ §5.1
   หรือส่งผ่าน Protocol ของ OS เสนอทางเลือกให้เจ้าของก่อนลงมือ

## กับดักที่เจอมาแล้ว

- Connect ตัด connection ใหม่เมื่อ IP เดียวมี handshake ค้างครบ 8 อัน และปลายทางเห็นทุก client ที่ส่งต่อมาเป็น IP เดียว
  client จึงเปิดพร้อมกันไม่เกิน 3 เส้น (`MAX_CONNECTING` ใน `ConnectLink.ts`)
- ปลายทางที่เก่ากว่า 0.3.21 นับ connection ที่จับคู่แล้วรวมด้วย ยิงพร้อมกันมากจะถูกตัดแม้ client ถูกต้อง
- เครื่อง Linux ที่เปิด ufw ต้องเปิด `52401/tcp` และ `52400/udp` จาก LAN ก่อน Pi 5 ยังไม่ได้เปิด
- Android จำกัดการรับ multicast/broadcast และการทำงานเบื้องหลัง ต้องลองกับมือถือจริง ยังไม่ได้ลอง

## ยังไม่ได้ตรวจ

- หน้าจอผังวงใน SynaptaCode กับข้อมูลจริง
- มือถือเป็นตัวส่งต่อ
