import {afterEach,describe,expect,it,vi} from "vitest";
import {act,cleanup,render,screen,waitFor,fireEvent} from "@testing-library/react";
import {mockIPC} from "@tauri-apps/api/mocks";
import {Composer} from "./Composer";
const t=((key:string)=>key) as Parameters<typeof Composer>[0]["t"];
const cfg={enabled:true,endpoint:"http://127.0.0.1:3792/transcribe",language:"auto"};
class FakeRecorder {
  static isTypeSupported(){return true;}
  state="inactive";
  ondataavailable:((e:{data:Blob})=>void)|null=null;
  onstop:(()=>void)|null=null;
  onerror:(()=>void)|null=null;
  start(){this.state="recording";}
  stop(){this.state="inactive";this.ondataavailable?.({data:new Blob(["fixture"],{type:"audio/webm"})});this.onstop?.();}
}
function setup(defer=false){
  const stop=vi.fn();
  const gum=vi.fn(async()=>({getTracks:()=>[{stop}]}));
  vi.stubGlobal("MediaRecorder",FakeRecorder);
  Object.defineProperty(navigator,"mediaDevices",{configurable:true,value:{getUserMedia:gum}});
  const calls=vi.fn();
  let resolveTranscript:(text:string)=>void=()=>undefined;
  mockIPC((cmd,args)=>{
    calls(cmd,args);
    if(cmd==="voice_get")return cfg;
    if(cmd==="voice_health")return {ready:true,model:"small"};
    if(cmd==="voice_transcribe")return defer?new Promise<string>(resolve=>{resolveTranscript=resolve;}):"dictated text";
    if(cmd==="voice_cancel")return undefined;
    throw Error("unexpected "+cmd);
  });
  const onSend=vi.fn();
  const view=render(<Composer t={t} streaming={false} disabled={false} onSend={onSend} onStop={()=>undefined} voiceScope="session-a"/>);
  return {calls,gum,stop,onSend,view,resolve:(text:string)=>resolveTranscript(text)};
}
async function record(){
  fireEvent.click(screen.getByRole("button",{name:"voice.input"}));
  fireEvent.click(await screen.findByRole("button",{name:"voice.record"}));
  await screen.findByText("voice.recording");
}
afterEach(()=>{cleanup();vi.unstubAllGlobals();delete (navigator as unknown as Record<string,unknown>).mediaDevices;});
describe("Voice input",()=>{
  it("checks only the saved local service without microphone access",async()=>{
    const {calls,gum}=setup();
    fireEvent.click(screen.getByRole("button",{name:"voice.input"}));
    fireEvent.click(await screen.findByRole("button",{name:"voice.checkService",hidden:true}));
    await screen.findByText("voice.serviceReady / small".replace(" / "," \u00b7 "));
    expect(gum).not.toHaveBeenCalled();
    expect(calls.mock.calls.map(c=>c[0])).toEqual(["voice_get","voice_health"]);
    expect(calls.mock.calls[1]?.[1]).toEqual({expected:cfg});
  });

  it("records only after explicit start, inserts into draft without sending",async()=>{
    const {calls,gum,stop,onSend}=setup();
    const box=screen.getByRole("textbox",{name:"chat.placeholder"}) as HTMLTextAreaElement;
    fireEvent.change(box,{target:{value:"existing"}});
    expect(gum).not.toHaveBeenCalled();
    await record();
    expect(gum).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByRole("button",{name:"voice.transcribe"}));
    await waitFor(()=>expect(box.value).toBe("existing dictated text"));
    expect(stop).toHaveBeenCalledTimes(1);
    expect(onSend).not.toHaveBeenCalled();
    const upload=calls.mock.calls.find(c=>c[0]==="voice_transcribe")?.[1] as {recording:{audioBase64:string;expected:unknown;mime:string}};
    expect(upload.recording.audioBase64).toBe("Zml4dHVyZQ==");
    expect(upload.recording.expected).toEqual(cfg);
    expect(upload.recording.mime).toBe("audio/webm;codecs=opus");
  });
  it("cancels recording without uploading",async()=>{
    const {calls,stop}=setup();
    await record();
    fireEvent.click(screen.getByRole("button",{name:"voice.cancel"}));
    expect(stop).toHaveBeenCalledTimes(1);
    expect(calls.mock.calls.some(c=>c[0]==="voice_transcribe")).toBe(false);
  });
  it("discards a late transcript after scope replacement and cancels its request",async()=>{
    const {calls,onSend,view,resolve}=setup(true);
    await record();
    fireEvent.click(screen.getByRole("button",{name:"voice.transcribe"}));
    await waitFor(()=>expect(calls.mock.calls.some(c=>c[0]==="voice_transcribe")).toBe(true));
    view.rerender(<Composer t={t} streaming={false} disabled={false} onSend={onSend} onStop={()=>undefined} voiceScope="session-b"/>);
    expect(calls.mock.calls.some(c=>c[0]==="voice_cancel")).toBe(true);
    await act(async()=>resolve("stale transcript"));
    expect((screen.getByRole("textbox",{name:"chat.placeholder"}) as HTMLTextAreaElement).value).toBe("");
    expect(onSend).not.toHaveBeenCalled();
  });
});

