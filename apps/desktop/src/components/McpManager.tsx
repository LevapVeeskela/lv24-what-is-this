import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { Translate } from "./Header";
import { LoadingBlock } from "./Skeleton";

interface Server {
  enabled: boolean;
  http?: { url: string; bearer_env?: string; protocol?: "legacy" | "stateless_2026" };
  command: string;
  args: string[];
  env: string[];
  cwd?: string | null;
}
interface Registry { version: number; servers: Record<string, Server> }
interface Snapshot {
  registry: Registry;
  servers: Array<{ id: string; enabled: boolean; installed: boolean; installPackage?: string }>;
  configPath: string;
}
interface Tool { name: string; description: string; inputSchema: unknown; readOnly: boolean }
const descriptions = {
  "lv24-brain": "mcp.brain",
  "lv24-diagram": "mcp.diagram",
  "filesystem": "mcp.filesystem",
  "web-search": "mcp.web",
  "web-search-searxng": "mcp.searxng",
} as const;
function message(error: unknown) { return error instanceof Error ? error.message : String(error); }

export function McpManager({ t, onClose }: { t: Translate; onClose: () => void }) {
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [draft, setDraft] = useState<Registry | null>(null);
  const [busy, setBusy] = useState<string | null>("load");
  const [error, setError] = useState("");
  const [newId, setNewId] = useState("");
  const [tools, setTools] = useState<Record<string, Tool[]>>({});
  const [selected, setSelected] = useState<{ id: string; tool: Tool } | null>(null);
  const [args, setArgs] = useState("{}");
  const [result, setResult] = useState("");
  const [approve, setApprove] = useState(false);
  const [rawMode, setRawMode] = useState(false);
  const [raw, setRaw] = useState("");
  const [saved, setSaved] = useState(false);
  const dirty = draft !== null && JSON.stringify(draft) !== JSON.stringify(snapshot?.registry);
  const apply = (data: Snapshot) => {
    setInstallChoice(null); setSnapshot(data); setDraft(data.registry); setTools({}); setSelected(null);
    setResult(""); setApprove(false); setRaw(JSON.stringify(data.registry, null, 2)); setRawMode(false);
  };
  const refresh = async () => {
    setBusy("load"); setError(""); setSaved(false);
    try { apply(await invoke<Snapshot>("mcp_get")); }
    catch (e) { setError(message(e)); }
    finally { setBusy(null); }
  };
  useEffect(() => { void refresh(); }, []);
  const patch = (id: string, update: Partial<Server>) => {
    setInstallChoice(null); setSaved(false);
    setApprove(false);
    setDraft(prev => prev ? { ...prev, servers: { ...prev.servers, [id]: { ...prev.servers[id], ...update } } } : prev);
  };
  const save = async () => {
    setBusy("save"); setError(""); setSaved(false);
    try {
      const registry = rawMode ? JSON.parse(raw) as Registry : draft;
      if (!registry || !snapshot) return;
      apply(await invoke<Snapshot>("mcp_save", { registry, expected: snapshot.registry }));
      setSaved(true);
    } catch (e) { setError(message(e)); }
    finally { setBusy(null); }
  };
  const [installChoice,setInstallChoice]=useState<string|null>(null);
  const install = async(id:string) => {
    if (!snapshot || dirty || rawMode) return;
    setInstallChoice(null);setBusy("install:"+id);setError("");setSaved(false);
    try {apply(await invoke<Snapshot>("mcp_install",{id,expected:snapshot.registry}));}
    catch(e){setError(message(e));}finally{setBusy(null);}
  };
  const restore = async() => {
    if(!snapshot || dirty || rawMode)return;
    setBusy("restore");setError("");setSaved(false);
    try{apply(await invoke<Snapshot>("mcp_restore_defaults",{expected:snapshot.registry}));setSaved(true);}
    catch(e){setError(message(e));}finally{setBusy(null);}
  };
  const probe = async (id: string) => {
    setBusy(id); setError(""); setSelected(null); setResult("");
    try {
      const found = await invoke<Tool[]>("mcp_probe", { id });
      setTools(prev => ({ ...prev, [id]: found }));
    } catch (e) { setError(message(e)); }
    finally { setBusy(null); }
  };
  const call = async () => {
    if (!selected || !approve || dirty || rawMode || !snapshot) return;
    setApprove(false); setBusy("call"); setError(""); setResult("");
    try {
      const value: unknown = await invoke("mcp_call", { id: selected.id, tool: selected.tool.name, args: JSON.parse(args), expected: snapshot.registry.servers[selected.id] });
      setResult(JSON.stringify(value, null, 2));
    } catch (e) { setError(message(e)); }
    finally { setBusy(null); }
  };
  return <section className="settings mcp-manager">
    <header className="settings-head">
      <h2>{t("mcp.title")}</h2>
      <button type="button" disabled={busy !== null} onClick={onClose}>{t("mcp.back")}</button>
    </header>
    <p className="mcp-intro">{t("mcp.intro")}</p>
    <p className="mcp-warning">{t("mcp.warning")}</p>
    {snapshot && <p className="mcp-path"><code>{snapshot.configPath}</code></p>}
    {error && <div className="inline-error" role="alert">{error}</div>}
    {saved && <p role="status">{t("mcp.saved")}</p>}
    {busy === "load" && <LoadingBlock label={t("app.loading")} lines={5}/>}
    {draft === null && busy === null && <button onClick={() => void refresh()}>{t("mcp.reload")}</button>}
    {draft && <>
      <div className="mcp-toolbar">
        <button type="button" disabled={busy !== null} onClick={() => {
          if (!rawMode) setRaw(JSON.stringify(draft, null, 2));
          setRawMode(!rawMode);
        }}>{t(rawMode ? "mcp.cards" : "mcp.json")}</button>
        <button type="button" disabled={busy !== null} onClick={() => void refresh()}>{t("mcp.reload")}</button>
        <button type="button" disabled={busy!==null||dirty||rawMode} onClick={()=>void restore()}>{t("mcp.restoreDefaults")}</button>
        <button type="button" className="primary" disabled={busy !== null || (!dirty && !rawMode)} onClick={() => void save()}>{t("mcp.save")}</button>
      </div>
      {rawMode ? <textarea className="mcp-json" aria-label={t("mcp.json")} value={raw} onChange={e => setRaw(e.target.value)} rows={22} spellCheck={false}/> : <>
        <div className="mcp-grid">
          {Object.entries(draft.servers).map(([id,server]) => {
            const status = snapshot?.servers.find(s=>s.id===id);
            const description = descriptions[id as keyof typeof descriptions];
            return <article className="mcp-card" key={id}>
              <div className="mcp-card-title"><strong>{id}</strong><span className="chip">{t(server.enabled ? "mcp.enabled" : "mcp.disabled")}</span></div>
              <p>{description ? t(description) : t("mcp.custom")}</p>
              <div className="mcp-card-actions">
                <label><input type="checkbox" checked={server.enabled} disabled={busy !== null}
                  onChange={e=>patch(id,{enabled:e.target.checked})}/>{t("mcp.enable")}</label>
                <span className="chip">{t(server.http ? (status?.installed ? "mcp.httpConfigured" : "mcp.notFound") : (status?.installed ? "mcp.installed" : "mcp.notFound"))}</span>
                <button type="button" disabled={busy !== null || dirty || !server.enabled} onClick={()=>void probe(id)}>{t("mcp.probe")}</button>
              </div>
              {status?.installPackage && !status.installed && !server.http && !server.command && <>
                <div className="mcp-install">
                  <code>{status.installPackage}</code>
                  <button type="button" disabled={busy!==null||dirty||server.enabled}
                    onClick={()=>setInstallChoice(id)}>{t("mcp.install")}</button>
                </div>
                {installChoice===id && <div className="mcp-install-confirm">
                  <p>{t("mcp.installNotice")}</p>
                  <button type="button" disabled={busy!==null||dirty||server.enabled} onClick={()=>void install(id)}>{t("mcp.installConfirm")}</button>
                  <button type="button" onClick={()=>setInstallChoice(null)}>{t("common.close")}</button>
                </div>}
              </>}
              <details>
                <summary>{t("mcp.edit")}</summary>
                <label>{t("mcp.transport")}<select value={server.http ? "http" : "stdio"} disabled={busy!==null}
                  onChange={e=>patch(id,e.target.value==="http" ? {http:{url:""},command:"",args:[],env:[],cwd:null,enabled:false} : {http:undefined,enabled:false})}>
                  <option value="stdio">stdio</option><option value="http">Streamable HTTP</option>
                </select></label>
                {server.http ? <>
                  <label>{t("mcp.httpUrl")}<input value={server.http.url} disabled={busy!==null} placeholder="https://example.org/mcp"
                    onChange={e=>patch(id,{http:{...server.http!,url:e.target.value}})}/></label>
                  <label>{t("mcp.bearerEnv")}<input value={server.http.bearer_env??""} disabled={busy!==null}
                    onChange={e=>patch(id,{http:{...server.http!,bearer_env:e.target.value.trim()||undefined}})}/></label>
                  <label>{t("mcp.protocol")}<select value={server.http.protocol??"legacy"} disabled={busy!==null}
                    onChange={e=>patch(id,{enabled:false,http:{...server.http!,protocol:e.target.value==="stateless_2026"?"stateless_2026":undefined}})}>
                    <option value="legacy">{t("mcp.protocolLegacy")}</option>
                    <option value="stateless_2026">{t("mcp.protocolModern")}</option>
                  </select></label>
                  {server.http.protocol==="stateless_2026"&&<p>{t("mcp.protocolModernNotice")}</p>}
                  <p>{t("mcp.httpNotice")}</p>
                </> : <>
                <label>{t("mcp.command")}<input value={server.command} disabled={busy !== null}
                  placeholder={t("mcp.auto")} onChange={e=>patch(id,{command:e.target.value})}/></label>
                <label>{t("mcp.args")}<textarea value={server.args.join("\n")} disabled={busy !== null}
                  onChange={e=>patch(id,{args:e.target.value.split("\n")})} rows={3}/></label>
                <label>{t("mcp.env")}<textarea value={server.env.join("\n")} disabled={busy !== null}
                  onChange={e=>patch(id,{env:e.target.value.split("\n").map(x=>x.trim()).filter(Boolean)})} rows={2}/></label>
                <label>{t("mcp.cwd")}<input value={server.cwd ?? ""} disabled={busy !== null}
                  onChange={e=>patch(id,{cwd:e.target.value || null})}/></label>
                </>}
                <button type="button" disabled={busy !== null} onClick={() => {
                  setDraft(prev => prev ? {...prev, servers:Object.fromEntries(Object.entries(prev.servers).filter(([key])=>key!==id))} : prev);
                  setSaved(false);
                }}>{t("mcp.remove")}</button>
              </details>
              {busy === "install:"+id && <LoadingBlock label={t("mcp.installing")} lines={2}/>}
              {busy === id && <LoadingBlock label={t("mcp.connecting")} lines={2}/>}
              {tools[id] && <div className="mcp-tools">
                <p>{t("mcp.toolCount",{ count:tools[id].length })}</p>
                {tools[id].map(tool => <button className="mcp-tool" type="button" key={tool.name} disabled={busy !== null || dirty}
                  onClick={() => {setSelected({id,tool});setArgs("{}");setApprove(false);setResult("");}}>
                  <code>{tool.name}</code><span>{tool.readOnly ? t("mcp.readHint") : t("mcp.action")}</span>
                </button>)}
              </div>}
            </article>;
          })}
        </div>
        <div className="mcp-add">
          <input aria-label={t("mcp.id")} placeholder={t("mcp.id")} value={newId} onChange={e=>setNewId(e.target.value)}/>
          <button disabled={busy !== null || !/^[a-zA-Z0-9_-]{1,64}$/.test(newId) || newId in draft.servers} onClick={()=>{
            setDraft(prev=>prev ? {...prev,servers:{...prev.servers,[newId]:{enabled:false,command:"",args:[],env:[],cwd:null}}} : prev);
            setNewId("");setSaved(false);
          }}>{t("mcp.add")}</button>
        </div>
      </>}
      {selected && !dirty && !rawMode && <section className="mcp-call">
        <h3>{selected.id} / {selected.tool.name}</h3>
        <p>{selected.tool.description}</p>
        <details><summary>{t("mcp.schema")}</summary><pre>{JSON.stringify(selected.tool.inputSchema,null,2)}</pre></details>
        <label>{t("mcp.arguments")}<textarea className="mcp-json" value={args} disabled={busy !== null} onChange={e=>{setArgs(e.target.value);setApprove(false);}} rows={5}/></label>
        <label className="mcp-approval"><input type="checkbox" checked={approve} disabled={busy!==null}
          onChange={e=>setApprove(e.target.checked)}/>{t("mcp.approve")}</label>
        <button disabled={!approve || busy!==null} onClick={()=>void call()}>{t("mcp.call")}</button>
        {busy==="call" && <LoadingBlock label={t("mcp.running")} lines={3}/>}
        {result && <pre className="mcp-result">{result}</pre>}
      </section>}
    </>}
  </section>;
}
