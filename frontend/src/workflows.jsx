import { useEffect, useRef, useState } from 'react';
import { ArrowRightLeft, ClipboardList, FolderGit2, Plus, Square, Trash2 } from 'lucide-react';
import { formatDate, routes } from './api';
import { Button, Card, CopyButton, Field, SectionTitle, Status } from './ui';

const stages = {
  ready: ['พร้อมรับ', 'neutral'], running: ['กำลังทำ', 'good'], handoff: ['รอรับช่วง', 'warn'],
  review: ['รอตรวจ', 'warn'], done: ['เสร็จแล้ว', 'good'],
};
const phases = {
  starting: ['กำลังเริ่ม', 'neutral'], running: ['กำลังรัน', 'good'], succeeded: ['สำเร็จ', 'good'],
  cancel_requested: ['กำลังหยุด', 'warn'], cancelled: ['ยกเลิกแล้ว', 'neutral'], failed: ['จบด้วยข้อผิดพลาด', 'warn'],
  interrupted: ['ต้องตรวจว่างานเดิมหยุดแล้ว', 'warn'], recovered: ['ตรวจแล้ว', 'neutral'], needs_recovery: ['อ่านสถานะไม่ได้', 'warn'],
};
const active = ['starting', 'running', 'cancel_requested', 'interrupted', 'needs_recovery'];

function JobRow({ job, members, disabled, manage, confirm }) {
  const phase = job.status?.phase || 'needs_recovery';
  const [label, tone] = phases[phase] || phases.needs_recovery;
  return <li className="flex flex-wrap items-center gap-x-2 gap-y-1 border-t border-line py-2 text-sm">
    <span className="font-mono text-muted" title={job.id}>{job.id.slice(0, 8)}</span>
    <span>{members[job.actor] || 'Agent'}</span>
    <Status tone={tone}>{label}</Status>
    <span className="text-muted">{formatDate(job.created_at)}{job.status?.run_as && ` · บัญชี ${job.status.run_as}`}</span>
    {['starting', 'running'].includes(phase) && <Button icon={Square} disabled={disabled}
      onClick={() => confirm({ title: 'หยุดงาน', text: 'Worker จะหยุดคำสั่งและเก็บผลที่ได้ไว้', label: 'หยุดงาน', danger: true,
        run: () => manage({ action: 'cancel_job', job_id: job.id }) })}>หยุดงาน</Button>}
    {phase === 'interrupted' && <Button disabled={disabled}
      onClick={() => confirm({ title: 'ยืนยันว่างานเดิมหยุดแล้ว', text: 'กดเมื่อคุณตรวจเครื่องปลายทางแล้วว่าคำสั่งเดิมหยุดจริง พื้นที่งานจะพร้อมให้ agent ใช้ต่อ', label: 'ยืนยัน', danger: true,
        run: () => manage({ action: 'recover_job', job_id: job.id }) })}>ยืนยันการกู้คืน</Button>}
    {job.status?.error && <p className="w-full break-words text-muted">{job.status.error}</p>}
  </li>;
}

