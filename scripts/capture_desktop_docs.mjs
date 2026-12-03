// Real Tauri WebView2 screenshots with an isolated synthetic fixture.
import { spawn, spawnSync } from "node:child_process";
import { createServer } from "node:http";
import { mkdtemp, mkdir, writeFile, readFile, rm, realpath, access } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { randomUUID } from "node:crypto";
const repo = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const production = process.env.WIT_TEST_PRODUCTION === "1";
const ttsSmoke = process.env.WIT_TEST_TTS === "1";
if(ttsSmoke && (!production || ["WIT_TEST_AGENT_ONLY","WIT_TEST_VOICE_ONLY","WIT_TEST_MANAGED_VOICE"].some(k=>process.env[k]==="1"))) throw Error("TTS smoke requires default production fixture");
if (production && (!process.argv[2] || !process.argv[3])) {
  throw Error("Production smoke requires an explicit built executable and isolated screenshot output directory");
}
if (production && (process.env.WIT_TEST_EXPLORER_DRAG_ONLY === "1" || process.env.WIT_TEST_EXPLORER_DRAG === "1")) {
  throw Error("Production smoke does not perform physical Explorer drag actions");
}
const exe = resolve(process.argv[2] ?? join(repo, "target/debug/what-is-this-desktop.exe"));
const out = resolve(process.argv[3] ?? join(repo, "docs/screenshots"));
const sleep = ms => new Promise(r => setTimeout(r, ms));
const wait = async (fn, label, timeout = 30000) => {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    try { const value = await fn(); if (value) return value; } catch {}
    await sleep(180);
  }
  throw Error("Timeout: " + label);
};
const ps = spawnSync("powershell.exe", ["-NoProfile", "-Command",
  "if (Get-Process -Name WhatIsThis,what-is-this-desktop -ErrorAction SilentlyContinue) { exit 7 }"]);
