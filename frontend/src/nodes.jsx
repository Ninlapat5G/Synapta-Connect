import { useEffect, useState } from 'react';
import { Cpu, Laptop, Network, RefreshCw, Waypoints } from 'lucide-react';
import { formatDate, routes } from './api';
import { Button, Card, SectionTitle, Status, Toggle } from './ui';

const interfaceKinds = { physical: 'สายหรือ Wi-Fi', virtual: 'เครื่องเสมือน' };

function shortId(id) {
  return id.replace('SHA256:', '').slice(0, 12);
}

function age(seconds) {
  if (seconds < 60) return seconds + ' วินาทีก่อน';
  return Math.floor(seconds / 60) + ' นาทีก่อน';
}

function size(bytes) {
  if (bytes < 1024 * 1024) return (bytes / 1024).toFixed(bytes < 10240 ? 1 : 0) + ' KB';
  return (bytes / 1024 / 1024).toFixed(1) + ' MB';
}

function NodeName({ node }) {
  const board = node.kind === 'sdp';
  const Icon = board ? Cpu : Laptop;
  return <span className="flex min-w-0 items-start gap-2">
    <Icon size={18} className="mt-0.5 shrink-0 text-accent" aria-hidden="true" />
    <span className="min-w-0">
      <span className="block font-semibold [overflow-wrap:anywhere]">{node.name || node.project || (board ? 'บอร์ด SDP' : 'Synapta Connect')}</span>
      <code className="text-sm text-muted" title={node.id}>{shortId(node.id)}</code>
    </span>
  </span>;
}

function NodeRow({ node, links }) {
  const open = links.reduce((total, link) => total + link.open, 0);
  return <tr>
    <td><NodeName node={node} /></td>
    <td data-label="ชนิด">{node.kind === 'sdp' ? 'บอร์ด SDP' : node.portable ? 'Connect Portable' : 'Connect'}{node.version && ' ' + node.version}</td>
    <td data-label="ที่อยู่"><code className="whitespace-nowrap">{node.address}:{node.port}</code></td>
    <td data-label="สถานะ" className="whitespace-nowrap"><Status tone={node.up ? 'good' : 'warn'}>{node.up ? 'ตอบอยู่' : 'ขาดการติดต่อ'}</Status></td>
    <td data-label="ได้ยินล่าสุด" className="whitespace-nowrap">{age(node.last_seen_secs)}</td>
    <td data-label="ส่งต่ออยู่">{open ? open + ' ช่อง' : '—'}</td>
  </tr>;
}

function Segment({ network, self, nodes, links }) {
  return <Card>
    <SectionTitle icon={Network} description={network.interface + ' · ' + (interfaceKinds[network.kind] || network.kind)}>
      <span className="break-all">{network.network}</span>
    </SectionTitle>
    <table className="node-table">
      <thead><tr>
        <th scope="col">Node</th><th scope="col">ชนิด</th><th scope="col">ที่อยู่</th>
        <th scope="col">สถานะ</th><th scope="col">ได้ยินล่าสุด</th><th scope="col">ส่งต่ออยู่</th>
      </tr></thead>
      <tbody>
        <tr data-self="">
          <td><NodeName node={{ ...self, kind: 'connect' }} /></td>
          <td data-label="ชนิด">Connect {self.version}</td>
          <td data-label="ที่อยู่"><code className="whitespace-nowrap">{network.address}</code></td>
          <td data-label="สถานะ" className="whitespace-nowrap"><Status>เครื่องนี้</Status></td>
          <td className="max-md:hidden!">—</td>
          <td className="max-md:hidden!">—</td>
        </tr>
        {nodes.map(node => <NodeRow key={node.id} node={node} links={links.filter(link => link.node === node.id)} />)}
      </tbody>
    </table>
    {!nodes.length && <p className="mt-3 text-sm text-muted">ยังไม่พบ Connect เครื่องอื่นหรือบอร์ด SDP ในวงนี้</p>}
  </Card>;
}

