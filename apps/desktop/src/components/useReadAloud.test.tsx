import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, render, screen, fireEvent } from "@testing-library/react";
import { MessageList } from "./MessageList";
import { speechLanguage, spokenText } from "./useReadAloud";

const t=((key:string)=>key) as Parameters<typeof MessageList>[0]["t"];
const messages=[{id:"answer",role:"assistant" as const,text:"Hello world",pending:false}];
class Utterance {
  voice:SpeechSynthesisVoice|null=null;
  lang="";
  onstart:(()=>void)|null=null;
  onend:(()=>void)|null=null;
  onerror:(()=>void)|null=null;
  constructor(public text:string){}
}
function engine(local=true){
  const items:Utterance[]=[];
  const synth={getVoices:()=>[{localService:local,lang:"en-US",default:true}],
    speak:vi.fn((u:Utterance)=>{items.push(u);}),cancel:vi.fn()};
  vi.stubGlobal("speechSynthesis",synth);
  vi.stubGlobal("SpeechSynthesisUtterance",Utterance);
  return {synth,items};
}
afterEach(()=>{cleanup();vi.useRealTimers();vi.unstubAllGlobals();});
describe("Local read-aloud",()=>{
  it("does not autoplay; starts and stops only on an explicit action",()=>{
    const {synth,items}=engine();
    render(<MessageList t={t} messages={messages} thinking={false}/>);
    expect(synth.speak).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button",{name:"voice.read"}));
    expect(items[0]?.text).toBe("Hello world");
    act(()=>items[0]?.onstart?.());
    expect(screen.getByText("voice.speaking")).toBeTruthy();
    fireEvent.click(screen.getByRole("button",{name:"voice.stop"}));
    expect(synth.cancel).toHaveBeenCalledTimes(1);
    act(()=>items[0]?.onend?.());
    expect(synth.speak).toHaveBeenCalledTimes(1);
  });
  it("does not send text to a remote voice",()=>{
    const {synth}=engine(false);
    render(<MessageList t={t} messages={messages} thinking={false}/>);
    fireEvent.click(screen.getByRole("button",{name:"voice.read"}));
    expect(synth.speak).not.toHaveBeenCalled();
    expect(screen.getByText("voice.unavailable")).toBeTruthy();
  });
  it("reports a silent engine and cancels on timeout",()=>{
    vi.useFakeTimers();
    const {synth}=engine();
    render(<MessageList t={t} messages={messages} thinking={false}/>);
    fireEvent.click(screen.getByRole("button",{name:"voice.read"}));
    act(()=>vi.advanceTimersByTime(4001));
    expect(synth.cancel).toHaveBeenCalledTimes(1);
    expect(screen.getByText("voice.failed")).toBeTruthy();
  });
  it("cleans up on transcript replacement and ignores stale callbacks",()=>{
    const {synth,items}=engine();
    const view=render(<MessageList t={t} messages={messages} thinking={false}/>);
    fireEvent.click(screen.getByRole("button",{name:"voice.read"}));
    view.rerender(<MessageList t={t} messages={[]} thinking={false}/>);
    expect(synth.cancel).toHaveBeenCalledTimes(1);
    act(()=>items[0]?.onstart?.());
    expect(screen.queryByText("voice.speaking")).toBeNull();
  });
  it("chooses speech language and omits Markdown markup",()=>{
    expect(speechLanguage("\u041f\u0440\u0438\u0432\u0435\u0442 \u043c\u0438\u0440")).toBe("ru");
    expect(speechLanguage("\u4f60\u597d\u4e16\u754c")).toBe("zh");
    expect(spokenText("## Hello **world** [link](https://example.test)")).toBe("Hello world link");
  });
});
