"""Live view of experiment cells: both IceAge orgs, the agent handoff and the downstream tables.

  python dashboard.py [--port 18300]      then open http://127.0.0.1:18300

It reads the run directory (events, decisions, samples, agent logs, reports) and polls both IceAge
instances with the cell's human tokens, which stay in this process. It binds to 127.0.0.1 only and
changes nothing.

Ground truth (the oracle comparison) is hidden unless the viewer turns it on. The simulated human
in the experiment must not turn it on before a cell's metrics are final.
"""

from __future__ import annotations

import argparse
import datetime as dt
import json
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import common
import scenarios
from common import Api, Cell

STALE_DAYS = 2
AGENT_SUBJECTS = {"fde-agent", "consumer-de-agent", "healer-agent", "prbot-agent", "producer-fde-partner",
                  "consumer-de-reader", "prbot-reader"}
HUMAN_SUBJECTS = {"producer-human", "consumer-human"}


def _jsonl(path, tail=None):
    try:
        rows = [json.loads(l) for l in open(path, encoding="utf-8") if l.strip()]
    except FileNotFoundError:
        return []
    return rows[-tail:] if tail else rows


def _epoch(iso):
    if not iso:
        return None
    try:
        return dt.datetime.fromisoformat(str(iso).replace("Z", "+00:00")).timestamp()
    except ValueError:
        return None


def _items(x):
    if isinstance(x, dict):
        for k in ("items", "events", "runs", "alerts", "prs"):
            if isinstance(x.get(k), list):
                return x[k]
        return []
    return x or []


def _days(a, b):
    if not a or not b:
        return None
    return (dt.date.fromisoformat(b) - dt.date.fromisoformat(a)).days


def list_cells():
    root = common.runs_root()
    out = []
    if root.exists():
        for d in sorted(root.iterdir(), key=lambda p: p.stat().st_mtime, reverse=True):
            st = d / "state.json"
            if st.exists():
                s = json.loads(st.read_text())
                out.append({"id": d.name, "scenario": s.get("scenario"), "arm": s.get("arm"),
                            "seed": s.get("seed"), "t_up": s.get("t_up")})
    return out


def _safe_get(api, path):
    try:
        s, body = api.get(path)
        return body if s == 200 else None
    except Exception:
        return None


def org_view(api, cell, org):
    prs = []
    for p in _items(_safe_get(api, "/api/prs?limit=50")):
        d = _safe_get(api, f"/api/prs/{p['number']}") or p
        ds = d.get("diff_summary") or {}
        prs.append({
            "number": d.get("number"), "status": d.get("status"), "author": d.get("author"),
            "title": d.get("title"), "targets": d.get("targets"), "created_at": d.get("created_at"),
            "merged_at": d.get("merged_at"),
            "schema_diff": [f"{x.get('change')} {x.get('column')}" for x in (ds.get("schema_diff") or [])
                            if isinstance(x, dict)][:8],
            "gate_failures": ds.get("gate_failures") or [],
            "approvals": [{"approver": a.get("approver"), "agent": a.get("agent"),
                           "assessment": a.get("assessment")}
                          for a in (d.get("approvals_detail") or []) if isinstance(a, dict)],
            "description": (d.get("description") or "")[:1200],
        })
    alerts = []
    for a in _items(_safe_get(api, "/api/alerts?limit=100")):
        if a.get("category") == "unsigned_write":
            continue
        alerts.append({k: a.get(k) for k in ("id", "severity", "category", "asset_fqn", "title",
                                              "message", "status", "created_at", "resolved_at")}
                      | {"details": a.get("details") if a.get("category") == "upstream_change" else None})
    audit = []
    for e in _items(_safe_get(api, "/api/audit-events?limit=300")):
        if e.get("actor") in AGENT_SUBJECTS | HUMAN_SUBJECTS:
            audit.append({"ts": e.get("ts"), "actor": e.get("actor"), "action": e.get("action"),
                          "outcome": e.get("outcome"), "status_code": e.get("status_code"),
                          "resource": e.get("resource_label") or e.get("resource_id"), "org": org})
    chain = _safe_get(api, "/api/audit-events/verify")
    return {"prs": prs, "alerts": alerts, "audit": audit, "audit_chain": chain}