export function Workflows({ load, action, disabled, confirm, notify }) {
  const [state, setState] = useState({ boards: [], loading: true, error: false });
  const [selected, setSelected] = useState('');
  const [title, setTitle] = useState('');
  const [source, setSource] = useState('');
  const reload = useRef(null);

  useEffect(() => {
    const controller = new AbortController();
    let running = false;
    async function refresh() {
      if (running || controller.signal.aborted) return;
      running = true;
      try {
        const result = await load(controller.signal);
        if (!controller.signal.aborted) setState({ boards: result.boards || [], loading: false, error: false });
      } catch {
        if (!controller.signal.aborted) setState(current => ({ ...current, loading: false, error: true }));
      } finally { running = false; }
    }
    reload.current = refresh;
    refresh();
    const timer = setInterval(() => { if (!document.hidden) refresh(); }, 3000);
    document.addEventListener('visibilitychange', refresh);
    return () => { controller.abort(); clearInterval(timer); document.removeEventListener('visibilitychange', refresh); };
  }, [load]);

  async function manage(body) {
    const result = await action(routes.workflow, 'POST', body);
    if (result) await reload.current?.();
    return result;
  }

  const board = state.boards.find(board => board.id === selected) || state.boards[0];
  const members = Object.fromEntries((board?.members || []).map(member => [member.id, member.label]));
  const jobs = board?.jobs || [];
  const running = jobs.filter(job => active.includes(job.status?.phase)).length;
  return <Card className="xl:col-span-2">
    <SectionTitle icon={ClipboardList} description="แบ่งงาน ส่งต่อ และติดตามคำสั่งที่รันบนเครื่องนี้">กระดานงานร่วมกัน</SectionTitle>
    {state.loading && <p role="status" className="text-sm text-muted">กำลังอ่านกระดานงาน</p>}
    {state.error && <p role="status" className="mb-3 text-sm text-muted">อ่านสถานะล่าสุดไม่ได้</p>}
    <div className="grid items-start gap-3 lg:grid-cols-[minmax(0,1fr)_minmax(18rem,.65fr)]">
      <div className="min-w-0">
        {board ? <>
          <Field label="เลือกกระดาน"><select value={board.id} onChange={event => setSelected(event.target.value)}
            className="min-h-11 w-full rounded-lg border border-line bg-panel px-3">
            {state.boards.map(entry => <option value={entry.id} key={entry.id}>{entry.title}</option>)}
          </select></Field>
          <div className="mt-3 flex flex-wrap items-center gap-2">
            <Status tone={running ? 'good' : 'neutral'}>{running} งานที่กำลังรันหรือรอตรวจ</Status>
            <Status>{board.members.length} Agent</Status>
          </div>
          <ul className="mt-3 space-y-2" aria-label="รายการงาน">
            {board.tasks.map(task => {
              const [label, tone] = stages[task.stage];
              const taskJobs = jobs.filter(job => job.task_id === task.id).sort((a, b) => b.created_at - a.created_at);
              return <li key={task.id} className="inset rounded-xl p-3 sm:p-4">
                <div className="flex flex-wrap items-start justify-between gap-2">
                  <div className="min-w-0"><p className="font-semibold [overflow-wrap:anywhere]">{task.title}</p>
                    {task.assignee && <p className="text-sm text-muted">{members[task.assignee] || 'Agent'} {task.handoff_to && `→ ${members[task.handoff_to] || 'Agent'}`}</p>}
                  </div>
                  <Status tone={tone}>{label}</Status>
                </div>
                {task.note && <p className="mt-2 whitespace-pre-wrap text-sm [overflow-wrap:anywhere]">{task.note}</p>}
                {!!task.artifacts.length && <p className="mt-2 text-sm text-muted [overflow-wrap:anywhere]">ไฟล์ส่งมอบ {task.artifacts.map(item => item.name).join(' · ')}</p>}
                {!!taskJobs.length && <ul className="mt-2" aria-label="งานที่รันบนเครื่อง">
                  {taskJobs.map(job => <JobRow key={job.id} job={job} members={members} disabled={disabled} manage={manage} confirm={confirm} />)}
                </ul>}
                {task.stage === 'review' && <div className="mt-2 flex flex-wrap gap-2">
                  <Button variant="primary" disabled={disabled} onClick={() => manage({ action: 'review_task', board_id: board.id, task_id: task.id, revision: task.revision, accepted: true })}>รับผล</Button>
                  <Button disabled={disabled} onClick={() => manage({ action: 'review_task', board_id: board.id, task_id: task.id, revision: task.revision, accepted: false })}>ส่งกลับให้แก้</Button>
                </div>}
                {task.stage !== 'ready' && task.stage !== 'done' && task.stage !== 'review' && !taskJobs.some(job => active.includes(job.status?.phase)) && <div className="mt-2"><Button disabled={disabled} icon={ArrowRightLeft}
                  onClick={() => confirm({ title: 'เปิดงานให้รับใหม่', text: 'งานจะกลับเข้าคิวพร้อมไฟล์และผลเดิม', label: 'เปิดงานให้รับใหม่', danger: true,
                    run: () => manage({ action: 'reset_task', board_id: board.id, task_id: task.id, revision: task.revision }) })}>เปิดงานให้รับใหม่</Button></div>}
              </li>;
            })}
          </ul>
          {!board.tasks.length && <p className="mt-3 text-sm text-muted">ส่งรหัสเข้ากระดานให้ Agent เพื่อเริ่มแบ่งงาน</p>}
        </> : !state.loading && <p className="inset rounded-xl p-4 text-sm text-muted">สร้างกระดานเพื่อให้ Agent รับงานจากเครื่องนี้</p>}
      </div>
      <aside className="agent-desktop rounded-2xl p-4">
        {board && <div className="mb-4 border-b border-line pb-4">
          <p className="font-semibold">รหัสเข้ากระดาน</p>
          <div className="mt-2 flex flex-wrap items-center gap-2">
            <CopyButton text={board.invite} label="คัดลอกรหัส" onError={notify} />
            <Button disabled={disabled} onClick={() => confirm({ title: 'ออกรหัสใหม่', text: 'รหัสเดิมจะหยุดใช้ สมาชิกปัจจุบันยังทำงานต่อได้', label: 'ออกรหัสใหม่', danger: true,
              run: () => manage({ action: 'rotate_invite', board_id: board.id }) })}>ออกรหัสใหม่</Button>
          </div>
          {board.source && <p title={board.source} className="mt-2 flex gap-2 text-sm text-muted [overflow-wrap:anywhere]"><FolderGit2 size={16} className="shrink-0" aria-hidden="true" />{board.source}</p>}
          <div className="mt-3"><Button variant="danger" icon={Trash2} disabled={disabled || running > 0}
            onClick={() => confirm({ title: `ลบกระดาน ${board.title}`, text: 'พื้นที่งาน ผลลัพธ์ และไฟล์ส่งมอบทั้งหมดของกระดานนี้จะถูกลบถาวร รวมถึงงานใน Git worktree ที่ยังไม่ได้ commit', label: 'ลบกระดาน', danger: true,
              run: () => manage({ action: 'delete_board', board_id: board.id }) })}>ลบกระดาน</Button></div>
          {running > 0 && <p className="mt-1 text-sm text-muted">หยุดงานที่รันอยู่ก่อนจึงจะลบได้</p>}
        </div>}
        <form className="grid gap-3" onSubmit={async event => {
          event.preventDefault();
          const created = await manage({ action: 'create', title, source });
          if (created) { setSelected(created.id); setTitle(''); setSource(''); }
        }}>
          <Field label="ชื่อกระดานใหม่"><input value={title} onChange={event => setTitle(event.target.value)} required maxLength={120}
            className="min-h-11 w-full rounded-lg border border-line bg-panel px-3" /></Field>
          <Field label="โฟลเดอร์ Git บนเครื่องนี้ (ถ้ามี)"><input value={source} onChange={event => setSource(event.target.value)}
            className="min-h-11 w-full rounded-lg border border-line bg-panel px-3" /></Field>
          <Button type="submit" icon={Plus} variant="primary" disabled={disabled || !title.trim()}>สร้างกระดาน</Button>
        </form>
      </aside>
    </div>
  </Card>;
}