describe("Managed voice lifecycle",()=>{
  it("requires explicit status, install approval and start before recording; stops only managed engine",async()=>{
    const managed={...cfg,managed:true};
    let status={supported:true,installerAvailable:true,installed:false,running:false};
    const calls=vi.fn();
    const gum=vi.fn();
    Object.defineProperty(navigator,"mediaDevices",{configurable:true,value:{getUserMedia:gum}});
    mockIPC((cmd,args)=>{
      calls(cmd,args);
      if(cmd==="voice_get")return managed;
      if(cmd==="voice_engine_status")return status;
      if(cmd==="voice_engine_install"){status={...status,installed:true};return status;}
      if(cmd==="voice_engine_start"){status={...status,running:true};return status;}
      if(cmd==="voice_engine_stop"){status={...status,running:false};return status;}
      throw Error("unexpected "+cmd);
    });
    render(<Composer t={t} streaming={false} disabled={false} onSend={()=>undefined} onStop={()=>undefined} voiceScope="managed"/>);
    fireEvent.click(screen.getByRole("button",{name:"voice.input"}));
    const record=await screen.findByRole("button",{name:"voice.record"}) as HTMLButtonElement;
    expect(record.disabled).toBe(true);
    expect(calls.mock.calls.map(c=>c[0])).toEqual(["voice_get"]);
    fireEvent.click(screen.getByRole("button",{name:"voice.engineStatus"}));
    await screen.findByText("voice.engineMissing");
    fireEvent.click(screen.getByRole("button",{name:"voice.engineInstall"}));
    expect(calls.mock.calls.map(c=>c[0])).toEqual(["voice_get","voice_engine_status"]);
    fireEvent.click(screen.getByRole("button",{name:"voice.engineConfirm"}));
    await screen.findByText("voice.engineInstalled");
    expect(record.disabled).toBe(true);
    fireEvent.click(screen.getByRole("button",{name:"voice.engineStart"}));
    await screen.findByText("voice.engineRunning");
    expect(record.disabled).toBe(false);
    fireEvent.click(screen.getByRole("button",{name:"voice.engineStop"}));
    await screen.findByText("voice.engineInstalled");
    expect(record.disabled).toBe(true);
    expect(gum).not.toHaveBeenCalled();
    expect(calls.mock.calls.map(c=>c[0])).toEqual(["voice_get","voice_engine_status","voice_engine_install","voice_engine_start","voice_engine_stop"]);
    expect(calls.mock.calls[2]?.[1]).toMatchObject({expected:managed,requestId:expect.any(String)});
  });

  it("cancel installation uses the exact operation ID and ignores late completion",async()=>{
    const managed={...cfg,managed:true};
    const status={supported:true,installerAvailable:true,installed:false,running:false};
    const calls=vi.fn();
    let resolveInstall:(v:unknown)=>void=()=>undefined;
    mockIPC((cmd,args)=>{
      calls(cmd,args);
      if(cmd==="voice_get")return managed;
      if(cmd==="voice_engine_status")return status;
      if(cmd==="voice_engine_install")return new Promise(resolve=>{resolveInstall=resolve;});
      if(cmd==="voice_cancel")return undefined;
      throw Error("unexpected "+cmd);
    });
    render(<Composer t={t} streaming={false} disabled={false} onSend={()=>undefined} onStop={()=>undefined} voiceScope="managed"/>);
    fireEvent.click(screen.getByRole("button",{name:"voice.input"}));
    fireEvent.click(await screen.findByRole("button",{name:"voice.engineStatus"}));
    await screen.findByText("voice.engineMissing");
    fireEvent.click(screen.getByRole("button",{name:"voice.engineInstall"}));
    fireEvent.click(screen.getByRole("button",{name:"voice.engineConfirm"}));
    fireEvent.click(await screen.findByRole("button",{name:"voice.cancel"}));
    await act(async()=>resolveInstall({...status,installed:true}));
    expect(screen.queryByText("voice.engineInstalled")).toBeNull();
    const install=calls.mock.calls.find(c=>c[0]==="voice_engine_install")?.[1] as {requestId:string}|undefined;
    expect(install?.requestId).toBeTruthy();
    expect(calls.mock.calls.find(c=>c[0]==="voice_cancel")?.[1]).toEqual({requestId:install?.requestId});
  });
});
