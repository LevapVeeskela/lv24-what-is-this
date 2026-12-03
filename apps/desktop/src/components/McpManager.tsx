import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { Translate } from "./Header";
import { LoadingBlock } from "./Skeleton";
import { McpFormPanel, type FormRequest } from "./McpFormPanel";


interface OAuthSettings {
  issuer: string;
  authorization_endpoint: string;
  token_endpoint: string;
  client_id: string;
  resource_metadata?: string;
  scopes: string[];
}
interface OAuthPreview { metadataUrl: string | null; needsApproval: boolean; issuers: string[]; scopes: string[] }
interface OAuthWizard { id: string; preview: OAuthPreview; approvedUrl: string | null; issuer: string; clientId: string; scopes: string }

interface Server {
  enabled: boolean;
  stdio_protocol?: "legacy" | "stateless_2026";
  http?: { url: string; bearer_env?: string; protocol?: "legacy" | "stateless_2026"; oauth?: OAuthSettings };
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
type StateReply = {kind:"complete";result:unknown} | {kind:"pending";ticket:string;round:number};
type PendingReply = Extract<StateReply,{kind:"pending"}>;
type TaskStatus="working"|"input_required"|"completed"|"failed"|"cancelled";
type TaskView={status:TaskStatus;pollAfterMs:number;result:unknown|null;forms?:FormRequest[]};
type TaskReply={kind:"complete";result:unknown}|{kind:"tracking";ticket:string;view:TaskView}|{kind:"finished";view:TaskView}|{kind:"invalid_input";ticket:string;view:TaskView};
type TrackingTask=Extract<TaskReply,{kind:"tracking"}>;
const taskStatusKey={working:"mcp.taskWorking",input_required:"mcp.taskInput",completed:"mcp.taskCompleted",failed:"mcp.taskFailed",cancelled:"mcp.taskCancelled"} as const;
function stateOnlySupported(server:Server) {
  if (!server.http) return server.stdio_protocol==="stateless_2026" && !!server.command && !server.env.length;
  if (server.http.protocol!=="stateless_2026" || server.http.bearer_env || server.http.oauth) return false;
  try {
    const host=new URL(server.http.url).hostname;
    return host==="[::1]" || /^127\.[0-9]+\.[0-9]+\.[0-9]+$/.test(host);
  } catch {return false;}
}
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
  const [pending,setPending]=useState<PendingReply|null>(null);
  const [taskOpt,setTaskOpt]=useState(false);
  const [formsOpt,setFormsOpt]=useState(false);
  const [task,setTask]=useState<TrackingTask|null>(null);
  const [taskNotice,setTaskNotice]=useState("");
  const taskRef=useRef<TrackingTask|null>(null);
  const updateTask=(value:TrackingTask|null)=>{taskRef.current=value;setTask(value);};
  const pendingRef=useRef<PendingReply|null>(null);
  const mounted=useRef(true);
  const updatePending=(value:PendingReply|null)=>{pendingRef.current=value;setPending(value);};
  useEffect(()=>{
    mounted.current=true;
    return ()=>{
      mounted.current=false;
      const p=pendingRef.current;
      if(p) void invoke("mcp_discard_state_call",{ticket:p.ticket}).catch(()=>undefined);
      const task=taskRef.current;
      if(task) void invoke("mcp_discard_task",{ticket:task.ticket}).catch(()=>undefined);
    };
  },[]);
  const [approve, setApprove] = useState(false);
  const [rawMode, setRawMode] = useState(false);
  const [raw, setRaw] = useState("");
  const [saved, setSaved] = useState(false);
  const [oauthWizard,setOauthWizard]=useState<OAuthWizard|null>(null);
  const [oauthStatus,setOauthStatus]=useState<Record<string,boolean|undefined>>({});
  const [loginFlow,setLoginFlow]=useState<string|null>(null);
  const dirty = draft !== null && JSON.stringify(draft) !== JSON.stringify(snapshot?.registry);
  const apply = (data: Snapshot) => {
    setOauthWizard(null); setOauthStatus({}); setInstallChoice(null); setSnapshot(data); setDraft(data.registry); setTools({}); setSelected(null);
    setResult(""); setApprove(false);setTaskOpt(false);setFormsOpt(false);setTaskNotice(""); setRaw(JSON.stringify(data.registry, null, 2)); setRawMode(false);
  };
  const refresh = async () => {
    setBusy("load"); setError(""); setSaved(false);
    try { apply(await invoke<Snapshot>("mcp_get")); }
    catch (e) { setError(message(e)); }
    finally { setBusy(null); }
  };
  useEffect(() => { void refresh(); }, []);
  const patch = (id: string, update: Partial<Server>) => {
    setOauthWizard(null); setInstallChoice(null); setSaved(false);
    setApprove(false);setTaskOpt(false);setFormsOpt(false);setTaskNotice("");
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
      const found = await invoke<Tool[]>("mcp_probe", { id, expected: snapshot?.registry.servers[id] });
      setTools(prev => ({ ...prev, [id]: found }));
    } catch (e) { setError(message(e)); }
    finally { setBusy(null); }
  };
  const call = async () => {
    if (!selected || !approve || dirty || rawMode || !snapshot) return;
    setApprove(false);setTaskOpt(false);setFormsOpt(false);setTaskNotice(""); setBusy("call"); setError(""); setResult("");
    try {
      const expected=snapshot.registry.servers[selected.id];
      const payload={id:selected.id,tool:selected.tool,args:JSON.parse(args),expected};
      if(taskOpt&&expected.http&&stateOnlySupported(expected)) acceptTaskReply(await invoke<TaskReply>("mcp_begin_task_call",{...payload,allowForms:formsOpt}));
      else if(stateOnlySupported(expected)) acceptStateReply(await invoke<StateReply>("mcp_begin_state_call",payload));
      else {
        const value:unknown=await invoke("mcp_call",payload);
        setResult(JSON.stringify(value,null,2));
      }
    } catch (e) { setError(message(e)); }
    finally { setBusy(null); }
  };

  const acceptStateReply=(reply:StateReply)=>{
    if(!mounted.current){
      if(reply.kind==="pending") void invoke("mcp_discard_state_call",{ticket:reply.ticket}).catch(()=>undefined);
      return;
    }
    if(reply.kind==="pending") updatePending(reply);
    else {updatePending(null);setResult(JSON.stringify(reply.result,null,2));}
  };
  const resumeState=async()=>{
    if(!pending||busy!==null)return;
    const ticket=pending.ticket;
    setBusy("resume");setError("");
    try{acceptStateReply(await invoke<StateReply>("mcp_resume_state_call",{ticket}));}
    catch(e){
      updatePending(null);setError(message(e));
      void invoke("mcp_discard_state_call",{ticket}).catch(()=>undefined);
    }
    finally{setBusy(null);}
  };
  const discardState=async()=>{
    if(!pending||busy!==null)return;
    setBusy("discard");setError("");
    try{await invoke("mcp_discard_state_call",{ticket:pending.ticket});updatePending(null);}
    catch(e){setError(message(e));}
    finally{setBusy(null);}
  };
  const acceptTaskReply=(reply:TaskReply)=>{
    if(!mounted.current){
      if(reply.kind==="tracking"||reply.kind==="invalid_input")void invoke("mcp_discard_task",{ticket:reply.ticket}).catch(()=>undefined);
      return;
    }
    if(reply.kind==="invalid_input"){
      updateTask({kind:"tracking",ticket:reply.ticket,view:reply.view});setError(t("mcp.formInvalidSchema"));
    }
    else if(reply.kind==="tracking")updateTask(reply);
    else{
      updateTask(null);
      if(reply.kind==="complete")setResult(JSON.stringify(reply.result,null,2));
      else {
        setTaskNotice(t(taskStatusKey[reply.view.status]));
        if(reply.view.status==="completed")setResult(JSON.stringify(reply.view.result,null,2));
      }
    }
  };
  const taskAction=async(action:"poll"|"cancel"|"discard"|"update",responses?:Record<string,unknown>)=>{
    const current=taskRef.current;
    if(!current||busy!==null)return;
    setBusy("task-"+action);setError("");
    try{
      if(action==="poll") acceptTaskReply(await invoke<TaskReply>("mcp_poll_task",{ticket:current.ticket}));
      else if(action==="update")acceptTaskReply(await invoke<TaskReply>("mcp_update_task",{ticket:current.ticket,responses}));
      else{
        await invoke(action==="cancel"?"mcp_cancel_task":"mcp_discard_task",{ticket:current.ticket});
        updateTask(null);
        setTaskNotice(t(action==="cancel"?"mcp.taskCancelAck":"mcp.taskDetached"));
      }
    }catch(e){
      updateTask(null);setError(message(e));setTaskNotice(t("mcp.taskDetached"));
      void invoke("mcp_discard_task",{ticket:current.ticket}).catch(()=>undefined);
    }finally{setBusy(null);}
  };
  useEffect(()=>{
    if(!task||busy!==null||task.view.status!=="working")return;
    // The backend independently enforces the polling interval and lifetime.
    const timer=setTimeout(()=>void taskAction("poll"),Math.min(300001,Math.max(1000,task.view.pollAfterMs))+25);
    return ()=>clearTimeout(timer);
  },[task,busy]);
  const resetToolState = (id: string) => {
    setTools(prev => Object.fromEntries(Object.entries(prev).filter(([key])=>key!==id)));
    setSelected(null); setResult(""); setApprove(false);setTaskOpt(false);setFormsOpt(false);setTaskNotice("");
  };
  const discoverOAuth = async (id: string, approvedUrl: string | null = null) => {
    if (!snapshot || dirty || rawMode) return;
    setBusy("oauth-discover:"+id); setError(""); setSaved(false);
    try {
      const preview=await invoke<OAuthPreview>("mcp_oauth_discover",{id,expected:snapshot.registry,approvedMetadataUrl:approvedUrl});
      setOauthWizard({id,preview,approvedUrl,issuer:"",clientId:"",scopes:preview.scopes.join(" ")});
    } catch(e) {setOauthWizard(null);setError(message(e));}
    finally {setBusy(null);}
  };
  const configureOAuth = async () => {
    if (!snapshot || !oauthWizard || dirty || rawMode || !oauthWizard.issuer || !oauthWizard.clientId.trim() || oauthWizard.preview.needsApproval) return;
    const w=oauthWizard;
    setBusy("oauth-configure:"+w.id);setError("");
    try {
      const settings=await invoke<OAuthSettings>("mcp_oauth_configure",{id:w.id,expected:snapshot.registry,approvedMetadataUrl:w.approvedUrl,issuer:w.issuer,clientId:w.clientId.trim(),scopes:w.scopes.trim().split(/\s+/).filter(Boolean)});
      const http=snapshot.registry.servers[w.id].http;
      if(http) patch(w.id,{enabled:false,http:{...http,bearer_env:undefined,oauth:settings}});
      resetToolState(w.id);
    } catch(e) {setError(message(e));}
    finally{setBusy(null);}
  };
  const oauthAction = async (id: string, action: "login" | "status" | "logout") => {
    if (!snapshot || dirty || rawMode) return;
    setBusy("oauth-"+action+":"+id);setError("");setSaved(false);
    if(action!=="status"){resetToolState(id);setOauthStatus(prev=>({...prev,[id]:undefined}));}
    try{
      const expected=snapshot.registry.servers[id];
      if(action==="login"){
        const flowId=Array.from(globalThis.crypto.getRandomValues(new Uint8Array(16)), b=>b.toString(16).padStart(2,"0")).join("");
        setLoginFlow(flowId);
        await invoke("mcp_oauth_login",{id,expected,flowId});
        setOauthStatus(prev=>({...prev,[id]:true}));
      }else if(action==="logout"){
        await invoke("mcp_oauth_logout",{id,expected});
        setOauthStatus(prev=>({...prev,[id]:false}));
      }else{
        const status=await invoke<boolean>("mcp_oauth_status",{id,expected});
        setOauthStatus(prev=>({...prev,[id]:status}));
      }
    }catch(e){setError(message(e));}
    finally{setLoginFlow(null);setBusy(null);}
  };
  const cancelOAuth = async () => {
    if (!loginFlow) return;
    try {await invoke("mcp_oauth_cancel",{flowId:loginFlow});}
    catch(e){setError(message(e));}
  };

  if(task && selected)return <section className="settings mcp-manager">
    <header className="settings-head"><h2>{t("mcp.taskTitle")}</h2></header>
    <section className="mcp-call">
      <h3>{selected.id} / {selected.tool.name}</h3>
      <p role="status">{t(task.view.forms?.length?"mcp.formPending":taskStatusKey[task.view.status])}</p>
      <p>{t("mcp.taskNotice")}</p>
      <pre className="mcp-result">{args}</pre>
      {!!task.view.forms?.length&&<McpFormPanel key={JSON.stringify(task.view.forms)} forms={task.view.forms} t={t} disabled={busy!==null} onSubmit={responses=>void taskAction("update",responses)}/>}
      {error&&<div className="inline-error" role="alert">{error}</div>}
      <div className="mcp-card-actions">
        <button type="button" disabled={busy!==null} onClick={()=>void taskAction("cancel")}>{t("mcp.taskCancel")}</button>
        <button type="button" disabled={busy!==null} onClick={()=>void taskAction("discard")}>{t("mcp.taskDiscard")}</button>
      </div>
      {busy?.startsWith("task-")&&<LoadingBlock label={t("mcp.running")} lines={2}/>}
    </section>
  </section>;
  if(pending && selected) return <section className="settings mcp-manager">
    <header className="settings-head"><h2>{t("mcp.mrtrTitle")}</h2></header>
    <section className="mcp-call">
      <h3>{selected.id} / {selected.tool.name}</h3>
      <p>{t("mcp.mrtrNotice",{round:pending.round})}</p>
      <p>{t("mcp.arguments")}</p><pre className="mcp-result">{args}</pre>
      {error&&<div className="inline-error" role="alert">{error}</div>}
      <div className="mcp-card-actions">
        <button type="button" disabled={busy!==null} onClick={()=>void resumeState()}>{t("mcp.mrtrContinue")}</button>
        <button type="button" disabled={busy!==null} onClick={()=>void discardState()}>{t("mcp.mrtrDiscard")}</button>
      </div>
      {busy==="resume"&&<LoadingBlock label={t("mcp.running")} lines={3}/>}
    </section>
  </section>;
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

              {server.http && !server.http.bearer_env && <>
                <div className="mcp-oauth">
                  {server.http.oauth ? <>
                    <p><strong>{t("mcp.oauthConfigured")}</strong></p>
                    <p><code>{server.http.oauth.issuer}</code></p>
                    <p>{t("mcp.oauthClientId")}: <code>{server.http.oauth.client_id}</code></p>
                    <p>{t("mcp.oauthScopes")}: <code>{server.http.oauth.scopes.join(" ") || "—"}</code></p>
                    <p>{t("mcp.oauthNotice")}</p>
                    {oauthStatus[id]!==undefined&&<p role="status">{t(oauthStatus[id]?"mcp.oauthStored":"mcp.oauthMissing")}</p>}
                    <div className="mcp-card-actions">
                      <button type="button" disabled={busy!==null||dirty||!server.enabled} onClick={()=>void oauthAction(id,"login")}>{t("mcp.oauthLogin")}</button>
                      <button type="button" disabled={busy!==null||dirty} onClick={()=>void oauthAction(id,"status")}>{t("mcp.oauthStatus")}</button>
                      <button type="button" disabled={busy!==null||dirty} onClick={()=>void oauthAction(id,"logout")}>{t("mcp.oauthLogout")}</button>
                      <button type="button" disabled={busy!==null} onClick={()=>patch(id,{enabled:false,http:{...server.http!,oauth:undefined}})}>{t("mcp.oauthRemove")}</button>
                    </div>
                    {busy==="oauth-login:"+id&&<>
                      <LoadingBlock label={t("mcp.oauthWaiting")} lines={2}/>
                      <button type="button" disabled={!loginFlow} onClick={()=>void cancelOAuth()}>{t("mcp.oauthCancel")}</button>
                    </>}
                  </> : <>
                    <button type="button" disabled={busy!==null||dirty||!server.enabled||!server.http.url.startsWith("https://")} onClick={()=>void discoverOAuth(id)}>{t("mcp.oauthDiscover")}</button>
                    <p>{t("mcp.oauthIntro")}</p>
                  </>}
                  {oauthWizard?.id===id && <div className="mcp-oauth-wizard">
                    {oauthWizard.preview.metadataUrl&&<p>{t("mcp.oauthMetadata")}: <code>{oauthWizard.preview.metadataUrl}</code></p>}
                    {oauthWizard.preview.needsApproval ? <>
                      <p>{t("mcp.oauthApproveMetadataNotice")}</p>
                      <button type="button" disabled={busy!==null||dirty||!oauthWizard.preview.metadataUrl} onClick={()=>void discoverOAuth(id,oauthWizard.preview.metadataUrl)}>{t("mcp.oauthApproveMetadata")}</button>
                    </> : <>
                      <label>{t("mcp.oauthIssuer")}<select disabled={busy!==null||dirty} value={oauthWizard.issuer} onChange={e=>setOauthWizard({...oauthWizard,issuer:e.target.value})}>
                        <option value="">{t("mcp.oauthSelectIssuer")}</option>
                        {oauthWizard.preview.issuers.map(issuer=><option value={issuer} key={issuer}>{issuer}</option>)}
                      </select></label>
                      <label>{t("mcp.oauthClientId")}<input disabled={busy!==null||dirty} value={oauthWizard.clientId} onChange={e=>setOauthWizard({...oauthWizard,clientId:e.target.value})}/></label>
                      <label>{t("mcp.oauthScopes")}<input disabled={busy!==null||dirty} value={oauthWizard.scopes} onChange={e=>setOauthWizard({...oauthWizard,scopes:e.target.value})}/></label>
                      <p>{t("mcp.oauthConfigureNotice")}</p>
                      <button type="button" disabled={busy!==null||dirty||!oauthWizard.issuer||!oauthWizard.clientId.trim()} onClick={()=>void configureOAuth()}>{t("mcp.oauthConfigure")}</button>
                    </>}
                    <button type="button" disabled={busy!==null} onClick={()=>setOauthWizard(null)}>{t("common.close")}</button>
                  </div>}
                  {(busy==="oauth-discover:"+id||busy==="oauth-configure:"+id)&&<LoadingBlock label={t("mcp.connecting")} lines={2}/>}
                </div>
              </>}

              <details>
                <summary>{t("mcp.edit")}</summary>
                <label>{t("mcp.transport")}<select value={server.http ? "http" : "stdio"} disabled={busy!==null}
                  onChange={e=>patch(id,e.target.value==="http" ? {http:{url:""},stdio_protocol:undefined,command:"",args:[],env:[],cwd:null,enabled:false} : {http:undefined,enabled:false})}>
                  <option value="stdio">stdio</option><option value="http">Streamable HTTP</option>
                </select></label>
                {server.http ? <>
                  <label>{t("mcp.httpUrl")}<input value={server.http.url} disabled={busy!==null} placeholder="https://example.org/mcp"
                    onChange={e=>patch(id,{...(server.http?.oauth?{enabled:false}:{}),http:{...server.http!,url:e.target.value,oauth:undefined}})}/></label>
                  <label>{t("mcp.bearerEnv")}<input value={server.http.bearer_env??""} disabled={busy!==null||!!server.http.oauth}
                    onChange={e=>patch(id,{http:{...server.http!,bearer_env:e.target.value.trim()||undefined}})}/></label>
                  <label>{t("mcp.protocol")}<select value={server.http.protocol??"legacy"} disabled={busy!==null}
                    onChange={e=>patch(id,{enabled:false,http:{...server.http!,protocol:e.target.value==="stateless_2026"?"stateless_2026":undefined}})}>
                    <option value="legacy">{t("mcp.protocolLegacy")}</option>
                    <option value="stateless_2026">{t("mcp.protocolModern")}</option>
                  </select></label>
                  {server.http.protocol==="stateless_2026"&&<p>{t("mcp.protocolModernNotice")}</p>}
                  <p>{t("mcp.httpNotice")}</p>
                </> : <>
                <label>{t("mcp.protocol")}<select value={server.stdio_protocol??"legacy"} disabled={busy!==null}
                  onChange={e=>{patch(id,{enabled:false,stdio_protocol:e.target.value==="stateless_2026"?"stateless_2026":undefined});resetToolState(id);}}>
                  <option value="legacy">{t("mcp.protocolLegacy")}</option>
                  <option value="stateless_2026">{t("mcp.protocolModern")}</option>
                </select></label>
                {server.stdio_protocol==="stateless_2026"&&<p>{t("mcp.stdioModernNotice")}</p>}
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
                  onClick={() => {setSelected({id,tool});setArgs("{}");setApprove(false);setTaskOpt(false);setFormsOpt(false);setTaskNotice("");setResult("");}}>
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
        <label>{t("mcp.arguments")}<textarea className="mcp-json" value={args} disabled={busy !== null} onChange={e=>{setArgs(e.target.value);setApprove(false);setTaskOpt(false);setFormsOpt(false);}} rows={5}/></label>
        {snapshot?.registry.servers[selected.id]?.http&&stateOnlySupported(snapshot.registry.servers[selected.id])&&
          <label className="mcp-approval"><input type="checkbox" checked={taskOpt} disabled={busy!==null}
            onChange={e=>{setTaskOpt(e.target.checked);setFormsOpt(false);setApprove(false);}}/>{t("mcp.taskOptIn")}</label>}
        {taskOpt&&<label className="mcp-approval"><input type="checkbox" checked={formsOpt} disabled={busy!==null} onChange={e=>{setFormsOpt(e.target.checked);setApprove(false);}}/>{t("mcp.formOptIn")}</label>}
        <label className="mcp-approval"><input type="checkbox" checked={approve} disabled={busy!==null}
          onChange={e=>setApprove(e.target.checked)}/>{t("mcp.approve")}</label>
        <button disabled={!approve || busy!==null} onClick={()=>void call()}>{t("mcp.call")}</button>
        {busy==="call" && <LoadingBlock label={t("mcp.running")} lines={3}/>}
        {taskNotice&&<p role="status">{taskNotice}</p>}
        {result && <pre className="mcp-result">{result}</pre>}
      </section>}
    </>}
  </section>;
}