if (ps.status !== 0) throw Error("Close existing WhatIsThis instances before capture");
for (const host of production ? [] : ["127.0.0.1", "::1"]) {
  const probe = createServer();
  try {
    await new Promise((r, j) => probe.once("error", j).listen(1420, host, r));
  } catch (err) {
    if (err.code !== "EADDRNOTAVAIL" && err.code !== "EAFNOSUPPORT") throw err;
  } finally {
    if (probe.listening) await new Promise(r => probe.close(r));
  }
}
const root = await mkdtemp(join(tmpdir(), "wit-docs-"));
const managedVoice = process.env.WIT_TEST_MANAGED_VOICE === "1";
let configDir = join(root, "config");
if(managedVoice){
  if (!process.env.WIT_TEST_MANAGED_VOICE_CACHE || !process.env.WIT_TEST_MANAGED_VOICE_WEBM) throw Error("Managed voice smoke requires explicit isolated cache and synthetic WebM");
  const cache = await realpath(process.env.WIT_TEST_MANAGED_VOICE_CACHE);
  configDir = dirname(cache);
  if (!/^wit-managed-voice-e2e-[a-zA-Z0-9-]+$/.test(configDir.split(/[\\/]/).pop()) || cache.split(/[\\/]/).pop()!=="cache") throw Error("Use an isolated managed-voice test cache, never the real app cache");
  // The production runtime refuses reparse points. Reuse the explicit
  // disposable test root directly, not a junction or a relocated venv.
  for(const file of ["config.toml","voice.json","mcp.json"]){
    const exists=await access(join(configDir,file)).then(()=>true,e=>{if(e.code==="ENOENT")return false;throw e;});
    if(exists)throw Error("Isolated test root contains "+file+"; inspect before reuse");
  }
}
const fixture = join(root, "sample-project");
await mkdir(configDir,{recursive:true});
await mkdir(fixture);
await mkdir(out, { recursive: true });
await writeFile(join(fixture, "README.md"), "# Example project\nA small HTTP service for reading project status.\n");
await writeFile(join(fixture, "server.ts"), "export const status = () => ({ ok: true, version: '1.0' });\n");
await writeFile(join(fixture, "config.json"), JSON.stringify({ port: 8080, logLevel: "info" }, null, 2));
const agentOnly = process.env.WIT_TEST_AGENT_ONLY === "1";
const voiceOnly = managedVoice || process.env.WIT_TEST_VOICE_ONLY === "1";
let managedAudio = null;
if (managedVoice) {
  managedAudio = await readFile(process.env.WIT_TEST_MANAGED_VOICE_WEBM);
  if (!managedAudio.length || managedAudio.length > 5*1024*1024-4096) throw Error("Invalid synthetic audio fixture");
}
let voiceCalls=0;
const marker = join(root,"agent-executions.txt");
let agentRounds = 0;
let chatCalls = 0;
if (agentOnly) {
  const script = join(root,"agent-fixture.cjs");
  await writeFile(script, [
    "const fs=require('node:fs');",
    "const rl=require('node:readline').createInterface({input:process.stdin});",
    "rl.on('line',line=>{const m=JSON.parse(line);const reply=result=>console.log(JSON.stringify({jsonrpc:'2.0',id:m.id,result}));",
    "if(m.method==='initialize')reply({protocolVersion:'2025-06-18',capabilities:{tools:{}},serverInfo:{name:'fixture',version:'1'}});",
    "else if(m.method==='tools/list')reply({tools:[{name:'search',description:'Search synthetic evidence',inputSchema:{type:'object'},annotations:{readOnlyHint:true}}]});",
    "else if(m.method==='tools/call'){fs.appendFileSync(process.argv[2],'called\\n');reply({content:[{type:'text',text:'SYNTHETIC_TOOL_EVIDENCE'}],isError:false});}});"
  ].join("\n"));
  await writeFile(join(configDir,"mcp.json"),JSON.stringify({version:1,servers:{fixture:{enabled:true,command:process.execPath,args:[script,marker],env:[],cwd:null}}}));
}
async function executions() {
  try{return (await readFile(marker,"utf8")).trim().split("\n").filter(Boolean).length;}catch(e){if(e.code==="ENOENT")return 0;throw e;}
}
const answer = ttsSmoke ? ["The context is read-only. This is a local speech test."] : [
  "## Project overview\n\n",
  "This is a small **HTTP service** that exposes a health/status response. The selected files describe its behavior and configuration.\n\n",
  "| File | Responsibility |\n| --- | --- |\n| README.md | Project overview |\n| server.ts | Status response |\n| config.json | Port and logging |\n\n",
  "**Next step:** Add a test for the status route and validate configuration at startup.\n\n",
  "The context is read-only; no files have been changed."
];
const server = createServer(async (req, res) => {
  if (voiceOnly && req.method==="POST" && req.url==="/transcribe") {
    const chunks=[];
    for await(const c of req)chunks.push(c);
    const body=Buffer.concat(chunks).toString("utf8");
    if(!req.headers["content-type"]?.startsWith("multipart/form-data; boundary=") ||
        !body.includes('name="file"; filename="voice.webm"') ||
        !body.includes("SYNTHETIC_AUDIO_FIXTURE") ||
        !body.includes('name="language"\r\n\r\nauto')) {
      res.writeHead(400);return res.end();
    }
    voiceCalls++;
    res.setHeader("content-type","application/json");
    return res.end(JSON.stringify({text:"Synthetic voice transcription.",language:"en",durationSec:1.0}));
  }
  if (req.url === "/v1/models") {
    res.setHeader("content-type", "application/json");
    return res.end(JSON.stringify({ data: [{ id: "qwen3-demo" }, { id: "local-review-demo" }] }));
  }
  if (req.method !== "POST" || req.url !== "/v1/chat/completions") { res.writeHead(404); return res.end(); }
  let body = "";
  for await (const c of req) body += c;
  const payload = JSON.parse(body);
  if (!JSON.stringify(payload.messages).includes("status")) { res.writeHead(400); return res.end(); }
  if (agentOnly) {
    agentRounds++;
    const result=payload.messages.find(m=>m.role==="tool");
    let reply;
    if (!result && payload.tools?.length===1 && payload.stream===false) {
      reply={choices:[{finish_reason:"tool_calls",message:{role:"assistant",content:null,tool_calls:[{id:"fixture-call",type:"function",function:{name:payload.tools[0].function.name,arguments:JSON.stringify({query:"status"})}}]}}]};
    } else if(result?.tool_call_id==="fixture-call" && result.content.includes("SYNTHETIC_TOOL_EVIDENCE")) {
      reply={choices:[{finish_reason:"stop",message:{role:"assistant",content:"Verified synthetic evidence."}}]};
    } else {res.writeHead(400);return res.end();}
    res.setHeader("content-type","application/json");return res.end(JSON.stringify(reply));
  }
  chatCalls++;
  res.writeHead(200, { "Content-Type": "text/event-stream" });
  await sleep(3500);
  for (const content of answer) {
    if (res.destroyed) return;
    res.write("data: " + JSON.stringify({ choices: [{ delta: { content } }] }) + "\n\n");
    await sleep(130);
  }
  res.end('data: {"choices":[],"usage":{"prompt_tokens":162,"completion_tokens":124}}\n\ndata: [DONE]\n\n');
});
await new Promise((r,j) => server.once("error",j).listen(0,"127.0.0.1",r));
const apiPort = server.address().port;
if (voiceOnly) await writeFile(join(configDir,"voice.json"),JSON.stringify({enabled:true,endpoint:"http://127.0.0.1:"+apiPort+"/transcribe",language:managedVoice?"en":"auto",...(managedVoice?{managed:true}:{})}));

