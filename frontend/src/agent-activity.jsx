import { Activity, Bot, CirclePause, ListOrdered, Monitor, Play, ShieldCheck, UserRound } from 'lucide-react';
import { formatDate, routes } from './api';
import { Button, Card, SectionTitle, Status } from './ui';

const actionLabels = {
  agent: 'เปิดรอบงาน', exec: 'รันคำสั่ง', terminal: 'ใช้เทอร์มินัล', inspect: 'อ่านข้อมูลเครื่อง',
  file: 'จัดการไฟล์', screen: 'ดูหน้าจอ', input: 'ควบคุมหน้าจอ', maintenance: 'บำรุงรักษา', workflow: 'จัดการงานร่วมกัน',
};

function AgentRow({ agent, paused, disabled, onForget }) {
  const active = Object.entries(agent.active || {});
  const running = active.length > 0;
  const title = agent.agent || agent.client || 'Client ที่จับคู่';
  return <li className={`agent-row ${agent.holds_desktop ? 'agent-row-holder' : ''}`}>
    <span className="tile" aria-hidden="true"><Bot size={20} /></span>
    <div className="min-w-0 flex-1">
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
        <p className="break-words font-semibold [overflow-wrap:anywhere]">{title}</p>
        {agent.holds_desktop && <Status tone={paused ? 'warn' : 'good'}>{paused ? 'ถือจอ · พักอยู่' : 'ถือสิทธิ์ควบคุมจอ'}</Status>}
        {agent.queue_position && <Status tone="warn">คิว {agent.queue_position}</Status>}
      </div>
      <p className="mt-0.5 text-sm text-muted [overflow-wrap:anywhere]" title={agent.controller_id}>
        {agent.agent ? `จาก ${agent.client || agent.controller_id} · รอบ ${agent.id.slice(0, 6)}` : 'กิจกรรมระดับอุปกรณ์'}
        {agent.source_ip ? ` · ${agent.source_ip}` : ''}
      </p>
      <p className="mt-1 text-sm">
        {running ? active.map(([name, count]) => `${actionLabels[name] || name}${count > 1 ? ` ×${count}` : ''}`).join(' · ')
          : agent.last_action ? `ล่าสุด ${actionLabels[agent.last_action] || agent.last_action}` : 'รอการติดต่อจาก agent'}
      </p>
      {agent.last_seen && <p className="text-sm text-muted">{formatDate(agent.last_seen)}</p>}
    </div>
    {agent.agent && <Button disabled={disabled} onClick={() => onForget(agent)} aria-label={`ปิดรอบงาน ${title}`}>ปิดรอบงาน</Button>}
  </li>;
}

