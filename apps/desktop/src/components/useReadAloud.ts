import { useEffect, useRef, useState } from "react";

/** One explicitly started, local-only utterance at a time. Inspired by
 * LV24's Web Speech start watchdog; no browser/cloud voice fallback. */
type Status = "idle" | "starting" | "speaking" | "unavailable" | "failed";
interface SpeechState { id: string | null; status: Status }
const IDLE: SpeechState = {id:null,status:"idle"};
const START_TIMEOUT = 4000;
const MAX_TEXT = 32000;

export function speechLanguage(text:string):string {
  const han=(text.match(/\p{Script=Han}/gu)??[]).length;
  const cyr=(text.match(/\p{Script=Cyrillic}/gu)??[]).length;
  const latin=(text.match(/\p{Script=Latin}/gu)??[]).length;
  return han>0&&han>=Math.max(cyr,latin)?"zh":cyr>0&&cyr>=latin?"ru":"en";
}
export function spokenText(markdown:string):string {
  return markdown.replace(/```[\s\S]*?```/g," ")
    .replace(/!\[[^\]]*\]\([^)]+\)/g," ")
    .replace(/\[([^\]]+)\]\([^)]+\)/g,"$1")
    .replace(/^\s{0,3}#{1,6}\s+/gm,"")
    .replace(/[*_`]/g,"").trim();
}
function chunks(text:string):string[] {
  const parts:string[]=[];
  let rest=text;
  while(rest.length>300){
    let cut=rest.lastIndexOf(" ",300);
    if(cut<100)cut=300;
    // Avoid breaking a surrogate pair.
    if(/[\uD800-\uDBFF]/.test(rest[cut-1]??""))cut--;
    parts.push(rest.slice(0,cut).trim());rest=rest.slice(cut).trimStart();
  }
  if(rest.trim())parts.push(rest.trim());
  return parts;
}
export function useReadAloud() {
  const [state,setState]=useState<SpeechState>(IDLE);
  const token=useRef(0);
  const timer=useRef<number|null>(null);
  const utterance=useRef<SpeechSynthesisUtterance|null>(null);
  const owner=useRef<string|null>(null);
  function clearTimer(){
    if(timer.current!==null){window.clearTimeout(timer.current);timer.current=null;}
  }
  function reset(){
    token.current++;clearTimer();
    if(owner.current!==null)try{window.speechSynthesis?.cancel();}catch{/* unavailable engine */}
    owner.current=null;utterance.current=null;
  }
  function stop(){reset();setState(IDLE);}
  useEffect(()=>{
    // Warm the installed voice catalogue without speaking.
    try{window.speechSynthesis?.getVoices();}catch{/* unavailable engine */}
    return reset;
  },[]);
  function read(id:string,markdown:string){
    reset();
    const text=spokenText(markdown);
    if(!text||text.length>MAX_TEXT){setState({id,status:"failed"});return;}
    const synth=window.speechSynthesis;
    if(!synth||typeof SpeechSynthesisUtterance==="undefined"){setState({id,status:"unavailable"});return;}
    const lang=speechLanguage(text);
    let voice:SpeechSynthesisVoice|undefined;
    try{voice=synth.getVoices().filter(v=>v.localService&&v.lang.toLowerCase().split(/[-_]/)[0]===lang)
      .sort((a,b)=>Number(b.default)-Number(a.default))[0];}catch{/* unavailable */}
    if(!voice){setState({id,status:"unavailable"});return;}
    const parts=chunks(text);
    const generation=token.current;
    owner.current=id;
    function fail(){
      if(token.current!==generation)return;
      reset();setState({id,status:"failed"});
    }
    function speakPart(index:number){
      if(token.current!==generation)return;
      if(index>=parts.length){clearTimer();owner.current=null;utterance.current=null;setState(IDLE);return;}
      const item=new SpeechSynthesisUtterance(parts[index]!);
      utterance.current=item;item.voice=voice!;item.lang=voice!.lang;
      item.onstart=()=>{if(token.current===generation&&utterance.current===item){clearTimer();setState({id,status:"speaking"});}};
      item.onerror=()=>{if(utterance.current===item)fail();};
      item.onend=()=>{if(token.current===generation&&utterance.current===item){clearTimer();speakPart(index+1);}};
      setState({id,status:"starting"});
      timer.current=window.setTimeout(fail,START_TIMEOUT);
      try{synth.speak(item);}catch{fail();}
    }
    speakPart(0);
  }
  return {state,read,stop};
}