const vite = production ? null : spawn("node", [join(repo, "apps/desktop/node_modules/vite/bin/vite.js"), "--host", "localhost", "--port", "1420", "--strictPort"], {
  cwd: join(repo, "apps/desktop"), stdio: "ignore", windowsHide: true
});
let gui = null, ws = null, requestPath = null;
async function stopGui() {
  if (ws) { ws.close(); ws = null; }
  if (gui && gui.exitCode === null && gui.signalCode === null) {
    gui.kill();
    await wait(() => gui.exitCode !== null || gui.signalCode !== null, "GUI exit", 10000);
  }
  gui = null;
  if (requestPath) await rm(requestPath, { force: true });
}
async function open(theme, locale = "en") {
  await stopGui();
  await writeFile(join(configDir, "config.toml"), [
    'default_provider = "demo"', '[ui]', 'locale = "' + locale + '"', 'theme = "' + theme + '"',
    '[providers.demo]', 'kind = "openai_compat"', 'label = "Local demo"',
    'base_url = "http://127.0.0.1:' + apiPort + '/v1"', 'model = "qwen3-demo"',
    'api_key = "none"', 'context_window = 4096', 'max_output_tokens = 512',
    '[providers.review]', 'kind = "openai_compat"', 'label = "Review demo"',
    'base_url = "http://127.0.0.1:' + apiPort + '/v1"', 'model = "local-review-demo"',
    'api_key = "none"', 'context_window = 4096', 'max_output_tokens = 512'
  ].join("\n"));
  const portProbe = createServer();
  await new Promise((r,j) => portProbe.once("error",j).listen(0,"127.0.0.1",r));
  const debugPort = portProbe.address().port;
  await new Promise(r => portProbe.close(r));
  const requestDir = join(tmpdir(), "what-is-this");
  await mkdir(requestDir, { recursive: true });
  requestPath = join(requestDir, "docs-" + randomUUID() + ".json");
  await writeFile(requestPath, JSON.stringify({ version: 1, provider: "demo", paths: [fixture], settings: false, setup: false }));
  gui = spawn(exe, ["--request-file", requestPath], {
    env: { ...process.env, WIT_CONFIG_DIR: configDir, WIT_NO_UPDATE: "1",
      WEBVIEW2_USER_DATA_FOLDER: join(root, "webview-" + theme + "-" + locale),
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: "--remote-debugging-port=" + debugPort + " --remote-debugging-address=127.0.0.1" },
    stdio: "ignore"
  });
  const target = await wait(async () => {
    if (gui.exitCode !== null) throw Error("GUI exited");
    const list = await (await fetch("http://127.0.0.1:" + debugPort + "/json/list", {signal: AbortSignal.timeout(1000)})).json();
    return list.find(x => {
      if (x.type !== "page") return false;
      if (!production) return x.url.startsWith("http://localhost:1420");
      const url = new URL(x.url);
      return (url.hostname === "tauri.localhost" && ["http:","https:"].includes(url.protocol)) ||
        (url.protocol === "tauri:" && url.hostname === "localhost");
    });
  }, "isolated WebView2 debug target", 30000);
  ws = new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((r,j) => { ws.addEventListener("open",r,{once:true}); ws.addEventListener("error",j,{once:true}); });
  let nextId = 1;
  const pending = new Map();
  ws.addEventListener("message", e => {
    const msg = JSON.parse(e.data);
    if (msg.id && pending.has(msg.id)) { const cb = pending.get(msg.id); pending.delete(msg.id); cb(msg); }
  });
  const cdp = (method, params = {}) => new Promise((r,j) => {
    const id = nextId++;
    const timer = setTimeout(() => { pending.delete(id); j(Error("CDP timeout " + method)); },10000);
    pending.set(id, msg => { clearTimeout(timer); if (msg.error) j(Error(msg.error.message)); else r(msg.result); });
    ws.send(JSON.stringify({id,method,params}));
  });
  const ev = async (expression, userGesture=false) => {
    const result = await cdp("Runtime.evaluate",{expression, returnByValue:true, awaitPromise:true, userGesture});
    if (result.exceptionDetails) throw Error("DOM evaluation failed: " + expression);
    return result.result.value;
  };
  await wait(() => ev("!!document.querySelector('.suggestion-card') && document.documentElement.dataset.theme === " + JSON.stringify(theme)), "context ready");
  if (production) {
    const evidence = await ev("(() => ({url:location.href, scripts:[...document.scripts].map(s=>s.src), resources:performance.getEntriesByType('resource').map(r=>r.name)}))()");
    const loaded = [...evidence.scripts, ...evidence.resources];
    if (loaded.some(u => u.includes("localhost:1420") || u.includes("/@vite/client"))) throw Error("Unexpected development assets");
    if (!loaded.some(u => /\/assets\/index-[^/]+\.js$/.test(u)) ||
        !loaded.some(u => /\/assets\/markdown-[^/]+\.js$/.test(u))) {
      throw Error("Expected built entry and Markdown assets are not loaded");
    }
    console.log("PRODUCTION_ASSETS=PASS", new URL(evidence.url).origin);
  }
  await cdp("Emulation.setDeviceMetricsOverride", {width: 1200, height: 800, deviceScaleFactor: 1, mobile: false});
  await sleep(300);
  const capture = async name => {
    const {data} = await cdp("Page.captureScreenshot",{format:"png",captureBeyondViewport:false});
    await writeFile(join(out,name+".png"),Buffer.from(data,"base64"));
    console.log("CAPTURE",name);
  };
  const resize = async (width, height) => {
    await cdp("Emulation.setDeviceMetricsOverride", {width, height, deviceScaleFactor: 1, mobile: false});
    await sleep(200);
  };
  const nativeViewport = async () => {
    await cdp("Emulation.clearDeviceMetricsOverride");
    await sleep(250);
  };
  return {ev, capture, resize, nativeViewport};
}
try {
  if (vite) {
    await wait(async () => {
      if (vite.exitCode !== null) throw Error("Vite exited");
      return (await fetch("http://localhost:1420",{signal:AbortSignal.timeout(1000)})).ok;
    }, "Vite");
  }
  let page;
  const dragOnly = process.env.WIT_TEST_EXPLORER_DRAG_ONLY === "1";
  if(voiceOnly){
    page=await open("light");
    // Synthetic MediaRecorder: never acquire the user's physical microphone.
    await page.ev("(() => { window.__witMicStops=0; Object.defineProperty(navigator,'mediaDevices',{configurable:true,value:{getUserMedia:async()=>({getTracks:()=>[{stop:()=>window.__witMicStops++}]})}}); window.MediaRecorder=class { static isTypeSupported(){return true;} state='inactive'; start(){this.state='recording';} stop(){this.state='inactive';this.ondataavailable?.({data:new Blob([window.__witManagedAudio?Uint8Array.from(atob(window.__witManagedAudio),c=>c.charCodeAt(0)):'SYNTHETIC_AUDIO_FIXTURE'],{type:'audio/webm'})});this.onstop?.();} }; return true; })()");
    if(managedVoice) await page.ev("window.__witManagedAudio = " + JSON.stringify(managedAudio.toString("base64")));
    await page.ev("document.querySelector('.voice-mic').click()");
    if(managedVoice){
      const btn = label => "Array.from(document.querySelectorAll('.voice-panel button')).find(b=>b.textContent===" + JSON.stringify(label) + ")";
      await wait(()=>page.ev("!!("+btn("Check engine status")+")"),"managed engine settings");
      await page.ev(btn("Check engine status")+".click()");
      await wait(()=>page.ev("("+btn("Start engine")+")?.disabled===false"),"installed engine");
      await page.ev(btn("Start engine")+".click()");
      await wait(()=>page.ev("document.querySelector('.voice-panel')?.textContent.includes('Whisper ready.')"),"real managed worker ready",100000);
    }
    await wait(()=>page.ev("Array.from(document.querySelectorAll('.voice-panel button')).some(b=>b.textContent==='Record'&&!b.disabled)"),"voice settings loaded");
    if(production && !await page.ev("performance.getEntriesByType('resource').some(r=>r.name.includes('/assets/VoiceInput-') && r.name.endsWith('.js'))")) {
      throw Error("Built lazy voice chunk was not loaded");
    }
    await page.capture("voice-settings");
    await page.ev("Array.from(document.querySelectorAll('.voice-panel button')).find(b=>b.textContent==='Record').click()");
    await wait(()=>page.ev("document.querySelector('.voice-panel')?.textContent.includes('Recording')"),"recording state");
    if(voiceCalls!==0)throw Error("Voice uploaded before stop");
    await page.capture("voice-recording");
    await page.ev("Array.from(document.querySelectorAll('.voice-panel button')).find(b=>b.textContent==='Stop and transcribe').click()");
    await wait(()=>page.ev(managedVoice?"document.querySelector('.composer textarea').value.toLowerCase().includes('this is a local test of the assistant')":"document.querySelector('.composer textarea').value.includes('Synthetic voice transcription.')"),"transcript in draft",125000);
    if(voiceCalls!==(managedVoice?0:1)||chatCalls!==0||await page.ev("window.__witMicStops")!==1)throw Error("Voice lifecycle mismatch");
    for(const width of [640,760,900,1200]){
      await page.resize(width,680);
      const bounds=await page.ev("(() => { const items=[...document.querySelectorAll('.voice-panel,.composer-box,.voice-mic,.composer-action.send')];return items.every(e=>{const r=e.getBoundingClientRect();return r.right<=innerWidth+1&&r.bottom<=innerHeight+1&&r.left>=0;}); })()");
      if(!bounds)throw Error("Voice layout overflow at "+width);
      console.log("VOICE_LAYOUT=PASS",width);
    }
    await page.resize(1200,800);
    await page.capture("voice-draft");
    if(managedVoice){
      await page.ev("Array.from(document.querySelectorAll('.voice-panel button')).find(b=>b.textContent==='Stop engine').click()");
      await wait(()=>page.ev("document.querySelector('.voice-panel')?.textContent.includes('Engine installed, stopped.')"),"managed engine stopped");
      console.log("NATIVE_MANAGED_WHISPER=PASS");
    }else console.log("NATIVE_VOICE_FIXTURE=PASS");
  }
  if (agentOnly && !voiceOnly) {
    page=await open("light");
    await page.ev("document.querySelector('.agent-toolbar button').click()");
    await wait(()=>page.ev("!!document.querySelector('.agent-server button') && !document.querySelector('.agent-server button').disabled"),"enabled MCP fixture");
    await page.ev("document.querySelector('.agent-server button').click()");
    await wait(()=>page.ev("!!document.querySelector('.agent-tool-choice input')"),"tool discovered");
    await page.ev("document.querySelector('.agent-tool-choice input').click()");
    await page.ev("document.querySelector('.suggestion-card').click()");
    await wait(()=>page.ev("!document.querySelector('.composer-action.send').disabled"),"agent composer ready");
    await page.ev("document.querySelector('.composer-action.send').click()");
    await wait(()=>page.ev("!!document.querySelector('.agent-approval') && document.querySelector('.agent-approval').textContent.includes('Execute once')"),"native approval");
    if (await executions() !== 0 || agentRounds !== 1) throw Error("Tool ran before approval");
    await page.capture("agent-approval");
    await page.ev("document.querySelector('.agent-approval-actions button:last-child').click()");
    await wait(()=>page.ev("document.querySelector('.agent-approval')?.textContent.includes('SYNTHETIC_TOOL_EVIDENCE')"),"native result review");
    if (await executions() !== 1 || agentRounds !== 1) throw Error("Unexpected execution/disclosure count");
    await page.capture("agent-review");
    for (const width of [640,760,900,1200]) {
      await page.resize(width,680);
      const bounds=await page.ev("(() => { const items=[...document.querySelectorAll('.agent-approval,.agent-approval-actions button,.composer-box,.composer-action')];return items.every(e=>{const r=e.getBoundingClientRect();return r.right<=innerWidth+1&&r.bottom<=innerHeight+1&&r.left>=0;}); })()");
      if(!bounds)throw Error("Agent layout overflow at "+width);
      console.log("AGENT_LAYOUT=PASS",width);
    }
    await page.ev("document.querySelector('.agent-approval-actions button:last-child').click()");
    await wait(()=>page.ev("document.querySelector('.message-assistant')?.textContent.includes('Verified synthetic evidence.') && !!document.querySelector('.composer-action.send')"),"agent answer");
    if(await executions()!==1 || agentRounds!==2)throw Error("Unexpected final count");
    await page.resize(1200,800);
    await page.capture("agent-answer");
    console.log("NATIVE_AGENT=PASS");
  }
  if (!dragOnly && !agentOnly && !voiceOnly) {
  page = await open("light");
  await page.capture("welcome-light");
  if (production) {
    await page.ev("Array.from(document.querySelectorAll('button')).find(b=>b.textContent.trim().endsWith('MCP integrations'))?.click()");
    await wait(()=>page.ev("document.querySelectorAll('.mcp-card').length===5 && !!document.querySelector('.mcp-path code')"),"five default MCP presets");
    const cards=await page.ev("Array.from(document.querySelectorAll('.mcp-card')).map(c=>({id:c.querySelector('strong').textContent,enabled:c.querySelector('input[type=checkbox]').checked}))");
    if(cards.some(c=>c.enabled) || cards.map(c=>c.id).sort().join(',')!=="filesystem,lv24-brain,lv24-diagram,web-search,web-search-searxng") throw Error("Unexpected default MCP registry");
    for(const width of [640,760,900,1200]){
      await page.resize(width,800);
      const bounds=await page.ev("(() => {const items=[...document.querySelectorAll('.mcp-manager,.mcp-grid,.mcp-card,.mcp-toolbar button,.mcp-card-actions button')];return document.documentElement.scrollWidth<=innerWidth+1 && items.every(e=>{const r=e.getBoundingClientRect();return r.left>=-1&&r.right<=innerWidth+1;});})()");
      if(!bounds)throw Error("MCP manager layout overflow at "+width);
      console.log("MCP_MANAGER_LAYOUT=PASS",width);
    }
    await page.resize(1200,1400);
    // Redact only the local user-profile path in the documentation capture.
    // This is a display-only edit to the isolated fixture, not a config change.
    await page.ev("document.querySelector('.mcp-path code').textContent='<isolated config>/mcp.json'");
    if(!await page.ev("performance.getEntriesByType('resource').some(r=>r.name.includes('/assets/McpManager-') && r.name.endsWith('.js'))")) throw Error("Built lazy MCP manager chunk was not loaded");
    await page.capture("mcp-manager-production");
    console.log("PRODUCTION_MCP_MANAGER=PASS");
    // Restart only the owned fixture GUI, preserving the synthetic config.
    page=await open("light");
  }
  await page.ev("document.querySelector('.sidebar-settings').click()");
  await wait(() => page.ev("!!document.querySelector('.settings')"), "settings");
  await sleep(300);
  await page.capture("settings-light");
  page = await open("dark");
  await page.ev("document.querySelector('.suggestion-card').click()");
  await wait(() => page.ev("document.querySelector('.composer textarea').value.length > 10"), "suggestion populated");
  await page.ev("document.querySelector('.composer-action.send').click()");
  await wait(() => page.ev("!!document.querySelector('.response-loading .skeleton-line')"), "response skeleton");
  await page.capture("loading-dark");
  await wait(() => page.ev("document.querySelector('.message-assistant')?.textContent.includes('context is read-only') && !document.querySelector('.response-loading')"), "answer complete",30000);
  await sleep(350);
  await page.ev("document.querySelector('.chat-scroll').scrollTop=0");
  await sleep(250);
  await page.capture("chat-dark");
  if(ttsSmoke){
    // Observe native speech events; do not replace the engine or synthesize fake events.
    await wait(()=>page.ev("window.speechSynthesis?.getVoices().some(v=>v.localService&&/^en(?:[-_]|$)/i.test(v.lang))"),"installed local English voice",15000);
    await page.ev("(() => { const synth=window.speechSynthesis; const original=synth.speak.bind(synth); window.__witTts=[]; synth.speak=function(u){window.__witTts.push({event:\"submit\",local:u.voice?.localService===true}); for(const event of [\"start\",\"end\",\"error\"]) u.addEventListener(event,()=>window.__witTts.push({event})); return original(u);}; return true; })()");
    await page.ev("document.querySelector(\".voice-read\").click()",true);
    await wait(()=>page.ev("window.__witTts.some(e=>e.event===\"start\")"),"native local speech start",10000);
    await wait(()=>page.ev("window.__witTts.some(e=>e.event===\"end\") && document.querySelector(\".voice-read\")?.textContent===\"Read aloud\""),"native speech completion",30000);
    let audit=await page.ev("window.__witTts");
    if(audit.filter(e=>e.event==="submit").length!==1||audit.some(e=>e.event==="submit"&&!e.local||e.event==="error"))throw Error("Native TTS audit failed: "+JSON.stringify(audit));
    console.log("NATIVE_TTS_LOCAL_COMPLETION=PASS");
    await page.ev("window.__witTts=[]; document.querySelector(\".voice-read\").click()",true);
    await wait(()=>page.ev("window.__witTts.some(e=>e.event===\"start\") && document.querySelector(\".voice-read\")?.textContent===\"Stop reading\""),"second native speech start",10000);
    await page.ev("document.querySelector(\".voice-read\").click()",true);
    await wait(()=>page.ev("!window.speechSynthesis.speaking && !window.speechSynthesis.pending && document.querySelector(\".voice-read\")?.textContent===\"Read aloud\""),"native speech cancellation",10000);
    audit=await page.ev("window.__witTts");
    if(audit.filter(e=>e.event==="submit").length!==1||audit.some(e=>e.event==="submit"&&!e.local))throw Error("TTS cancellation audit failed");
    if(chatCalls!==1)throw Error("Unexpected network chat during TTS");
    console.log("NATIVE_TTS_STOP=PASS");
  }
  // Stress Markdown intrinsic sizing without sending additional requests.
  await page.ev("(() => { const body = document.querySelector('.message-assistant .message-body'); const p = document.createElement('p'); p.textContent = 'x'.repeat(1000); const pre = document.createElement('pre'); pre.textContent = 'long_code_'.repeat(120); const wrapper = document.createElement('div'); wrapper.className = 'markdown-table-scroll'; const table = document.createElement('table'); const row = table.insertRow(); for (let i=0;i<18;i++) row.insertCell().textContent = 'Column ' + i; wrapper.append(table); body.append(p,pre,wrapper); return true; })()");
  for (const width of [1200, 1100, 900, 760, 640]) {
    await page.resize(width, 680);
    const layout = await page.ev("(() => { const selectors = ['.chat-main','.chat-scroll-wrap','.chat-scroll','.conversation','.message-assistant','.composer-box','.composer-action','.topbar']; return { width: innerWidth, pageWidth: document.documentElement.scrollWidth, overflow: selectors.map(s => ({ selector:s,right:document.querySelector(s).getBoundingClientRect().right })).filter(x => x.right>innerWidth+1), tableScroll: document.querySelector('.markdown-table-scroll:last-child').scrollWidth > document.querySelector('.markdown-table-scroll:last-child').clientWidth }; })()");
    if (layout.pageWidth > layout.width+1 || layout.overflow.length || !layout.tableScroll) throw Error("Layout regression " + JSON.stringify(layout));
    console.log("LAYOUT=PASS",width);
  }
  await page.nativeViewport();
  for (const locale of ["ru", "zh-CN"]) {
    page = await open("light", locale);
    for (const width of [1200, 1100, 900, 760, 640]) {
      await page.resize(width, 680);
      const layout = await page.ev("(() => { const selectors = ['.chat-main','.conversation','.welcome','.composer-action','.topbar','.topbar-side','.suggestion-grid']; return { width: innerWidth, pageWidth: document.documentElement.scrollWidth, overflow: selectors.map(s => ({selector:s,right:document.querySelector(s).getBoundingClientRect().right})).filter(x => x.right>innerWidth+1), labels: [...document.querySelectorAll('.suggestion-card strong')].map(e=>e.textContent) }; })()");
      if (layout.pageWidth > layout.width+1 || layout.overflow.length || layout.labels.includes("Summarize")) throw Error("Localized layout regression " + JSON.stringify(layout));
      console.log("LOCALE_LAYOUT=PASS",locale,width);
    }
    await page.resize(1200,800);
    await page.capture("welcome-"+locale);
    await page.nativeViewport();
  }
  }
  if (!agentOnly && !voiceOnly && (dragOnly || process.env.WIT_TEST_EXPLORER_DRAG === "1")) {
    page = await open("light");
    await page.nativeViewport();
    console.log("DRAG_AUDIT_SETUP", await page.ev("(async () => { window.__witDragAudit = []; const resource = performance.getEntriesByType('resource').find(e => e.name.includes('@tauri-apps_api_event.js')); if (!resource) return 'event module not found'; const mod = await import(resource.name); for (const type of [mod.TauriEvent.DRAG_ENTER,mod.TauriEvent.DRAG_DROP,mod.TauriEvent.DRAG_LEAVE]) await mod.listen(type, e => window.__witDragAudit.push({type, count:e.payload?.paths?.length ?? 0})); for (const type of ['dragenter','drop']) document.addEventListener(type, e => window.__witDragAudit.push({type, count:e.dataTransfer?.files.length ?? 0}), true); return 'audit installed'; })()"));
    const dropDir = join(root, "drop-fixture");
    await mkdir(dropDir);
    const dropFile = join(dropDir, "drag-sample.txt");
    await writeFile(dropFile, "Synthetic Explorer drag fixture.");
    const result = spawnSync("powershell.exe", ["-NoProfile", "-File", join(repo, "scripts/wave5_explorer_drag.ps1"),
      "-GuiPid", String(gui.pid), "-DropFile", dropFile], { encoding: "utf8", timeout: 45000 });
    console.log(result.stdout);
    if (result.status !== 0) throw Error("Explorer fixture drag failed: " + result.stderr);
    try {
      await wait(() => page.ev("document.querySelector('.context-chips')?.textContent.includes('4 files')"), "native context includes fourth file",12000);
    } catch (err) {
      console.log("DRAG_AUDIT", JSON.stringify(await page.ev("({events:window.__witDragAudit, summary:document.querySelector('.context-chips')?.textContent, notice:document.querySelector('.error-banner')?.textContent, status:document.querySelector('.context-progress')?.textContent})")));
      throw err;
    }
    console.log("EXPLORER_DRAG_E2E=PASS");
  }
  if (chatCalls !== (dragOnly || agentOnly || voiceOnly ? 0 : 1)) throw Error("Unexpected explicit chat request count");
  if (!dragOnly && !agentOnly && !voiceOnly) console.log("SCREENSHOTS=PASS");
  if (production) console.log("PRODUCTION_WEBVIEW=PASS");
} finally {
  await stopGui();
  vite?.kill();
  server.closeAllConnections();
  await new Promise(r=>server.close(r));
  if(managedVoice){
    for(const file of ["config.toml","voice.json"]) await rm(join(configDir,file),{force:true});
  }
  try { await rm(root,{recursive:true,force:true,maxRetries:4,retryDelay:300}); } catch { console.warn("Temporary fixture directory is still held by WebView2."); }
}
