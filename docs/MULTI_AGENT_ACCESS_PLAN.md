# แผน Multi-Agent Access สำหรับ Synapta Connect

เอกสารนี้เสนอวิธีให้หลาย agent ทำงานบนเครื่องเดียวกัน แบ่งงาน ส่งต่องาน และใช้ทรัพยากรร่วมกันได้ โดยเจ้าของเครื่องมองเห็นว่าใครทำอะไรและหยุดการใช้งานได้ ตรวจ source ใน Synapta Connect ที่ `6e3c342` และตรวจเส้นทาง client ใน checkout ของ SynaptaCode แบบอ่านอย่างเดียว

โค้ด pilot ที่ Codex พัฒนาต่อจากแผนนี้อยู่ใน [บันทึกรุ่น 0.3.21](CODEX_MULTI_AGENT_0.3.21.md) ซึ่งระบุพฤติกรรมและขอบเขตของรุ่นที่ลงมือทำจริง

งานยาว พื้นที่ทำงาน และกระดานส่งต่ออยู่ใน [บันทึกรุ่น 0.3.22](CODEX_MULTI_AGENT_0.3.22.md)

**หลักของแบบนี้** ให้งานทำต่อได้ยาวตามจริง จองเฉพาะสิ่งที่กำลังใช้ร่วมกัน และส่งต่อเมื่อจบขั้น ตัวอย่างเช่น A รันงาน build หลายชั่วโมงใน workspace ของตัวเอง ขณะเดียวกัน B ใช้จอ และ C ทดสอบอีก workspace ได้ ถ้า A หลุดจากเครือข่าย งาน build ยังอยู่กับเครื่องปลายทางและ A กลับมาดูผลเดิมได้ การจองสิ้นสุดเมื่อขั้นนั้นจบโดย Host ยืนยันผลแล้ว ผู้ถือคืนสิทธิ์หรือส่งต่อ หรือเจ้าของเครื่องสั่งรับช่วงหรือเพิกถอน อายุของงานและการจองไม่ขึ้นกับเวลา

สถานะการตรวจเป็นการอ่าน source และชุดทดสอบที่มีอยู่ การทดสอบบนเครื่องปลายทางและการวัดค่าความจุอยู่ในรอบ pilot

## 1. สิ่งที่มีอยู่แล้ว

