# Multi-Agent Access pilot ที่ Codex พัฒนา

Synapta Connect `0.3.21` และ Web Panel `0.1.9` เพิ่มการจอง desktop ตามรอบงานและหน้า **อุปกรณ์ → กิจกรรมของ Agent** เลขรุ่นนี้ครอบคลุม Connect และ Panel ส่วนตัวเชื่อมใน checkout ของ SynaptaCode ใช้เลขรุ่นของ repo นั้น

## Codex พัฒนา

- `backend/src/access.rs` เก็บรอบงาน ผู้ถือจอ คิว และสถานะ Pause ลง `agent_access.json` การจองอยู่จนผู้ถือคืนสิทธิ์ ปิดรอบงาน ถูกเพิกถอน หรือเจ้าของรับช่วง เมื่อผู้ถือหลุดแล้วต่อมาใหม่ด้วย pairing และ `agent_run` เดิม ให้กลับมาอ่านสถานะได้ การปล่อยจอเปิดให้รายแรกในคิวเรียกขอจออีกครั้ง ถ้ารายแรกขาดการติดต่อ เจ้าของสามารถปิดรอบงานนั้นจาก Panel
- `backend/src/api.rs`, `http.rs`, `display.rs` และ `helper.rs` บังคับสิทธิ์ที่ Host สำหรับ RPC ทั้ง HTTP/WS ในโหมด managed ต้องมีการจองและภาพจาก `screen.snapshot` ของผู้ถือ ใช้ `frame_id` ได้หนึ่งครั้ง Windows Service ใช้ helper รุ่นที่รองรับคำสั่ง input ตามลำดับ หากไม่ทราบผลการส่ง input หรือ Service รีสตาร์ตขณะมีผู้ถือจอ ระบบคงการจองไว้และรอ Resume ตรวจว่า helper ทำคำสั่งก่อนหน้าจบแล้ว
- `backend/src/local.rs`, `desktop_ipc.rs` และ `frontend/src/agent-activity.jsx` ให้เจ้าของเปิดคิวร่วม ดู agent ชื่อ client และ IP ล่าสุดที่ Host เห็น ดูการอ่านจอ รันคำสั่ง หรือกิจกรรมตามหมวด ดูผู้ถือจอและลำดับคิว แล้วพัก รับช่วง หรือปิดรอบงานได้ Panel แสดงเฉพาะหมวดของคำสั่งกับข้อมูลระบุตัวตนสำหรับเจ้าของ
- ใน `SynaptaCode/server/src/connect` Codex เพิ่มการส่ง `agent_run` จาก runtime ของ Syn, Agent และ Dot สำหรับ exec, screenshot และ input ตรวจความสามารถของ Host ก่อนใช้งาน Host เก่ายังรับ RPC เดิม ขณะอยู่ใน managed mode ระบบใช้คิวที่ Host และขอภาพใหม่หลังจองได้ ผู้เริ่มงาน Syn ที่จบรอบแล้วใช้ cleanup เดิมเรียก `agent.close`

## วิธีลองใช้

1. เปิด **อุปกรณ์ → กิจกรรมของ Agent** แล้วกด **เปิดคิวร่วม** เมื่อ client ที่ใช้ควบคุมจอรองรับ Agent Access ใน Windows Service ให้เริ่ม helper รุ่นใหม่และอนุญาตการจับภาพ/ส่ง input ในการตั้งค่า
2. ให้ agent สองตัวเลือกเครื่องเดียวกัน ใช้คำสั่งหรือภาพเพื่อให้ชื่อขึ้นใน Panel เมื่อทั้งสองขอควบคุมจอ ให้สังเกตผู้ถือหนึ่งรายและคิวของอีกราย
3. ให้ผู้ถือคืนสิทธิ์หรือใช้ **รับช่วงหน้าจอ** แล้วกด **เปิดให้ควบคุมต่อ** ผู้รอขอจออีกครั้ง จากนั้นถ่ายภาพใหม่ก่อนส่ง input

### สัญญา RPC สำหรับ client

ใช้ mTLS pairing เดิม ตรวจ `agent.capabilities` แล้วกำหนด `agent_run` เป็นค่า random ขนาด 32 ไบต์ในรูป hex ตัวเล็ก 64 ตัว เก็บค่านี้ไว้ฝั่ง runtime และแนบที่ระดับเดียวกับ `jsonrpc` ในแต่ละ request ใช้ `agent.open` พร้อม `{ "label": "Codex" }` เพื่อเริ่มรอบ และปิดด้วย `agent.close` เมื่อจบ `desktop.acquire` คืน `held` หรือ `queue_position` เมื่อ `held: true` ให้ใช้ `screen.snapshot` เพื่อรับ `frame_id` และใส่ใน `params` ของคำสั่ง `input.*` สามารถใช้ `desktop.status` ดูคิวและ `desktop.release` คืนจอหรือออกจากคิว