function Traffic({ links, nodes }) {
  if (!links.length) return null;
  const nameOf = id => {
    const node = nodes.find(item => item.id === id);
    return node?.name || node?.project || shortId(id);
  };
  return <Card>
    <SectionTitle icon={Waypoints} description="คำสั่งถึง Connect ปลายทางเข้ารหัสไว้ เครื่องนี้อ่านไม่ได้ ส่วนไฟล์เฟิร์มแวร์ของบอร์ด SDP ไม่ได้เข้ารหัส">การส่งต่อตั้งแต่เปิด Agent</SectionTitle>
    <ul className="divide-y divide-line">
      {links.map(link => <li key={link.client_id + link.node} className="flex flex-wrap items-center gap-x-3 gap-y-1 py-2.5 first:pt-0">
        <span className="min-w-0 flex-1 basis-60 font-semibold [overflow-wrap:anywhere]">{link.client} → {nameOf(link.node)}</span>
        <span className="text-sm text-muted">{size(link.bytes)} · {formatDate(link.last_at)}</span>
        <Status tone={link.open ? 'good' : 'neutral'}>{link.open ? link.open + ' ช่อง' : 'ปิดแล้ว'}</Status>
      </li>)}
    </ul>
  </Card>;
}

export function Nodes({ load, action, disabled }) {
  const [relay, setRelay] = useState(null);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    const controller = new AbortController();
    let running = false;
    async function refresh() {
      if (running || document.hidden) return;
      running = true;
      try {
        const next = await load(controller.signal);
        if (!controller.signal.aborted) { setRelay(next); setFailed(false); }
      } catch (error) {
        // เว็บอัปเดตแยกจาก Agent ได้ จึงอาจเปิดกับ Agent ที่ยังไม่มีหน้านี้
        if (!controller.signal.aborted) setFailed(error.status === 404 ? 'old' : 'retry');
      } finally { running = false; }
    }
    refresh();
    const timer = setInterval(refresh, 3000);
    document.addEventListener('visibilitychange', refresh);
    return () => { controller.abort(); clearInterval(timer); document.removeEventListener('visibilitychange', refresh); };
  }, [load]);

  async function change(path, method, body, success) {
    const next = await action(path, method, body, success);
    if (next?.nodes) setRelay(next);
  }

  if (failed === 'old') {
    return <p role="status" className="text-muted">ใช้หน้านี้ได้เมื่ออัปเดต Agent เป็น 0.3.27 ขึ้นไป</p>;
  }
  if (!relay) {
    return <p role="status" className="text-muted">{failed ? 'อ่านรายการ Node ไม่ได้ กำลังลองใหม่' : 'กำลังโหลดรายการ Node'}</p>;
  }
  const { networks, nodes, links } = relay;
  return <>
    <Card>
      <SectionTitle icon={Waypoints} description="เครื่องที่ต่อถึงเครื่องนี้ได้ จะมองเห็นและใช้งาน Connect กับบอร์ด SDP ในวงเดียวกับเครื่องนี้ได้ด้วย แม้ปลายทางไม่ได้ลง Tailscale หรือ VPN">ส่งต่อไปยัง Node ในวง</SectionTitle>
      <Toggle checked={relay.enabled} disabled={disabled}
        detail={relay.enabled ? 'เครื่องที่จับคู่กับเครื่องนี้ใช้เส้นทางนี้ได้ แต่ยังต้องจับคู่กับปลายทางเองก่อนสั่งงาน' : 'ปิดอยู่ ตารางด้านล่างเห็นได้เฉพาะหน้านี้'}
        onChange={event => change(routes.relay, 'PUT', { enabled: event.target.checked }, event.target.checked ? 'เปิดการส่งต่อแล้ว' : 'ปิดการส่งต่อและตัดช่องที่เปิดอยู่แล้ว')}>
        อนุญาตให้เครื่องที่จับคู่แล้วต่อผ่านเครื่องนี้
      </Toggle>
      <div className="mt-4 flex flex-wrap items-center gap-3">
        <Button icon={RefreshCw} disabled={disabled}
          onClick={() => change(routes.relayScan, 'POST', undefined, 'เริ่มค้นหาในวงแล้ว')}>ค้นหาตอนนี้</Button>
        <span className="text-sm text-muted" role="status">
          {failed ? 'อ่านข้อมูลล่าสุดไม่ได้ กำลังลองใหม่' : relay.scanning ? 'กำลังค้นหา'
            : relay.scanned_secs == null ? 'ยังไม่ได้ค้นหา' : 'ค้นหาล่าสุด ' + age(relay.scanned_secs)}
        </span>
      </div>
    </Card>
    {networks.map(network => <Segment key={network.interface + network.network} network={network} self={relay.self}
      nodes={nodes.filter(node => node.network === network.network)} links={links} />)}
    {!networks.length && <Card><p className="text-muted">เครื่องนี้ยังไม่ได้ต่อ LAN หรือ Wi-Fi</p></Card>}
    <Traffic links={links} nodes={nodes} />
  </>;
}