export function AgentActivity({ access, disabled, action, confirm }) {
  if (!access) return null;
  const agents = [...(access.agents || [])].sort((a, b) => Number(Boolean(b.holds_desktop)) - Number(Boolean(a.holds_desktop))
    || (a.queue_position ?? Infinity) - (b.queue_position ?? Infinity)
    || (b.last_seen || 0) - (a.last_seen || 0));
  const holder = agents.find(agent => agent.holds_desktop);
  const queue = agents.filter(agent => agent.queue_position).length;
  const active = agents.filter(agent => Object.keys(agent.active || {}).length > 0).length;
  const blocked = access.paused || access.needs_recovery;
  const setAccess = (name, id) => action(routes.agentAccess, 'POST', { action: name, id });
  const confirmAction = (title, text, label, name, id) => confirm({
    title, text, label, danger: true, run: () => setAccess(name, id),
  });

  return <Card className="xl:col-span-2">
    <SectionTitle icon={Activity} description="ดูว่าใครกำลังใช้งานเครื่องนี้และใครรอควบคุมจอ">กิจกรรมของ Agent</SectionTitle>
    <div className="grid gap-3 lg:grid-cols-[minmax(0,1fr)_minmax(18rem,.65fr)]">
      <div className="grid min-w-0 grid-cols-2 gap-2">
        <div className="agent-metric"><Activity size={19} aria-hidden="true" /><strong>{active}</strong><span>กำลังทำงาน</span></div>
        <div className="agent-metric"><ListOrdered size={19} aria-hidden="true" /><strong>{queue}</strong><span>รอควบคุมจอ</span></div>
      </div>
      <aside className="agent-desktop rounded-2xl p-4 lg:col-start-2 lg:row-span-2 lg:row-start-1" aria-label="การควบคุมหน้าจอ">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3 className="flex items-center gap-2 font-semibold"><Monitor size={18} aria-hidden="true" />การควบคุมหน้าจอ</h3>
          <Status tone={blocked ? 'warn' : access.enabled ? 'good' : 'neutral'}>
            {access.needs_recovery ? 'รอตรวจสถานะ' : access.paused ? 'พักอยู่' : access.enabled ? 'เปิดคิวร่วม' : 'โหมดเดิม'}
          </Status>
        </div>
        <p className="mt-3 text-sm text-muted [overflow-wrap:anywhere]">
          {holder ? `ผู้ถือสิทธิ์ ${holder.agent} จาก ${holder.client || holder.controller_id}` : access.enabled ? 'ตอนนี้ไม่มีผู้ถือสิทธิ์ควบคุมจอ' : 'เปิดคิวร่วมเมื่อ client ทุกตัวที่ต้องควบคุมจอรองรับ Agent Access'}
        </p>
        {access.needs_recovery && <p role="status" className="mt-2 text-sm">กดเปิดให้ควบคุมต่อเพื่อตรวจว่า helper ทำคำสั่งเดิมเสร็จแล้ว</p>}
        {access.paused_by_input && <p role="status" className="mt-2 text-sm">พักให้เองเพราะมีคนใช้เมาส์หรือคีย์บอร์ดที่เครื่องนี้ กดเปิดให้ควบคุมต่อเมื่อพร้อม แล้วปล่อยมือจากเมาส์ภายใน 5 วินาที</p>}
        <div className="mt-4 flex flex-wrap gap-2">
          {access.supported && !access.enabled && <Button disabled={disabled} variant="primary" icon={ShieldCheck} onClick={() => setAccess('enable')}>เปิดคิวร่วม</Button>}
          {access.enabled && <>
            <Button disabled={disabled} icon={blocked ? Play : CirclePause} onClick={() => setAccess(blocked ? 'resume' : 'pause')}>
              {blocked ? 'เปิดให้ควบคุมต่อ' : 'พักการควบคุม'}
            </Button>
            {holder && <Button disabled={disabled} variant="danger" icon={UserRound}
              onClick={() => confirmAction('รับช่วงหน้าจอ', 'ระบบจะพักการควบคุมระยะไกล และให้เจ้าของใช้หน้าจอหลังคำสั่งเดิมจบ', 'รับช่วงหน้าจอ', 'take_over')}>
              รับช่วงหน้าจอ
            </Button>}
            <Button disabled={disabled} onClick={() => confirmAction('ปิดคิวร่วม', 'ระบบจะล้างคิวและกลับไปใช้รูปแบบควบคุมเดิมของอุปกรณ์ที่จับคู่', 'ปิดคิวร่วม', 'disable')}>ปิดคิวร่วม</Button>
          </>}
        </div>
      </aside>
      {agents.length ? <ul aria-label="รายการ Agent" className="space-y-2 lg:col-start-1">
        {agents.map(agent => <AgentRow key={agent.id} agent={agent} paused={blocked} disabled={disabled}
          onForget={run => confirmAction('ปิดรอบงาน', `${run.agent} จะออกจากรายการและคืนสิทธิ์ควบคุมจอที่ถือไว้`, 'ปิดรอบงาน', 'forget', run.id)} />)}
      </ul> : <p className="inset rounded-xl p-4 text-sm text-muted lg:col-start-1">กิจกรรมจะปรากฏเมื่ออุปกรณ์ที่จับคู่เริ่มใช้งาน</p>}
    </div>
  </Card>;
}