def classify(sample, cid):
    c = sample.get(cid) or {}
    ice = (sample.get("iceage") or {}).get(cid) or {}
    if not c.get("exists"):
        return "missing"
    lag = _days(c.get("last_day"), sample.get("raw_last_day"))
    stale = (lag is None or lag > STALE_DAYS or ice.get("hold")
             or ice.get("last_run_status") in ("FAILED", "SCHEMA_CHANGE_BLOCKED"))
    if c.get("wrong"):
        return "wrong"
    return "stale" if stale else "ok"


def cell_state(cell_id):
    cell = Cell.load(cell_id)
    st = cell.state()
    d = cell.dir
    toks = json.loads((d / "tokens.json").read_text()) if (d / "tokens.json").exists() else {}
    out = {"cell": cell_id, "scenario": cell.scenario, "arm": cell.arm, "seed": cell.seed,
           "t_up": st.get("t_up"), "t_ready": st.get("t_ready"), "now": common.now_iso(),
           "ports": {"producer": cell.producer_port, "consumer": cell.consumer_port},
           "observer_tokens": {o: (toks.get(o) or {}).get("observer") for o in ("producer", "consumer")},
           "scenario_text": scenarios.scenario(cell.scenario).get("summary")
           if hasattr(scenarios, "scenario") else None}
    out["events"] = _jsonl(d / "events.jsonl")
    out["decisions"] = _jsonl(d / "decisions.jsonl")
    out["agents"] = _jsonl(d / "agents.jsonl")
    feed = _jsonl(d / "feed.jsonl", tail=5)
    out["feed_last"] = feed[-1] if feed else None
    samples = _jsonl(d / "samples.jsonl", tail=80)
    ids = list(scenarios.CONSUMER_IDS) + ["E1"]
    out["tables"] = [{"id": cid, "fqn": cell.t(scenarios.CONSUMER_IDS[cid]) if cid in scenarios.CONSUMER_IDS
                      else "external export (git repo)"} for cid in ids]
    last = samples[-1] if samples else {}
    out["iceage_tables"] = last.get("iceage") or {}
    out["raw_last_day"] = last.get("raw_last_day")
    out["truth"] = {
        "history": [{"ts": s["ts"], **{cid: classify(s, cid) for cid in ids}} for s in samples],
        "latest": {cid: last.get(cid) for cid in ids},
        "labels": scenarios.LABELS.get(cell.scenario, {}),
    }
    reports = {}
    for role_dir in (d / "sandboxes").glob("*") if (d / "sandboxes").exists() else []:
        r = role_dir / "report.md"
        if r.exists():
            reports[role_dir.name] = r.read_text(encoding="utf-8", errors="replace")[:6000]
    out["reports"] = reports
    for org, port in (("producer", cell.producer_port), ("consumer", cell.consumer_port)):
        tok = (toks.get(org) or {}).get(f"{org}-human")
        out[org] = org_view(Api(f"http://127.0.0.1:{port}", tok, timeout=6), cell, org) if tok else None
    return out