| จุดที่ตรวจ | พฤติกรรมที่พบ | ผลต่อ multi-agent |
| --- | --- | --- |
| การยืนยันตัวตนที่ Host | mTLS ผูกการเชื่อมต่อกับ public key ของ client ที่จับคู่ `Ctx.session_id` ของ RPC ใช้ ID ของ client นี้ ส่วน `WsCtx` มี PTY registry แยกตาม WebSocket | หลาย connection ทำงานพร้อมกันได้ แต่ agent หลายตัวที่ผ่าน SynaptaCode instance เดียวกันใช้ client identity ร่วมกันที่ Host จึงยังไม่สามารถเพิกถอนราย run ที่ Host ได้ [auth.rs](../backend/src/auth.rs#L293) · [http.rs](../backend/src/http.rs#L94) · [api.rs](../backend/src/api.rs#L16) |
| สิทธิ์และคิว input ที่ SynaptaCode | `ConnectPolicy` ตรวจระดับ `off`, `view`, `command`, `control` ตามอุปกรณ์และตัวตน `ConnectHub` แยก input token ตาม agent + session หรือ Syn + task ส่วน Dot ใช้ key ID `InputLock` จัดคิวภายใน hub เดียวและปล่อยสิทธิ์หลังเงียบ 60 วินาที | ใช้สิทธิ์และ UI เดิมเป็นจุดเริ่มต้น ให้ managed mode แสดงสถานะการจองจาก Host และใช้ตัวจับเวลาเดิมเฉพาะเส้นทาง legacy ดู `server/src/connect/ConnectPolicy.ts`, `ConnectHub.ts` และ `InputLock.ts` ใน SynaptaCode |
| หน้าจอและ input ที่ Host | `api::dispatch` ส่ง `screen.*` / `input.*` เข้า `Display` ซึ่งตรวจสวิตช์รวมและเลือก local หรือ helper มี HTTP stream แยกจาก RPC โหมด Service ใช้ snapshot | ควรจอง input เป็นราย desktop session และตรวจตรงจุดฉีด input แม้ผู้ใช้เปิดหลายหน้าต่าง ส่วนการดูภาพเปิดร่วมกันตามสิทธิ์และโควตา [api.rs](../backend/src/api.rs#L64) · [display.rs](../backend/src/display.rs#L136) · [http.rs](../backend/src/http.rs#L335) |
| Shell และ PTY | คำสั่งอาจรันด้วยบัญชีเจ้าของผ่าน helper, บัญชี service หรือสิทธิ์ administrator ตาม mode และ settings PTY ผูกกับ WebSocket และ `exec.run` มีเพดาน timeout 10 นาที | งานยาวต้องมี managed job ที่ Host ดูแลตาม `job_id` และเชื่อมกลับมาดูผลได้ มีทะเบียน operation และตรวจว่าคำสั่งเดิมหยุดจริงก่อนส่งทรัพยากรให้รายถัดไป [exec.rs](../backend/src/exec.rs#L9) · [run_as.rs](../backend/src/run_as.rs#L39) · [http.rs](../backend/src/http.rs#L235) |
| การรับส่งไฟล์ | `claim_target` กัน upload ปลายทางเดียวกันเมื่อส่ง `operation_id` ทั้งคู่ เส้นทาง chunk, finish และ abort ยังอยู่คนละ handler จาก file download และบางคำสั่ง RPC | นำระบบ chunk/resume เดิมมาใช้ต่อ โดยให้ทุกขั้นผูกกับผู้เริ่มงานและทรัพยากรเดียวกัน ก่อน publish ต้องตรวจเงื่อนไขของปลายทางอีกครั้ง [transfer.rs](../backend/src/transfer.rs#L260) · [transfer.rs](../backend/src/transfer.rs#L464) · [http.rs](../backend/src/http.rs#L310) |
| Owner และ Portable | Owner panel เพิกถอน pairing และสั่ง `kill-all` ได้ โดย `kill-all` ตัด connection ที่มีอยู่และอุปกรณ์ที่ยังจับคู่สามารถเชื่อมใหม่ได้ Portable มี controller เดียวที่ต้องคง WebSocket ไว้ | โหมดหลาย agent ต้องมี Owner Pause ที่ปิดการรับงานจนกด Resume แยกจากการตัด connection ใช้ Service/Console เป็นเป้าหมายรุ่นแรกของแผน [local.rs](../backend/src/local.rs#L366) · [API.md](API.md#synapta-connect-portable) |

## 2. สถาปัตยกรรมที่เสนอ

```mermaid
flowchart LR
  A[Agent A] --> S[SynaptaCode task board and tool runtime]
  B[Agent B] --> S
  C[Other paired client] --> H[Connect Host policy and resource coordinator]
  S --> H
  P[Owner Panel] --> H
  H --> D[Desktop and helper]
  H --> W[Workspace runner and terminals]
  H --> F[File transfer and maintenance]
  H --> S
```

**Synapta Connect Host** ตัดสินว่าใครทำอะไรกับทรัพยากรบนเครื่องได้ รับผิดชอบสิทธิ์ การจอง คิว การยกเลิก และการบังคับที่จุดสั่งงาน การขอทรัพยากรเดียวกันจาก SynaptaCode สองเครื่องจึงใช้คิวเดียวกันที่ Host

**SynaptaCode** จัดการเป้าหมายและ task board ให้ agent แบ่งงาน ส่ง artifact และส่งต่องาน พร้อมแปลงผลจาก Host เป็นข้อความที่ agent ตัดสินใจต่อได้ ใน pilot ให้ task board อยู่ใน SynaptaCode instance ที่สร้างงาน การทำงานข้าม instance บน Host เดียวกันยังใช้คิวจองร่วมกันได้ ส่วน task board ข้าม instance เป็นงานต่อยอดเมื่อมีผู้ใช้ต้องการ

### ตัวตนและสิทธิ์

- `controller_id` คือ ID ของ mTLS client ที่จับคู่ `actor_id` คือตัวตนเสถียรที่ runtime รับรอง เช่น agent profile หรือ Dot key `run_id` คือรอบทำงานที่ runtime สร้าง และ `access_session_id` คือ ID ที่ Host ออกให้หลังตรวจสิทธิ์ ใช้ session เดียวผ่าน HTTP/WS เพื่อให้ reconnect ได้ตามเงื่อนไข
- เปิด delegated session ได้จาก controller ที่เจ้าของ Host กำหนดเป็น trusted broker เท่านั้น ให้ SynaptaCode สร้าง actor จาก authenticated request context เดิม และให้ Host ผูก actor/run กับ controller ที่ยืนยันด้วย mTLS คำขอจาก model มีเฉพาะข้อมูลที่ต้องใช้ทำงาน ส่วน runtime ถือ session handle และแนบให้เอง client แบบเรียกตรงใช้ principal ของ pairing ตัวเอง
- Effective permission คือส่วนที่ตรงกันระหว่างเพดานของ controller, grant ที่เจ้าของ Host อนุมัติให้ actor, ขอบเขต run/workspace และสวิตช์เครื่อง ตรวจอีกครั้งตอนเริ่ม side effect สิทธิ์แยกเป็นดูจอ, ควบคุมจอ, อ่านไฟล์, publish ไฟล์, รันงานใน workspace และบำรุงรักษา แต่ละ agent ขอจองได้ตามสิทธิ์ตัวเอง เมื่อส่งต่องาน Host ตรวจสิทธิ์ของผู้รับก่อนโอนการจอง
- `admin`, update และ SDP OTA อยู่ใน scope บำรุงรักษา เจ้าของอนุมัติตามชนิดงาน การยกเลิก grant หรือ Pause ต้องหยุดรับคำขอใหม่ ยกเลิกคิว ส่ง cancel ไปไล่ปิด stream, PTY, transfer และ process ที่ระบบจัดการ แล้วแสดงสถานะ `draining` หรือ `needs_recovery` จนยืนยันผลได้

### วิธีแบ่งทรัพยากร

| ทรัพยากร | กติกา | จุดที่ต้องบังคับ |
| --- | --- | --- |
| Desktop | จอง input แบบ exclusive ต่อ OS desktop session รวมโฟกัส เมาส์ และคีย์บอร์ดทุกจอ ผู้มีสิทธิ์ดูภาพเปิดพร้อมกันได้ | Serialize input ที่จุดฉีด หลังรับช่วงหรือกลับมาต่อให้ใช้ภาพใหม่ ผูก `frame_id` กับการจองรุ่นปัจจุบันและ display target หากภาพหรือบริบทเปลี่ยนให้ขอภาพใหม่ การจองยังเป็นของเดิม เจ้าของเครื่องเลือก Take Over หรือ Pause ได้ |
| Shell / PTY | แบ่ง workspace ต่อ task จำกัดจำนวน process, RAM/CPU และ disk ตามที่ runner รองรับ จัดพอร์ตสำหรับงานทดสอบจาก pool งานยาวรันเป็น managed job และใช้ ID เดิมเพื่อดูสถานะหรือกลับมาอ่าน output | Managed runner ใช้บัญชี/ACL หรือ sandbox ที่ผ่านการทดสอบตาม platform ส่วน `cwd` และ Git worktree ช่วยแยกไฟล์งาน Git ออกจากกัน กรณีต้องใช้ shell สิทธิ์เต็ม ให้เจ้าของอนุมัติเป็น maintenance แบบ exclusive และหยุด managed jobs ที่ใช้เครื่องร่วมก่อนเริ่ม [Git worktree](https://git-scm.com/docs/git-worktree) |
| ไฟล์และ artifact | อ่าน artifact ที่ publish แล้วพร้อมกันได้ แต่ละงาน upload ไปยัง staging ของตัวเองและจองปลายทางเฉพาะตอน publish สำหรับไฟล์ทำงานให้แบ่ง workspace กัน | ทุก chunk/finish/abort ต้องอยู่ใน run ที่เป็นเจ้าของและผ่าน policy ผูก resume กับ owner + operation + path + metadata การ publish ใช้ atomic commit ภายใน volume เดียว ตรวจ expected revision หรือเงื่อนไข create-only เพื่อกันทับงานของ writer ที่ใช้ระบบเดียวกัน ตรวจ path/alias ตาม OS และจำกัดโควตา staging |
| บำรุงรักษา | อัปเดต Connect เป็น maintenance ทั้ง Host งาน flash firmware จองตามอุปกรณ์และกันซ้อนกับ maintenance ทั้ง Host | ใช้กลไก busy ของ update/OTA เดิมร่วมกับ coordinator รอ managed jobs ที่เกี่ยวข้องยืนยันว่าปิดแล้ว บันทึก `outcome_unknown` หากอุปกรณ์เริ่มเปลี่ยนสถานะไปแล้วแต่ตอบกลับไม่ครบ |

ขอบเขตการรับประกันใช้กับ effect ที่ Connect จัดการและตรวจได้ โปรแกรมที่เจ้าของเปิดเองหรือระบบอื่นยังอาจเปลี่ยนโฟกัส แก้ไฟล์ หรือจองพอร์ตได้ ให้หยุด input เมื่อบริบทเปลี่ยนและรายงาน conflict เมื่อ publish เจอ revision ใหม่ งานที่ต้องควบคุม GUI สองชุดพร้อมกันต้องใช้ OS session หรือ VM ที่แยกกันและรองรับจริง สำหรับ Windows ให้ตรวจ semantics ของ input stream และ Job Object ตามรุ่นที่รองรับ [Microsoft SendInput](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-sendinput) · [Microsoft Job Objects](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects)

## 3. การจอง คิว และงานระยะยาว

เพิ่ม coordinator **หนึ่งตัวต่อ Host** ใน `AppState` วางจุดตรวจร่วมกันสำหรับ `api::dispatch`, HTTP file/stream handlers และ helper executor เก็บผู้ถือการจอง คิวที่ยังรอ run ที่ผูกกับการจอง สถานะ Pause และทะเบียนงานลง local SQLite เปลี่ยนสถานะการจองและคิวในธุรกรรมเดียวกัน ใช้ `host_epoch` ใหม่ทุกครั้งที่เริ่ม Host และกำหนด retention สำหรับประวัติของงานที่ปิดแล้ว

- `resource_key` ออกโดย Host เช่น `desktop:<os_session>`, `workspace:<id>`, `file:<resolved_target>`, `board:<id>` หรือ `host:maintenance` ระยะแรกขอทีละ resource ถ้างานต้องใช้หลายอย่างให้แบ่งเป็นขั้นและปล่อยทรัพยากรก่อนรอขั้นถัดไป
- `resource.acquire` คืนการจองหรือ `queue_ticket` ได้ทันที คิว FIFO ต่อ resource มีขนาดจำกัด แจ้งลำดับคิวและสถานะผู้ถือ ผู้รอเลือกทำงานอื่นหรือยกเลิกคิวได้ ผู้ถือรับคำขอส่งต่อและเลือกคืนเมื่อจบขั้น เมื่อทรัพยากรว่าง Host เลือกรายแรกที่เชื่อมต่อและแสดงว่าพร้อมรับ รายที่ออฟไลน์หรือพักคิวยังมี ticket และกลับมาเข้าคิวพร้อมรับได้ ผู้รับช่วงแบบเจาะจงยืนยันผ่าน `resource.accept` ก่อน Host โอนการจอง
- การจองผูกกับตัวตนที่ยืนยันแล้ว, `run_id` และ `resource_key` ขณะที่คำสั่งผูกกับ `host_epoch` และ generation ของการจองปัจจุบัน ตรวจ generation ตอนรับคำขอและก่อน executor ทำ effect เมื่อส่งต่อหรือ Take Over ให้ปิดรับคำสั่งจากผู้ถือเดิม ยกเลิกคำสั่งที่รอ และรอคำสั่งที่เริ่มแล้วถึงจุดหยุดที่ปลอดภัย จากนั้นเพิ่ม generation และเปิดให้ผู้ถือใหม่เริ่มได้ หากยังยืนยันจุดหยุดไม่ได้ให้แสดง `needs_recovery` จนตรวจสอบเสร็จ
- ถ้าช่องทางสื่อสารหลุดให้แสดงผู้ถือเป็น `disconnected` งานเบื้องหลังที่ Host ดูแลยังรันต่อได้ agent เดิมกลับมาใช้ตัวตนและ `run_id` เดิมเพื่อดูงานหรือขอกลับเข้าควบคุม ถ้าผู้ถือค้างอยู่และมีคนรอ ให้ runtime แจ้งเจ้าของเครื่องเพื่อเลือกติดตาม คืนสิทธิ์ หรือ Take Over การหลุดหรือขาดสัญญาณใช้บอกสถานะการติดต่อเท่านั้น
- งานยาวใช้ `job.start` แล้วได้ `job_id` ทันที ให้ Host-side supervisor เก็บสถานะ checkpoint และ output แบบอ่านต่อได้ แยกอายุของ process จาก HTTP/WS ก่อนออกจากรุ่น pilot ต้องทดสอบว่าการตัด client ไม่หยุดงาน เมื่อ Host restart ให้เทียบ job ที่บันทึกไว้กับ supervisor ถ้า process ยังยืนยันได้ให้กลับมาติดตามตัวเดิม ถ้าเครื่อง reboot และ process หยุด ให้แสดง `interrupted` และเปิดให้ผู้รับผิดชอบเริ่มต่อจาก checkpoint ที่มี ถ้าสถานะไม่ชัดเจนให้รอตรวจสอบก่อนปล่อยทรัพยากร
- `operation_id` ผูกกับ actor/run, operation และ payload เดิม บันทึกการรับงานก่อนส่งให้ executor คำขอซ้ำคืนสถานะงานเดิม หาก payload เปลี่ยนให้ปฏิเสธ หากผลข้างเคียงอาจเกิดขึ้นแล้วให้คืน `OUTCOME_UNKNOWN` และตรวจผลจริงก่อนตัดสินใจสั่งซ้ำ เช่น การคลิก การรันคำสั่ง หรือ publish

| API ที่เสนอ | หน้าที่ |
| --- | --- |
| `access.capabilities`, `access.open`, `access.close` | รู้ว่า Host รองรับอะไร เปิดหรือกลับเข้าถึง run ที่ผูกกับ pairing และ actor ปิด run ผ่านคำขอชัดเจนหลังจบงาน |
| `resource.acquire`, `resource.accept`, `resource.release`, `resource.status`, `resource.cancel_wait` | จอง ยืนยันรับช่วง คืนสิทธิ์ เช็กสถานะ หรือออกจากคิว |
| `job.start`, `job.status`, `job.output`, `job.cancel` | เริ่มงานยาว ติดตามสถานะ อ่าน output ต่อจากตำแหน่งเดิม และขอหยุด |
| `operation.status`, `operation.cancel` | ดูผลและขอหยุดงานตาม operation ID ที่ Host ผูกกับ session ผู้เรียก |
| WS `resource.changed`, `job.changed`, `operation.changed` | แจ้งการจอง การส่งต่อ และผลการทำงาน กลับมาสอบทานจากสถานะที่ Host เก็บไว้ได้ |

ใช้ error ที่ runtime แปลความหมายได้ เช่น `PERMISSION_DENIED`, `RESOURCE_BUSY`, `CONTROL_CHANGED`, `STALE_FRAME`, `REVISION_CONFLICT`, `HOST_PAUSED` และ `OUTCOME_UNKNOWN` ให้ Owner Panel เห็นว่าใครถืออะไร กำลังทำงานหรือขาดการติดต่อ ใครรอ และเจ้าของจะคืนหรือรับช่วงได้ที่ไหน บันทึกเฉพาะ metadata ที่จำเป็น เช่น actor, run, resource, operation และ outcome ทบทวนจุด log คำสั่งเดิมใน `exec.rs` ก่อนเปิดใช้กับหลาย agent [exec.rs](../backend/src/exec.rs#L88)

## 4. AI Engineering และการแบ่งงาน

ใช้ task board เป็น state ที่ทุก agent อ้างอิงได้ เริ่มจากข้อมูล `task_id`, `goal`, `depends_on`, `assignee`, `required_resources`, `expected_output`, `budget`, `status`, `revision` และ `artifact_refs` สถานะหลักคือ `ready → claimed → running → review → done` และมี `blocked`, `cancelled` สำหรับรอหรือยกเลิก การ claim ใช้ revision check แบบ atomic เพื่อให้ผู้ชนะมีรายเดียว ส่วนข้อความอธิบายเก็บเป็น event ที่จำกัดเฉพาะสมาชิก run

| บทบาท | งานรับผิดชอบ |
| --- | --- |
| Planner | แตกเป้าหมายเป็นงานย่อยและ dependency ระบุ workspace, สิทธิ์และผลลัพธ์ที่ต้องส่ง แล้วสั่ง parallel เฉพาะกลุ่มที่ทรัพยากรเข้ากันได้ |
| Worker | Claim งานผ่าน tool แล้วจองเฉพาะทรัพยากรที่กำลังใช้ คืนสิทธิ์เมื่อจบขั้น แนบผลทดสอบ, artifact และสิ่งที่ทำค้างไว้ |
| Reviewer / Integrator | ตรวจ artifact และผลทดสอบ อ่านหรือทดสอบจากพื้นที่ของตัวเอง จากนั้น publish ผ่านงาน integration ที่มี single writer และตรวจ revision ก่อน commit |

เริ่มด้วย task tools `task.list`, `task.claim`, `task.report`, `task.handoff` ใช้ event ที่ runtime บันทึกว่าใครส่งจริง เช่น `handoff_requested`, `handoff_accepted`, `artifact_published`, `task_blocked` และ `task_completed` ข้อความ handoff ระบุสิ่งที่เสร็จแล้ว, artifact/revision, ขั้นถัดไป, ทรัพยากรที่ต้องขอ และข้อจำกัดหรือความไม่แน่ใจ ให้ผู้รับยืนยันผ่าน tool แล้วค่อย claim และขอจองในนามของตัวเอง จำกัดการอ่าน event และ artifact ตามสมาชิก run และสิทธิ์ของข้อมูลปลายทาง

ถ้า worker ขาดการติดต่อ ให้ runtime ตรวจ `job_id` กับ Host หากงานกำลังรันให้ติดตามต่อ ถ้าต้องเปลี่ยนคนรับผิดชอบ ให้ผู้ถือยืนยันส่งต่อหรือเจ้าของเครื่องอนุมัติรับช่วง แล้วให้ผู้รับอ่าน checkpoint และสถานะเดิมก่อนเริ่มงานเพิ่ม งานที่ผลยังไม่ทราบให้ค้างที่ `blocked` พร้อมผู้รับผิดชอบตรวจสอบผล หากสองเครื่องใช้ทรัพยากรภายนอกเดียวกัน เช่น database ทดสอบ ให้แยก namespace ต่อ task หรือกำหนดเจ้าของทรัพยากรจาก workflow เดียวกัน

เมื่อเจอ `RESOURCE_BUSY` ให้ runtime รอ event จาก ticket หรือให้ agent พักคิวและทำ task ที่พร้อม เมื่อ `CONTROL_CHANGED` ให้หยุด action และอ่านสถานะใหม่ เมื่อ `STALE_FRAME` ให้ถ่ายภาพใหม่ก่อนส่ง action เมื่อ `REVISION_CONFLICT` ให้ integrator ตรวจงานของทั้งสองฝ่าย เมื่อ `OUTCOME_UNKNOWN` ให้ตรวจผลจริงก่อนตัดสินใจต่อ ใช้ runtime รอ event และติดตามสถานะงาน จำกัดจำนวน retries, tool calls และการ handoff วนตามงบของ workflow แล้วเก็บ checkpoint หากต้องพัก agent

**ตัวอย่าง pilot** ให้ A รัน build ยาวใน workspace ของตัวเอง B จอง desktop เพื่อทดสอบ UI และ C รันทดสอบ backend ในอีก workspace ระหว่าง build A หลุดจากเครือข่ายได้และกลับมาติดตาม `job_id` เดิม เมื่อ B ใช้ desktop เสร็จ B คืนสิทธิ์พร้อมส่งผลทดสอบให้ C หาก C ต้องกดต่อให้ขอจองและจับภาพใหม่ก่อน ส่วนการรวมผลใช้ artifact ของทั้งสามและ publish ครั้งเดียวจาก revision ที่ตรวจแล้ว

## 5. ลำดับการพัฒนาและเงื่อนไขส่งมอบ

| รอบ | Software Engineering | AI Engineering | เกณฑ์ผ่าน |
| --- | --- | --- | --- |
| 0. ทำ baseline | ใช้ test harness เดิมเพิ่มสอง pairing, สอง WS และ mock helper ระบุทุก route ที่ทำ side effect รวมไฟล์และ stream | เก็บ workflow สาม agent และผลคาดหวังสำหรับ replay | มี route/policy matrix และวัดพฤติกรรมเดิมได้ทั้ง client ที่เรียกตรงและ SynaptaCode |
| 1. สิทธิ์งานและการจอง desktop ที่ Host | เพิ่ม access session, คิว, การจองที่เก็บข้าม restart และ Owner Pause/Take Over ต่อ API และ helper แล้วให้ SynaptaCode รับสถานะจาก Host | ต่อ structured tool errors, wait ticket, การส่งต่อและ fresh-frame recovery ให้ workflow เดิม | client คนละ pairing และคนละ SynaptaCode hub แข่งกันได้ผู้ควบคุมรายเดียว ผู้มีสิทธิ์ดูยังดูพร้อมกันได้ คำสั่งจากผู้ถือเดิมหยุดหลัง handoff |
| 2. งานยาว Workspace และไฟล์ | ทำ managed job runner บน Windows เป็น platform แรก ให้ job เดินต่อขณะ client หลุด ผูกไฟล์และงานกับ run แยก workspace และโควตา ทำ managed upload ที่ค้างได้ตามการจองและตัดการยึดปลายทางด้วยเวลาเงียบ เพิ่ม publish revision check | ให้ Planner ใส่ workspace และ artifact ใน task contract ให้ Worker กลับมาติดตาม `job_id` เดิม เพิ่ม integration role | งานรันเกินเพดาน `exec.run` เดิมได้และต่อกลับมาดูผลเดิมได้ A/B รันพร้อมกันและได้ artifact ครบ การ publish แข่งกันคืน conflict ให้ผู้แพ้ |
| 3. Task board และ pilot | เพิ่ม task records, event cursor, owner dashboard และแผน rollout ต่อ Host | เปิด claim/handoff/review ประเมินการชนกัน งานซ้ำ คุณภาพ handoff และการฟื้นจาก error | ทำ workflow สาม agent ครบ ผ่านเหตุการณ์ disconnect, restart และ takeover เจ้าของดูย้อนหลังและหยุดได้จาก panel |

เปิดกับ Host ทดสอบก่อนด้วย opt-in managed mode ให้ client ใหม่ negotiate ผ่าน `access.capabilities` และแสดงเส้นทางที่รองรับ Host ที่เปิด managed mode ต้องตรวจทุก mutating path ทั้ง HTTP, WS, helper, direct clients และทางบำรุงรักษา ให้ client เก่าใช้ policy ที่เจ้าของกำหนดชัดเจน เช่น view-only หรือ single-controller compatibility ที่ใช้ coordinator เดียวกัน ถ้าต้องกลับโหมดเดิมให้ Pause และรอ drain ก่อนค่อยเปลี่ยนการตั้งค่า Portable คงรูปแบบ controller เดียวใน pilot ส่วน platform อื่นเปิด managed runner หลังตรวจการแยกบัญชีและการหยุดงานผ่านชุดทดสอบเดียวกัน

### Acceptance tests

- **การแข่งขัน** ให้สอง client เริ่มพร้อมกัน ใช้ barrier ใน test ยืนยันว่า input grant และ file publish มีผู้ชนะรายเดียว งานคนละ workspace และคนละไฟล์เดินพร้อมกันได้ ทดสอบ FIFO สำหรับผู้พร้อมรับ การพักคิวและการยกเลิกคิว
- **งานยาวและการกลับมาต่อ** ให้ managed job รันเกินเพดาน `exec.run` เดิม ตัด client ระหว่างงานแล้วกลับมาดู `job_id` และ output เดิม ทดสอบจองจอค้างขณะพัก แล้วตรวจว่าผู้ถือยังมีสิทธิ์หลังผ่านช่วง idle เดิม ทดสอบ helper restart, Host restart และเครื่อง reboot ว่าเห็นสถานะตรงตามที่ supervisor ยืนยันได้
- **รับช่วงและหยุดงาน** ทดสอบ owner takeover ขณะมีคำสั่งค้าง ตรวจว่าคำสั่งเดิมหยุดและคำสั่งในคิวถูกทิ้งก่อนให้คนถัดไปเริ่ม งานที่ยังหยุดไม่ได้อยู่ใน `needs_recovery` และงานที่ตอบกลับไม่ครบได้สถานะที่บอกวิธีตรวจต่อ
- **สิทธิ์** ทดสอบ agent สอง run หลัง mTLS identity เดียวกันและ client ต่าง pairing ตรวจ scope ที่ถูกลดลงกลางงาน, PTY/transfer ownership, stream หลัง revoke, local Pause และทุกช่องที่เข้าถึง effect เดียวกัน
- **การทำงานของ agent** เล่น workflow เดิมทั้งแบบไม่มีเหตุขัดข้องและแบบบังคับ busy, stale frame, revision conflict หรือ outcome unknown วัด duplicate work, lock hold time, p95 wait, handoff completion และคะแนนความครบของ artifact เทียบ baseline ก่อนกำหนด SLA

ต่อยอดจาก [backend/tests/api.rs](../backend/tests/api.rs) ที่มีการทดสอบ pairing/revoke, timeout, PTY cleanup และ upload conflict อยู่แล้ว เกณฑ์ก่อนเปิดหลาย agent คือ **งานยาวทำต่อได้เมื่อ agent หลุด คำสั่งจากผู้ถือเดิมหยุดก่อนส่งต่อ การ publish แข่งกันแจ้ง conflict และ Owner Pause ปิดรับงานได้จนสั่ง Resume** ใน acceptance suite
