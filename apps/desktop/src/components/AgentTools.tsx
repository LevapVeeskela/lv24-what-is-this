import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { Translate } from "./Header";
import { LoadingBlock } from "./Skeleton";

export interface AgentServer {
  enabled: boolean; stdio_protocol?: "legacy"|"stateless_2026"; http?: {url:string;bearer_env?:string;protocol?:"legacy"|"stateless_2026"}; command: string; args: string[]; env: string[]; cwd?: string | null;
}
export interface AgentTool { name: string; description: string; inputSchema: unknown; readOnly: boolean }
export interface AgentSelection { serverId: string; expected: AgentServer; tool: AgentTool }
interface Snapshot { registry: {servers: Record<string, AgentServer>}; servers: Array<{id:string;enabled:boolean;installed:boolean}> }
export interface AgentDecision {
  requestId: string;
  phase: "approval" | "review";
  proposal: {callId:string; serverId:string; tool:string; arguments:unknown};
  result?: unknown;
}
function errorText(e:unknown) {return e instanceof Error ? e.message : String(e);}

export function AgentPicker({t, selected, onChange, disabled}:{
  t:Translate; selected:AgentSelection[]; onChange:(value:AgentSelection[])=>void; disabled:boolean;
}) {
  const [snapshot,setSnapshot]=useState<Snapshot|null>(null);
  const [tools,setTools]=useState<Record<string,AgentTool[]>>({});
  const [busy,setBusy]=useState<string|null>("load");
  const [error,setError]=useState("");
  useEffect(()=>{
    let disposed=false;
    void invoke<Snapshot>("mcp_get").then(data=>{if(!disposed)setSnapshot(data);})
      .catch(e=>{if(!disposed)setError(errorText(e));})
      .finally(()=>{if(!disposed)setBusy(null);});
    return()=>{disposed=true;};
  },[]);
  async function probe(id:string){
    setBusy(id);setError("");
    onChange(selected.filter(s=>s.serverId!==id));
    try {const list=await invoke<AgentTool[]>("mcp_probe",{id,expected:snapshot?.registry.servers[id]});setTools(prev=>({...prev,[id]:list}));}
    catch(e){setError(errorText(e));}
    finally{setBusy(null);}
  }
  const available=snapshot?.servers.filter(s=>s.enabled)??[];
  const activeServers=new Set(selected.map(s=>s.serverId));
  return <section className="agent-picker" aria-label={t("agent.select")}>
    <div className="agent-picker-title"><strong>{t("agent.select")}</strong><span className="chip">{selected.length}/32</span></div>
    <p>{t("agent.catalogNotice")}</p>
    {error&&<p role="alert" className="inline-error">{error}</p>}
    {busy==="load"&&<LoadingBlock label={t("app.loading")} lines={2}/>}
    {snapshot&&available.length===0&&<p>{t("agent.noServers")}</p>}
    {available.map(s=><div className="agent-server" key={s.id}>
      <div className="agent-picker-title"><strong>{s.id}</strong><button type="button" disabled={disabled||busy!==null||!s.installed} onClick={()=>void probe(s.id)}>{t("mcp.probe")}</button></div>
      {busy===s.id&&<LoadingBlock label={t("mcp.connecting")} lines={2}/>}
      {tools[s.id]?.map(tool=>{
        const checked=selected.some(entry=>entry.serverId===s.id&&entry.tool.name===tool.name);
        const atLimit=selected.length>=32||(!activeServers.has(s.id)&&activeServers.size>=4);
        return <label className="agent-tool-choice" key={tool.name}>
          <input type="checkbox" checked={checked} disabled={disabled||busy!==null||(!checked&&atLimit)}
            onChange={e=>onChange(e.target.checked ? [...selected,{serverId:s.id,expected:snapshot!.registry.servers[s.id],tool}] : selected.filter(entry=>entry.serverId!==s.id||entry.tool.name!==tool.name))}/>
          <span><code>{tool.name}</code> <small>{tool.readOnly?t("mcp.readHint"):t("mcp.action")}</small><span className="agent-tool-description">{tool.description}</span></span>
        </label>;
      })}
    </div>)}
  </section>;
}

export function AgentApproval({t, decision, onDecision, busy}:{
  t:Translate;decision:AgentDecision;onDecision:(approve:boolean)=>void;busy:boolean;
}){
  const review=decision.phase==="review";
  return <section className="agent-approval" aria-label={t(review?"agent.review":"agent.approval")}>
    <div className="agent-picker-title"><strong>{t(review?"agent.review":"agent.approval")}</strong><span className="chip">{decision.proposal.serverId}</span></div>
    <code>{decision.proposal.tool}</code>
    <p>{t(review?"agent.reviewNotice":"agent.approvalNotice")}</p>
    <pre tabIndex={0}>{JSON.stringify(review?decision.result:decision.proposal.arguments,null,2)}</pre>
    <div className="agent-approval-actions">
      <button type="button" disabled={busy} onClick={()=>onDecision(false)}>{t(review?"agent.withhold":"agent.deny")}</button>
      <button type="button" className="primary" disabled={busy} onClick={()=>onDecision(true)}>{t(review?"agent.forward":"agent.execute")}</button>
    </div>
  </section>;
}