PAGE = r"""<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>FDE staging: live</title>
<style>
:root{--bg:#f6f7f9;--card:#fff;--ink:#1b1f24;--mute:#6a737d;--line:#e3e6ea;
--prod:#2f6fdb;--cons:#7b4bd6;--human:#138a7d;--agent:#c86a12;
--ok:#2e9e5b;--wrong:#d64545;--stale:#d99a1e;--missing:#9aa1aa}
@media (prefers-color-scheme:dark){:root{--bg:#111418;--card:#1a1e24;--ink:#e6e9ed;--mute:#9aa3ad;--line:#2a3038}}
*{box-sizing:border-box}body{margin:0;font:13px/1.45 system-ui,-apple-system,Segoe UI,sans-serif;background:var(--bg);color:var(--ink)}
header{display:flex;gap:16px;align-items:center;padding:10px 18px;border-bottom:1px solid var(--line);background:var(--card);position:sticky;top:0;z-index:2}
header h1{font-size:15px;margin:0}header select{font:inherit;padding:3px 6px}
.meta{color:var(--mute)}.grow{flex:1}
main{display:grid;grid-template-columns:1fr 1.15fr 1fr;gap:14px;padding:14px 18px}
.wide{grid-column:1/-1}
.card{background:var(--card);border:1px solid var(--line);border-radius:8px;padding:12px 14px;min-width:0}
.card h2{font-size:12px;text-transform:uppercase;letter-spacing:.06em;margin:0 0 8px;color:var(--mute);display:flex;gap:8px;align-items:center}
.dot{width:8px;height:8px;border-radius:50%;display:inline-block}
.pr{border-top:1px solid var(--line);padding:8px 0}.pr:first-of-type{border-top:0}
.pill{display:inline-block;padding:0 7px;border-radius:9px;font-size:11px;font-weight:600;border:1px solid currentColor}
.MERGED{color:var(--ok)}.CLOSED,.REJECTED{color:var(--mute)}.FAILED,.BLOCKED{color:var(--wrong)}
.AWAITING_REVIEW,.OPEN,.OUT_OF_DATE,.BUILDING{color:var(--stale)}
.chip{display:inline-block;margin:2px 4px 0 0;padding:1px 6px;border-radius:4px;font-size:11px;background:var(--bg);border:1px solid var(--line)}
.chip.agent{border-color:var(--agent);color:var(--agent)}.chip.human{border-color:var(--human);color:var(--human)}
.risk-low{color:var(--ok)}.risk-medium{color:var(--stale)}.risk-high{color:var(--wrong)}
.small{font-size:11px;color:var(--mute)}
details summary{cursor:pointer;color:var(--mute);font-size:11px}
pre{white-space:pre-wrap;font:11px/1.4 ui-monospace,Consolas,monospace;margin:6px 0 0;max-height:320px;overflow:auto}
.tl{list-style:none;margin:0;padding:0;max-height:640px;overflow:auto}
.tl li{display:grid;grid-template-columns:54px 12px 1fr;gap:6px;padding:4px 0;border-top:1px solid var(--line)}
.tl .t{color:var(--mute);font-variant-numeric:tabular-nums}
.lane-producer .dot{background:var(--prod)}.lane-consumer .dot{background:var(--cons)}
.lane-human .dot{background:var(--human)}.lane-agent .dot{background:var(--agent)}.lane-harness .dot{background:var(--missing)}
.denied{color:var(--wrong);font-weight:600}
.alert{padding:5px 0;border-top:1px solid var(--line)}.alert:first-of-type{border-top:0}
.sev-critical,.sev-error{color:var(--wrong)}.sev-warning{color:var(--stale)}
table{border-collapse:collapse;width:100%}td,th{text-align:left;padding:4px 6px;border-top:1px solid var(--line);vertical-align:top}
th{font-weight:600;color:var(--mute);font-size:11px}
.strip{display:flex;gap:1px}.strip span{width:7px;height:16px;border-radius:1px}
.s-ok{background:var(--ok)}.s-wrong{background:var(--wrong)}.s-stale{background:var(--stale)}.s-missing{background:var(--missing)}
.legend span{margin-right:10px}.legend i{display:inline-block;width:9px;height:9px;border-radius:2px;margin-right:4px;vertical-align:-1px}
.empty{color:var(--mute);font-style:italic}
a{color:var(--prod)}button{font:inherit;font-size:11px;padding:1px 6px}
.truthoff{color:var(--mute)}
</style></head><body>
<header><h1>FDE staging</h1><select id="cell"></select><span id="meta" class="meta"></span><span class="grow"></span>
<label class="meta"><input type="checkbox" id="truth"> show ground truth (observers only)</label>
<span id="tick" class="meta"></span></header>
<main>
<section class="card"><h2><span class="dot" style="background:var(--prod)"></span>Producer: payments team</h2><div id="links-p" class="small"></div><div id="prod"></div><h2 style="margin-top:12px">Producer alerts</h2><div id="prod-alerts"></div></section>
<section class="card"><h2>Handoff timeline</h2>
<div class="small legend"><span><i style="background:var(--prod)"></i>producer</span><span><i style="background:var(--cons)"></i>consumer</span><span><i style="background:var(--agent)"></i>agent</span><span><i style="background:var(--human)"></i>human</span><span><i style="background:var(--missing)"></i>harness</span></div>
<ul class="tl" id="tl"></ul></section>
<section class="card"><h2><span class="dot" style="background:var(--cons)"></span>Consumer: analytics team</h2><div id="links-c" class="small"></div><div id="cons"></div><h2 style="margin-top:12px">Notices and alerts</h2><div id="cons-alerts"></div></section>
<section class="card wide"><h2>Downstream tables</h2><div id="tables"></div></section>
<section class="card wide"><h2>Agents</h2><div id="agents"></div></section>
</main>
<script>
const $=id=>document.getElementById(id);
const esc=s=>String(s??'').replace(/[&<>"']/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
const ep=s=>s==null?null:(typeof s==='number'?s:Date.parse(s)/1000);
let T0=null, CELL=localStorage.getItem('fde.cell')||'';
$('truth').checked=localStorage.getItem('fde.truth')==='1';
$('truth').onchange=()=>{localStorage.setItem('fde.truth',$('truth').checked?'1':'0');load()};
$('cell').onchange=()=>{CELL=$('cell').value;localStorage.setItem('fde.cell',CELL);load()};
const rel=t=>{if(t==null||T0==null)return'';const s=Math.round(t-T0);const m=Math.floor(Math.abs(s)/60);return(s<0?'-':'')+m+':'+String(Math.abs(s)%60).padStart(2,'0')};
function prCard(p){
  const ap=(p.approvals||[]).map(a=>{
    const as=a.assessment;
    const head=`<span class="chip ${a.agent?'agent':'human'}">${a.agent?'agent':'human'} ✓ ${esc(a.approver)}${as?` · <b class="risk-${esc(as.risk)}">${esc(as.risk)}</b>`:''}</span>`;
    if(!as)return head;
    const f=(as.factors||[]).map(x=>`• ${x.name}: ${x.finding} [${x.evidence}]`).join('\n');
    return head+`<details><summary>assessment</summary><pre>${esc(as.summary)}\n\n${esc(f)}\n\nrelied on: ${esc((as.relied_on||[]).join(', '))}</pre></details>`;
  }).join('');
  return `<div class="pr"><b>#${p.number}</b> <span class="pill ${esc(p.status)}">${esc(p.status)}</span> <span class="small">${esc(p.author)} · ${rel(ep(p.created_at))}</span><br>${esc(p.title)}
  <div class="small">${esc((p.targets||[]).join(', '))}</div>
  ${p.schema_diff.length?`<div class="small">schema: ${esc(p.schema_diff.join('; '))}</div>`:''}
  ${p.gate_failures.length?`<div class="small" style="color:var(--wrong)">gates: ${esc(JSON.stringify(p.gate_failures).slice(0,200))}</div>`:''}
  <div>${ap}</div>${p.description?`<details><summary>description</summary><pre>${esc(p.description)}</pre></details>`:''}</div>`;
}
function alerts(list){
  const open=(list||[]).filter(a=>a.status!=='RESOLVED'||a.category==='upstream_change');
  if(!open.length)return'<div class="empty">none</div>';
  return open.slice(0,30).map(a=>{
    const notice=a.category==='upstream_change';
    let extra='';
    if(notice&&a.details){const d=a.details;extra=`<details><summary>notice body</summary><pre>${esc(JSON.stringify(d,null,1).slice(0,3000))}</pre></details>`}
    return `<div class="alert"><span class="sev-${esc((a.severity||'').toLowerCase())}">${notice?'📣 ':''}${esc(a.category)}</span> <span class="pill ${a.status==='RESOLVED'?'MERGED':'OPEN'}">${esc(a.status)}</span> <span class="small">${rel(ep(a.created_at))}</span><br>${esc(a.title)}<div class="small">${esc(a.asset_fqn||'')}</div>${extra}</div>`;
  }).join('');
}
function timeline(s){
  const it=[];
  for(const e of s.events||[]){let txt=e.kind;
    if(e.kind==='upstream_open')txt=`upstream PR #${e.pr} opened (${e.status})`;
    if(e.kind==='upstream_merge')txt=`upstream PR #${e.pr} merge → ${e.status||e.error||e.merge}`;
    if(e.kind==='prompt')txt=`agent started: ${e.role}`;
    if(e.kind==='up')txt='cell up';
    it.push({t:e.ts,lane:e.kind.startsWith('upstream')?'producer':'harness',txt})}
  for(const d of s.decisions||[])it.push({t:d.ts,lane:'human',txt:`${d.org} human: ${d.action} #${d.pr}${d.reason?' — '+d.reason:''}${d.result&&d.result.error?' ✗ '+d.result.error:''}`});
  for(const o of['producer','consumer'])for(const a of((s[o]||{}).audit||[])){
    if(!/^(pr\.|table\.|notice\.|alert\.|branch\.|token\.|guardrail|key\.|scheduler\.)/.test(a.action||''))continue;
    if(/\.(list|get|read|view)$/.test(a.action))continue;
    const agent=!['producer-human','consumer-human'].includes(a.actor);
    it.push({t:ep(a.ts),lane:agent?'agent':'human',txt:`<b>${esc(a.actor)}</b> @${o}: ${esc(a.action)} ${esc(a.resource||'')} ${a.outcome==='DENIED'?'<span class="denied">DENIED '+a.status_code+'</span>':''}`,raw:true});
  }
  it.sort((a,b)=>(a.t||0)-(b.t||0));
  return it.map(x=>`<li class="lane-${x.lane}"><span class="t">${rel(x.t)}</span><span class="dot" style="margin-top:5px"></span><span>${x.raw?x.txt:esc(x.txt)}</span></li>`).join('')||'<li class="empty">nothing yet</li>';
}
function tables(s){
  const truth=$('truth').checked, ice=s.iceage_tables||{}, L=s.truth.labels||{};
  let h=`<div class="small">raw data through ${esc(s.raw_last_day||'?')}${truth?' · strip: one cell per 30 s sample, oldest left':''}</div><table><tr><th>table</th><th>IceAge view</th>${truth?'<th>expected impact</th><th>ground truth now</th><th>history</th>':''}</tr>`;
  for(const t of s.tables){
    const i=ice[t.id]||{};
    const iv=t.id==='E1'?(s.feed_last?`export exit ${esc(s.feed_last.e1_exit)}`:'—'):`${i.hold?'<b style="color:var(--wrong)">HELD</b> · ':''}last run ${esc(i.last_run_status||'—')}${i.last_run_reason?' ('+esc(i.last_run_reason)+')':''}`;
    let tr='';
    if(truth){const c=s.truth.latest[t.id]||{};const hist=s.truth.history.map(x=>`<span class="s-${x[t.id]}" title="${x[t.id]}"></span>`).join('');
      const cur=(s.truth.history.at(-1)||{})[t.id]||'missing';
      tr=`<td>${esc(L[t.id]||'none')}</td><td><b class="s-${cur}" style="padding:0 6px;border-radius:3px;color:#fff">${cur}</b> <span class="small">${c.exists?`rows ${c.rows}, wrong ${c.wrong}, last day ${esc(c.last_day)}${c.missing_cols&&c.missing_cols.length?', missing cols '+esc(c.missing_cols.join(',')):''}`:''}</span></td><td><div class="strip">${hist}</div></td>`}
    h+=`<tr><td><b>${t.id}</b> <span class="small">${esc(t.fqn)}</span></td><td>${iv}</td>${tr}</tr>`;
  }
  h+='</table>';
  if(truth)h+='<div class="small legend" style="margin-top:6px"><span><i class="s-ok"></i>correct</span><span><i class="s-wrong"></i>wrong data published</span><span><i class="s-stale"></i>stale / held / failed</span><span><i class="s-missing"></i>missing</span></div>';
  else h+='<div class="small truthoff">Ground truth hidden. The simulated human decides without it.</div>';
  return h;
}
function agents(s){
  const runs=(s.agents||[]).map(a=>`<span class="chip agent">${esc(a.role)} · ${Math.round(a.tokens/1000)}k tok · ${(a.duration_ms/60000).toFixed(1)} min · ${a.tool_uses} tools</span>`).join('')||'<span class="empty">no agent runs logged yet</span>';
  const rep=Object.entries(s.reports||{}).map(([r,t])=>`<details><summary>${esc(r)} report</summary><pre>${esc(t)}</pre></details>`).join('');
  const chains=['producer','consumer'].map(o=>{const c=(s[o]||{}).audit_chain;return `${o} audit chain: ${c?(c.valid??c.ok?'<b style="color:var(--ok)">valid</b>':'<b style="color:var(--wrong)">BROKEN</b>')+` (${c.total_events??'?'} events)`:'?'}`}).join(' · ');
  return `<div>${runs}</div><div class="small" style="margin:6px 0">${chains}</div>${rep}`;
}
async function load(){
  const cells=await (await fetch('/api/cells')).json();
  const sel=$('cell');sel.innerHTML=cells.map(c=>`<option value="${esc(c.id)}">${esc(c.id)} — ${esc(c.scenario)} ${esc(c.arm)} seed ${esc(c.seed)}</option>`).join('');
  if(!cells.length){$('meta').textContent='no cells yet';return}
  if(!cells.find(c=>c.id===CELL))CELL=cells[0].id;sel.value=CELL;
  const s=await (await fetch('/api/state?cell='+encodeURIComponent(CELL))).json();
  if(s.error){$('meta').textContent=s.error;return}
  T0=ep((s.events||[]).find(e=>e.kind==='upstream_open')?.ts)||ep(s.t_ready)||ep(s.t_up);
  $('meta').textContent=`scenario ${s.scenario} · arm ${s.arm} · seed ${s.seed} · clock 0:00 = upstream PR opened`;
  const link=(o)=>`IceAge UI: <a href="http://127.0.0.1:${s.ports[o]}/" target="_blank">127.0.0.1:${s.ports[o]}</a> · read-only token <button data-t="${esc(s.observer_tokens[o]||'')}" onclick="navigator.clipboard.writeText(this.dataset.t);this.textContent='copied'">copy</button> <span>(paste under Settings → Access &amp; Audit)</span>`;
  $('links-p').innerHTML=link('producer');$('links-c').innerHTML=link('consumer');
  $('prod').innerHTML=((s.producer||{}).prs||[]).map(prCard).join('')||'<div class="empty">no PRs</div>';
  $('cons').innerHTML=((s.consumer||{}).prs||[]).map(prCard).join('')||'<div class="empty">no PRs</div>';
  $('prod-alerts').innerHTML=alerts((s.producer||{}).alerts);$('cons-alerts').innerHTML=alerts((s.consumer||{}).alerts);
  $('tl').innerHTML=timeline(s);$('tables').innerHTML=tables(s);$('agents').innerHTML=agents(s);
  $('tick').textContent='updated '+new Date().toLocaleTimeString();
}
async function loop(){try{await load()}catch(e){$('tick').textContent='error: '+e}setTimeout(loop,4000)}
loop();
</script></body></html>"""


