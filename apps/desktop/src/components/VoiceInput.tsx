import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { Translate } from "./Header";

export interface VoiceConfig {enabled:boolean;endpoint:string;language:string;managed?:boolean}
interface EngineStatus {supported:boolean;installerAvailable:boolean;installed:boolean;running:boolean}
type Phase="idle"|"permission"|"recording"|"transcribing";
const MAX_BYTES=5*1024*1024-4096;
const MAX_MS=60000;
const FORMATS=["audio/webm;codecs=opus","audio/webm","audio/ogg;codecs=opus","audio/mp4;codecs=mp4a.40.2","audio/mp4"];
function errorText(e:unknown){return e instanceof Error?e.message:String(e);}
function encode(blob:Blob):Promise<string>{
  return new Promise((resolve,reject)=>{
    const reader=new FileReader();
    reader.onerror=()=>reject(Error("Audio encoding failed"));
    reader.onload=()=>{
      const result=String(reader.result??"");
      const comma=result.indexOf(",");
      if(comma<0)reject(Error("Audio encoding failed"));else resolve(result.slice(comma+1));
    };
    reader.readAsDataURL(blob);
  });
}

export function VoiceInput({t,disabled,onTranscript,onBusy,onClose}:{
  t:Translate;disabled:boolean;onTranscript:(text:string)=>void;onBusy:(busy:boolean)=>void;onClose:()=>void;
}){
  const [config,setConfig]=useState<VoiceConfig|null>(null);
  const [draft,setDraft]=useState<VoiceConfig|null>(null);
  const [phase,setPhase]=useState<Phase>("idle");
  const [loading,setLoading]=useState(true);
  const [error,setError]=useState("");
  const [health,setHealth]=useState<{ready:boolean;model:string|null}|null>(null);
  const checkHealth=async()=>{
    if(!config)return;
    setHealth(null);setError("");setLoading(true);
    try{setHealth(await invoke<{ready:boolean;model:string|null}>("voice_health",{expected:config}));}
    catch(e){setError(errorText(e));}finally{setLoading(false);}
  };
  const generation=useRef(0);
  const media=useRef<MediaStream|null>(null);
  const recorder=useRef<MediaRecorder|null>(null);
  const timer=useRef<number|null>(null);
  const request=useRef<string|null>(null);
  const chunks=useRef<Blob[]>([]);
  const size=useRef(0);
  const onBusyRef=useRef(onBusy);
  onBusyRef.current=onBusy;

  const [engine,setEngine]=useState<EngineStatus|null>(null);
  const [engineAction,setEngineAction]=useState<"install"|"start"|"stop"|"status"|null>(null);
  const [confirmInstall,setConfirmInstall]=useState(false);
  async function engineCommand(action:"install"|"start"|"stop"|"status"){
    if(!config?.managed||disabled||loading||phase!=="idle"||JSON.stringify(config)!==JSON.stringify(draft))return;
    const current=++generation.current;
    const requestId=Array.from(crypto.getRandomValues(new Uint8Array(16)),n=>n.toString(16).padStart(2,"0")).join("");
    setEngineAction(action);setLoading(true);setError("");setConfirmInstall(false);setHealth(null);
    onBusyRef.current(true);
    const cancellable=action==="install"||action==="start";
    if(cancellable)request.current=requestId;
    try{
      const result=await invoke<EngineStatus>("voice_engine_"+action,{expected:config,...(cancellable?{requestId}:{})});
      if(current===generation.current)setEngine(result);
    }catch(e){
      if(current===generation.current){setEngine(null);setError(errorText(e));}
    }finally{
      if(current===generation.current){request.current=null;setLoading(false);setEngineAction(null);onBusyRef.current(false);}
    }
  }

  function release(){
    if(timer.current!==null){window.clearTimeout(timer.current);timer.current=null;}
    const r=recorder.current;recorder.current=null;
    if(r){r.ondataavailable=null;r.onstop=null;r.onerror=null;if(r.state!=="inactive")try{r.stop();}catch{/* already stopped */}}
    media.current?.getTracks().forEach(track=>track.stop());media.current=null;
    chunks.current=[];size.current=0;
  }
  function invalidate(){
    generation.current++;
    const id=request.current;request.current=null;
    if(id!==null)void invoke("voice_cancel",{requestId:id}).catch(()=>undefined);
    release();onBusyRef.current(false);
  }
  function cancel(){invalidate();if(config?.managed&&phase==="transcribing")setEngine(null);setPhase("idle");}
  useEffect(()=>{
    let alive=true;
    void invoke<VoiceConfig>("voice_get").then(value=>{if(alive){setConfig(value);setDraft(value);}})
      .catch(e=>{if(alive)setError(errorText(e));}).finally(()=>{if(alive)setLoading(false);});
    return()=>{alive=false;invalidate();};
  },[]);
  useEffect(()=>{if(disabled)cancel();},[disabled]);
  async function save(){
    if(!draft||!config)return;
    setLoading(true);setError("");setEngine(null);setConfirmInstall(false);
    try{setHealth(null);const value=await invoke<VoiceConfig>("voice_save",{config:draft,expected:config});setConfig(value);setDraft(value);}
    catch(e){setError(errorText(e));}finally{setLoading(false);}
  }
  async function begin(){
    if(disabled||phase!=="idle"||!config?.enabled||loading||(config.managed&&!engine?.running)||JSON.stringify(config)!==JSON.stringify(draft))return;
    setError("");
    if(!navigator.mediaDevices?.getUserMedia||typeof MediaRecorder==="undefined"){setError(t("voice.micUnavailable"));return;}
    const mime=FORMATS.find(format=>MediaRecorder.isTypeSupported(format));
    if(!mime){setError(t("voice.micUnavailable"));return;}
    const current=++generation.current;
    setPhase("permission");onBusyRef.current(true);
    try{
      const stream=await navigator.mediaDevices.getUserMedia({audio:true,video:false});
      if(current!==generation.current){stream.getTracks().forEach(track=>track.stop());return;}
      media.current=stream;
      const r=new MediaRecorder(stream,{mimeType:mime,audioBitsPerSecond:64000});
      recorder.current=r;chunks.current=[];size.current=0;
      r.ondataavailable=event=>{
        if(current!==generation.current)return;
        size.current+=event.data.size;
        if(size.current>MAX_BYTES){cancel();setError(t("voice.tooLarge"));return;}
        if(event.data.size)chunks.current.push(event.data);
      };
      r.onerror=()=>{if(current===generation.current){cancel();setError(t("voice.recordFailed"));}};
      r.onstop=()=>{
        if(current!==generation.current)return;
        const audio=new Blob(chunks.current,{type:mime});
        release();
        if(audio.size===0||audio.size>MAX_BYTES){cancel();setError(t("voice.tooLarge"));return;}
        setPhase("transcribing");
        void (async()=>{
          try{
            const audioBase64=await encode(audio);
            if(current!==generation.current)return;
            const requestId=Array.from(crypto.getRandomValues(new Uint8Array(16)),n=>n.toString(16).padStart(2,"0")).join("");
            request.current=requestId;
            const text=await invoke<string>("voice_transcribe",{recording:{requestId,audioBase64,mime,expected:config}});
            if(current!==generation.current)return;
            onTranscript(text);
          }catch(e){if(current===generation.current){if(config.managed)setEngine(null);setError(errorText(e));}}
          finally{if(current===generation.current){request.current=null;setPhase("idle");onBusyRef.current(false);}}
        })();
      };
      r.start(500);setPhase("recording");
      timer.current=window.setTimeout(()=>{if(current===generation.current&&r.state==="recording")r.stop();},MAX_MS);
    }catch(e){if(current===generation.current){cancel();setError(t("voice.recordFailed")+" "+errorText(e));}}
  }
  const busy=phase!=="idle";
  const dirty=JSON.stringify(config)!==JSON.stringify(draft);
  return <section className="voice-panel" aria-label={t("voice.input")} onKeyDown={e=>{if(e.key==="Enter" && e.target instanceof HTMLInputElement)e.preventDefault();}}>
    <div className="agent-picker-title"><strong>{t("voice.input")}</strong><button type="button" onClick={onClose}>{t("common.close")}</button></div>
    <p>{t("voice.inputNotice")}</p>
    {error&&<p role="alert" className="inline-error">{error}</p>}
    {loading&&<p>{t("app.loading")}</p>}
    {draft&&<>
      <details open={!config?.enabled||draft.managed||undefined}>
        <summary>{t("voice.settings")}</summary>
        <label><input type="checkbox" checked={draft.enabled} disabled={busy||loading} onChange={e=>setDraft({...draft,enabled:e.target.checked})}/>{t("voice.enable")}</label>

        <label><input type="checkbox" checked={!!draft.managed} disabled={busy||loading} onChange={e=>{
          const next={...draft};if(e.target.checked)next.managed=true;else delete next.managed;
          setDraft(next);setEngine(null);setHealth(null);setConfirmInstall(false);
        }}/>{t("voice.managed")}</label>
        {!draft.managed&&<label>{t("voice.endpoint")}<input value={draft.endpoint} disabled={busy||loading} onChange={e=>setDraft({...draft,endpoint:e.target.value})}/></label>}

        <label>{t("voice.language")}<select value={draft.language} disabled={busy||loading} onChange={e=>setDraft({...draft,language:e.target.value})}>
          <option value="auto">Auto</option><option value="en">English</option><option value="ru">Русский</option><option value="zh">中文</option>
        </select></label>
        <button type="button" disabled={!dirty||busy||loading} onClick={()=>void save()}>{t("mcp.save")}</button>

        {draft.managed?<div className="voice-engine">
          <p>{t("voice.managedNotice")}</p>
          {engine&&<p role="status">{t(!engine.supported?"voice.engineUnsupported":engine.running?"voice.engineRunning":engine.installed?"voice.engineInstalled":engine.installerAvailable?"voice.engineMissing":"voice.engineNeedUv")}</p>}
          <div className="agent-approval-actions">
            <button type="button" disabled={dirty||busy||loading} onClick={()=>void engineCommand("status")}>{t("voice.engineStatus")}</button>
            <button type="button" disabled={dirty||busy||loading||!engine?.supported||!engine.installerAvailable||engine.installed} onClick={()=>setConfirmInstall(true)}>{t("voice.engineInstall")}</button>
            <button type="button" disabled={dirty||busy||loading||!config?.enabled||!engine?.installed||engine.running} onClick={()=>void engineCommand("start")}>{t("voice.engineStart")}</button>
            <button type="button" disabled={dirty||busy||loading||!engine?.running} onClick={()=>void engineCommand("stop")}>{t("voice.engineStop")}</button>
          </div>
          {confirmInstall&&<div className="voice-engine-confirm">
            <p>{t("voice.engineInstallNotice")}</p>
            <button type="button" disabled={dirty||busy||loading} onClick={()=>void engineCommand("install")}>{t("voice.engineConfirm")}</button>
            <button type="button" onClick={()=>setConfirmInstall(false)}>{t("common.close")}</button>
          </div>}
          {engineAction&&<p aria-live="polite">{t(engineAction==="install"?"voice.engineInstalling":engineAction==="start"?"voice.engineStarting":"app.loading")}</p>}
          {(engineAction==="install"||engineAction==="start")&&<button type="button" onClick={()=>{
            // Invalidate pending UI and request cancellation; require a fresh status.
            invalidate();setEngine(null);setLoading(false);setEngineAction(null);
          }}>{t("voice.cancel")}</button>}
        </div>:<>
          <button type="button" disabled={dirty||busy||loading} onClick={()=>void checkHealth()}>{t("voice.checkService")}</button>
          {health&&!dirty&&<p role="status">{t(health.ready?"voice.serviceReady":"voice.serviceNotReady")}{health.ready&&health.model?" \u00b7 "+health.model:""}</p>}
          <p>{t("voice.serviceHint")}</p>
        </>}

      </details>
      <div className="agent-approval-actions">
        {phase==="idle"?<button type="button" disabled={disabled||loading||dirty||!config?.enabled||!!config?.managed&&!engine?.running} onClick={()=>void begin()}>{t("voice.record")}</button>:<>
          <span className="voice-status" aria-live="polite">{t(phase==="permission"?"voice.permission":phase==="recording"?"voice.recording":"voice.transcribing")}</span>
          {phase==="recording"&&<button type="button" onClick={()=>{const r=recorder.current;if(r?.state==="recording")r.stop();}}>{t("voice.transcribe")}</button>}
          <button type="button" onClick={cancel}>{t("voice.cancel")}</button>
        </>}
      </div>
    </>}
  </section>;
}