## Codex ทดสอบ

- กรณีทดสอบใหม่ใน [backend/tests/api.rs](../backend/tests/api.rs) ผ่านด้วย client ที่จับคู่จริงสองตัวและสาม agent runs ครอบคลุมการแข่งขันขอจอ การปฏิเสธ input จากผู้ที่ไม่มีสิทธิ์ การแสดง IP จากการเชื่อมต่อ การเก็บคิวลงดิสก์ และการพักหรือรับช่วงโดยเจ้าของ
- ชุดทดสอบ SynaptaCode ที่เกี่ยวข้องผ่าน 23 กรณีใน `connect.test.ts`, `connectPolicy.test.ts`, `connectFiles.test.ts`, `connectPairQr.test.ts` และ `remoteControl.test.ts`
- Codex build Web Panel และ Desktop แล้วทดสอบ Chrome ด้วยข้อมูลจำลองสาม agent ที่ 1370px ธีมสว่างและ 390px ธีมมืด ตรวจการแสดงชื่อ client, IP, งานและคิว รวมถึงปุ่มพัก เปิดให้ควบคุมต่อ และรับช่วงผ่านกล่องยืนยัน ภาพตัวอย่างอยู่ที่ `dist/codex-agent-activity-desktop.png` และ `dist/codex-agent-activity-mobile.png`
- Rust unit tests ผ่าน 80 กรณีและข้าม 1 กรณีที่ต้องใช้ Python จากสภาพแวดล้อม ชุด `api` ผ่าน 19 กรณีและข้าม 3 กรณีที่ต้องใช้ฮาร์ดแวร์หรือเครือข่ายจริง อีก 2 กรณีคือ `exec_timeout_kills_child_processes_of_the_shell` และ `pty_over_wss_and_closes_on_revoke` ล้มในสภาพแวดล้อมนี้ทั้งในไบนารีก่อนแก้และแพตช์
- Codex รัน unit test สำหรับการเริ่ม Windows Service ใหม่เพิ่มอีก 1 กรณี ผ่านการตรวจว่าผู้ถือและลำดับคิวยังคงอยู่ และต้องยืนยันว่า helper พร้อมก่อนใช้จอต่อ
- ชุด `panel_network` ผ่าน 2 กรณี ชุด `release_tool` ผ่าน 1 กรณี และชุด `service` ผ่าน 10 กรณี รวมถึงการสื่อสารกับ helper และเส้นทาง input เดิม
- Codex build ตัวติดตั้ง Windows ใน `dist/release/backend/v0.3.21` และเว็บใน `dist/release/panel/v0.1.9` เป็นแพ็กเกจทดสอบบนเครื่อง ตรวจ SHA-256 ของ agent ที่ฝังในตัวติดตั้งว่าตรงกับไบนารีรุ่นสุดท้าย เปิดไบนารีด้วยข้อมูลและพอร์ตทดสอบเพื่อตรวจรุ่น `0.3.21`, owner status API, ค่าเริ่มต้นโหมดเดิม และ Web Panel ที่ตรงกับผล build `0.1.9` ชุดล่าสุด

## ขอบเขตที่ Claude ใช้ตรวจต่อ

- การควบคุมแบบ managed เปิดตามการตั้งค่าของเจ้าของ หนึ่งคิวต่อ Host สำหรับ desktop ที่ Connect เข้าถึงอยู่ รองรับ Console และ Windows Service ที่ใช้ helper ร่วมรุ่น Portable ยังใช้ controller เดียว
- Panel ของ Connect แสดงกิจกรรมที่ Host รับผ่าน RPC การระบุชื่อขึ้นกับ client ที่ส่ง `agent_run` กิจกรรม legacy แสดงรวมตาม paired controller ลูกข่าย UI แบบ stream ของ SynaptaCode ยังใช้เส้นทางเดิม หากเปิดคิวร่วมให้ใช้ agent tools ที่รองรับหรือเจ้าของใช้จอโดยตรง
- งานยาวที่มี `job_id` และ supervisor, workspace ที่ OS บังคับขอบเขต, การแยก staging สำหรับ publish และ task board สำหรับสื่อสารและแบ่งงานอยู่ในรอบต่อไป `exec.run` เดิมยังมีเพดาน 10 นาที ส่วนการจอง desktop ในรอบนี้ไม่มีเวลาหมดอายุ
- รูปแบบสถานะปัจจุบันใช้ JSON แบบ atomic ตาม `fsutil` ของ Connect เพราะมี coordinator ใน process เดียว ทบทวนการย้ายไป SQLite เมื่อเพิ่ม durable jobs และ task coordination เต็มรูปแบบ คิว pilot เก็บลำดับเดิมและให้เจ้าของจัดการ head entry ที่ขาดการติดต่อ

แบบเป้าหมายระยะถัดไปอยู่ใน [แผน Multi-Agent Access](MULTI_AGENT_ACCESS_PLAN.md)