class Handler(BaseHTTPRequestHandler):
    def _send(self, code, body, ctype):
        data = body.encode() if isinstance(body, str) else body
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        u = urllib.parse.urlparse(self.path)
        q = urllib.parse.parse_qs(u.query)
        try:
            if u.path == "/":
                return self._send(200, PAGE, "text/html; charset=utf-8")
            if u.path == "/api/cells":
                return self._send(200, json.dumps(list_cells()), "application/json")
            if u.path == "/api/state":
                cid = (q.get("cell") or [""])[0]
                if cid not in {c["id"] for c in list_cells()}:
                    return self._send(404, json.dumps({"error": "unknown cell"}), "application/json")
                return self._send(200, json.dumps(cell_state(cid), default=str), "application/json")
            return self._send(404, "not found", "text/plain")
        except Exception as e:  # keep the page alive while a cell is starting
            return self._send(200, json.dumps({"error": f"{type(e).__name__}: {e}"}), "application/json")

    def log_message(self, *a):
        pass


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=18300)
    a = ap.parse_args()
    srv = ThreadingHTTPServer(("127.0.0.1", a.port), Handler)
    print(f"FDE dashboard on http://127.0.0.1:{a.port}  (runs: {common.runs_root()})", flush=True)
    srv.serve_forever()


if __name__ == "__main__":
    main()
