import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, within, waitFor, fireEvent } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { mockIPC } from "@tauri-apps/api/mocks";
import { McpManager } from "./McpManager";
import { translate } from "../i18n";
import type { Translate } from "./Header";

const t: Translate = (key, vars) => translate("en", key, vars);
const server = { enabled: false, command: "", args: ["mcp", "--read-only"], env: [], cwd: null };
const tool = { name: "brain_search", description: "Fixture", inputSchema: {type: "object"}, readOnly: true };
type Registry = { version: number; servers: Record<string, typeof server> };
function setup(installable=false) {
  const id=installable?"filesystem":"lv24-brain";
  let registry: Registry = {version:1,servers:{[id]: {...server}}};
  const calls = vi.fn();
  const snapshot = () => ({registry,servers:[{id,enabled:registry.servers[id].enabled,installed:!installable,...(installable?{installPackage:"@modelcontextprotocol/server-filesystem@2.4.1"}:{})}],configPath:"fixture/mcp.json"});
  mockIPC((cmd, args) => {
    calls(cmd,args);
    if (cmd === "mcp_get") return snapshot();
    if (cmd === "mcp_save") {
      registry = (args as {registry: Registry}).registry;
      return snapshot();
    }
    if (cmd === "mcp_install") return snapshot();
    if (cmd === "mcp_restore_defaults") return snapshot();
    if (cmd === "mcp_probe") return [tool];
    if (cmd === "mcp_call") return {content:[{type:"text",text:"fixture result"}]};
    throw Error("unexpected command");
  });
  render(<McpManager t={t} onClose={() => undefined}/>);
  return calls;
}
afterEach(() => {cleanup();vi.restoreAllMocks();});

describe("MCP integrations", () => {

  it("opts into modern stdio explicitly, disables on change and clears on HTTP switch",async()=>{
    const calls=setup();const user=userEvent.setup();
    const card=(await screen.findByText("lv24-brain")).closest("article")!;
    await user.click(within(card).getByText(t("mcp.edit")));
    const protocol=within(card).getByLabelText(t("mcp.protocol")) as HTMLSelectElement;
    expect(protocol.value).toBe("legacy");
    await user.click(within(card).getByRole("checkbox",{name:t("mcp.enable")}));
    await user.selectOptions(protocol,"stateless_2026");
    expect((within(card).getByRole("checkbox",{name:t("mcp.enable")}) as HTMLInputElement).checked).toBe(false);
    expect(calls.mock.calls.map(c=>c[0])).toEqual(["mcp_get"]);
    await user.click(screen.getByRole("button",{name:t("mcp.save")}));
    await waitFor(()=>expect(calls.mock.calls.map(c=>c[0])).toEqual(["mcp_get","mcp_save"]));
    expect(calls.mock.calls[1]?.[1]).toMatchObject({registry:{servers:{"lv24-brain":{enabled:false,stdio_protocol:"stateless_2026"}}}});
    await user.selectOptions(within(card).getByLabelText(t("mcp.transport")),"http");
    await user.type(within(card).getByLabelText(t("mcp.httpUrl")),"https://example.org/mcp");
    await user.click(screen.getByRole("button",{name:t("mcp.save")}));
    await waitFor(()=>expect(calls.mock.calls.map(c=>c[0])).toEqual(["mcp_get","mcp_save","mcp_save"]));
    const saved=calls.mock.calls[2]?.[1] as {registry:{servers:Record<string,{stdio_protocol?:string;http?:unknown}>}};
    expect(saved.registry.servers["lv24-brain"].stdio_protocol).toBeUndefined();
  });

  it("opts into modern HTTP only explicitly and disables the server on protocol change",async()=>{
    const calls=setup();
    const user=userEvent.setup();
    const card=(await screen.findByText("lv24-brain")).closest("article")!;
    await user.click(within(card).getByText(t("mcp.edit")));
    await user.selectOptions(within(card).getByLabelText(t("mcp.transport")),"http");
    await user.type(within(card).getByLabelText(t("mcp.httpUrl")),"https://example.org/mcp");
    const protocol=within(card).getByLabelText(t("mcp.protocol")) as HTMLSelectElement;
    expect(protocol.value).toBe("legacy");
    await user.click(within(card).getByRole("checkbox",{name:t("mcp.enable")}));
    await user.selectOptions(protocol,"stateless_2026");
    expect((within(card).getByRole("checkbox",{name:t("mcp.enable")}) as HTMLInputElement).checked).toBe(false);
    expect(calls.mock.calls.map(c=>c[0])).toEqual(["mcp_get"]);
    await user.click(screen.getByRole("button",{name:t("mcp.save")}));
    await waitFor(()=>expect(calls.mock.calls.map(c=>c[0])).toEqual(["mcp_get","mcp_save"]));
    expect(calls.mock.calls[1]?.[1]).toMatchObject({registry:{servers:{"lv24-brain":{enabled:false,http:{url:"https://example.org/mcp",protocol:"stateless_2026"}}}}});
  });

  it("preserves endpoint and environment reference when returning to legacy",async()=>{
    const calls=setup();const user=userEvent.setup();
    const card=(await screen.findByText("lv24-brain")).closest("article")!;
    await user.click(within(card).getByText(t("mcp.edit")));
    await user.selectOptions(within(card).getByLabelText(t("mcp.transport")),"http");
    await user.type(within(card).getByLabelText(t("mcp.httpUrl")),"https://example.org/mcp");
    await user.type(within(card).getByLabelText(t("mcp.bearerEnv")),"FIXTURE_TOKEN");
    const protocol=within(card).getByLabelText(t("mcp.protocol"));
    await user.selectOptions(protocol,"stateless_2026");
    await user.selectOptions(protocol,"legacy");
    await user.click(within(card).getByRole("checkbox",{name:t("mcp.enable")}));
    const probe=within(card).getByRole("button",{name:t("mcp.probe")});
    expect((probe as HTMLButtonElement).disabled).toBe(true);
    expect(calls.mock.calls.map(c=>c[0])).toEqual(["mcp_get"]);
    await user.click(screen.getByRole("button",{name:t("mcp.save")}));
    await waitFor(()=>expect((probe as HTMLButtonElement).disabled).toBe(false));
    const saved=calls.mock.calls[1]?.[1] as {registry:{servers:Record<string,{http:{url:string;bearer_env:string;protocol?:string}}> }};
    expect(saved.registry.servers["lv24-brain"].http).toMatchObject({url:"https://example.org/mcp",bearer_env:"FIXTURE_TOKEN"});
    expect(saved.registry.servers["lv24-brain"].http.protocol).toBeUndefined();
    await user.click(probe);
    await screen.findByRole("button",{name:/brain_search/});
    expect(calls.mock.calls.map(c=>c[0])).toEqual(["mcp_get","mcp_save","mcp_probe"]);
  });
  it("requires explicit confirmation for a managed package and does not enable it",async()=>{
    const calls=setup(true);const user=userEvent.setup();
    await screen.findByText("filesystem");
    await user.click(screen.getByRole("button",{name:t("mcp.install")}));
    expect(calls.mock.calls.map(c=>c[0])).toEqual(["mcp_get"]);
    await user.click(screen.getByRole("button",{name:t("mcp.installConfirm")}));
    await waitFor(()=>expect(calls.mock.calls.map(c=>c[0])).toEqual(["mcp_get","mcp_install"]));
    expect(calls.mock.calls[1]?.[1]).toEqual({id:"filesystem",expected:{version:1,servers:{"filesystem":server}}});
    expect((screen.getByRole("checkbox",{name:t("mcp.enable")}) as HTMLInputElement).checked).toBe(false);
  });

  it("does not start disabled servers on opening or toggling the page", async () => {
    const calls = setup();
    const user = userEvent.setup();
    const card = (await screen.findByText("lv24-brain")).closest("article")!;
    const probe = within(card).getByRole("button",{name:t("mcp.probe")}) as HTMLButtonElement;
    expect(probe.disabled).toBe(true);
    await user.click(within(card).getByRole("checkbox",{name:t("mcp.enable")}));
    expect(probe.disabled).toBe(true);
    expect(calls.mock.calls.map(call=>call[0])).toEqual(["mcp_get"]);
    await user.click(screen.getByRole("button",{name:t("mcp.save")}));
    await waitFor(()=>expect(probe.disabled).toBe(false));
    expect(calls.mock.calls.map(call=>call[0])).toEqual(["mcp_get","mcp_save"]);
  });

  it("requires an explicit approval, resets it after changing args, and sends expected server config", async () => {
    const calls = setup();
    const user = userEvent.setup();
    const card = (await screen.findByText("lv24-brain")).closest("article")!;
    await user.click(within(card).getByRole("checkbox",{name:t("mcp.enable")}));
    await user.click(screen.getByRole("button",{name:t("mcp.save")}));
    const probe = within(card).getByRole("button",{name:t("mcp.probe")}) as HTMLButtonElement;
    await waitFor(()=>expect(probe.disabled).toBe(false));
    await user.click(probe);
    await user.click(await screen.findByRole("button",{name:/brain_search/}));
    const run = screen.getByRole("button",{name:t("mcp.call")}) as HTMLButtonElement;
    const approve = screen.getByRole("checkbox",{name:t("mcp.approve")});
    expect(run.disabled).toBe(true);
    await user.click(approve);
    expect(run.disabled).toBe(false);
    const args = screen.getByRole("textbox",{name:t("mcp.arguments")});
    await user.clear(args);
    await user.paste('{"q":"fixture"}');
    expect(run.disabled).toBe(true);
    await user.click(approve);
    await user.click(run);
    await screen.findByText(/fixture result/);
    expect(calls.mock.calls.filter(call=>call[0]==="mcp_call")).toEqual([["mcp_call",{
      id:"lv24-brain", tool, args:{q:"fixture"}, expected:{...server,enabled:true}
    }]]);
    expect(run.disabled).toBe(true);
  });
});

describe("MCP OAuth wizard",()=>{
  const oauth={issuer:"https://auth.example",authorization_endpoint:"https://auth.example/authorize",token_endpoint:"https://auth.example/token",client_id:"fixture-client",resource_metadata:"https://metadata.example/mcp",scopes:["read"]};
  const remote={enabled:true,command:"",args:[],env:[],cwd:null,http:{url:"https://mcp.example/mcp"}};
  it("requires cross-origin and issuer approval, saves disabled, then logs in explicitly",async()=>{
    let registry={version:1,servers:{remote}};
    const calls=vi.fn();
    const snapshot=()=>({registry,servers:[{id:"remote",enabled:registry.servers.remote.enabled,installed:true}],configPath:"fixture/mcp.json"});
    mockIPC((cmd,args)=>{
      calls(cmd,args);
      if(cmd==="mcp_get")return snapshot();
      if(cmd==="mcp_oauth_discover"){
        const approval=(args as {approvedMetadataUrl:string|null}).approvedMetadataUrl;
        return {metadataUrl:oauth.resource_metadata,needsApproval:approval!==oauth.resource_metadata,issuers:approval?[oauth.issuer]:[],scopes:["read"]};
      }
      if(cmd==="mcp_oauth_configure")return oauth;
      if(cmd==="mcp_save"){registry=(args as {registry:typeof registry}).registry;return snapshot();}
      if(cmd==="mcp_oauth_login")return null;
      if(cmd==="mcp_oauth_status")return true;
      if(cmd==="mcp_oauth_logout")return null;
      throw Error("unexpected command");
    });
    render(<McpManager t={t} onClose={()=>undefined}/>);
    const user=userEvent.setup();
    await screen.findByText("remote");
    expect(calls.mock.calls.map(c=>c[0])).toEqual(["mcp_get"]);
    await user.click(screen.getByRole("button",{name:t("mcp.oauthDiscover")}));
    await screen.findByText(oauth.resource_metadata);
    expect(calls.mock.calls.map(c=>c[0])).toEqual(["mcp_get","mcp_oauth_discover"]);
    expect(screen.queryByLabelText(t("mcp.oauthIssuer"))).toBeNull();
    await user.click(screen.getByRole("button",{name:t("mcp.oauthApproveMetadata")}));
    await user.selectOptions(await screen.findByLabelText(t("mcp.oauthIssuer")),oauth.issuer);
    await user.type(screen.getByLabelText(t("mcp.oauthClientId")),oauth.client_id);
    await user.click(screen.getByRole("button",{name:t("mcp.oauthConfigure")}));
    await screen.findByText(t("mcp.oauthConfigured"));
    expect(calls.mock.calls.find(c=>c[0]==="mcp_oauth_configure")?.[1]).toMatchObject({issuer:oauth.issuer,approvedMetadataUrl:oauth.resource_metadata,clientId:oauth.client_id,scopes:["read"]});
    const enable=screen.getByRole("checkbox",{name:t("mcp.enable")}) as HTMLInputElement;
    const login=screen.getByRole("button",{name:t("mcp.oauthLogin")}) as HTMLButtonElement;
    expect(enable.checked).toBe(false);
    expect(login.disabled).toBe(true);
    await user.click(screen.getByRole("button",{name:t("mcp.save")}));
    await waitFor(()=>expect(calls.mock.calls.filter(c=>c[0]==="mcp_save").length).toBe(1));
    await user.click(enable);
    await user.click(screen.getByRole("button",{name:t("mcp.save")}));
    await waitFor(()=>expect(login.disabled).toBe(false));
    expect(calls.mock.calls.some(c=>c[0]==="mcp_oauth_login")).toBe(false);
    await user.click(login);
    await screen.findByText(t("mcp.oauthStored"));
    expect(calls.mock.calls.find(c=>c[0]==="mcp_oauth_login")?.[1]).toMatchObject({id:"remote",expected:{enabled:true,http:{oauth}},flowId:expect.any(String)});
    await user.click(screen.getByRole("button",{name:t("mcp.oauthLogout")}));
    await screen.findByText(t("mcp.oauthMissing"));
  });

  it("cancels the exact active login without retry or tool call",async()=>{
    const registry={version:1,servers:{remote:{...remote,http:{...remote.http,oauth}}}};
    const calls=vi.fn();
    let rejectLogin: ((reason:Error)=>void)|undefined;
    mockIPC((cmd,args)=>{
      calls(cmd,args);
      if(cmd==="mcp_get")return {registry,servers:[{id:"remote",enabled:true,installed:true}],configPath:"fixture/mcp.json"};
      if(cmd==="mcp_oauth_login")return new Promise((_,reject)=>{rejectLogin=reject;});
      if(cmd==="mcp_oauth_cancel"){rejectLogin?.(Error("OAuth authorization cancelled"));return null;}
      throw Error("unexpected command");
    });
    render(<McpManager t={t} onClose={()=>undefined}/>);
    const user=userEvent.setup();
    await user.click(await screen.findByRole("button",{name:t("mcp.oauthLogin")}));
    await user.click(await screen.findByRole("button",{name:t("mcp.oauthCancel")}));
    await screen.findByRole("alert");
    expect(calls.mock.calls.map(c=>c[0])).toEqual(["mcp_get","mcp_oauth_login","mcp_oauth_cancel"]);
    expect(calls.mock.calls[2]?.[1]).toMatchObject({flowId:(calls.mock.calls[1]?.[1] as {flowId:string} | undefined)?.flowId});
  });
});

describe("Manual state-only MRTR",()=>{
  async function setupPending(reply:"complete"|"pending"|"error"="complete") {
    const id="fixture";
    const configured={enabled:true,command:"C:/fixture/node.exe",args:["server.cjs"],env:[],cwd:null,stdio_protocol:"stateless_2026"};
    const registry={version:1,servers:{[id]:configured}};
    const calls=vi.fn();
    mockIPC((cmd,args)=>{
      calls(cmd,args);
      if(cmd==="mcp_get")return {registry,servers:[{id,enabled:true,installed:true}],configPath:"fixture/mcp.json"};
      if(cmd==="mcp_probe")return [tool];
      if(cmd==="mcp_begin_state_call")return {kind:"pending",ticket:"ticket-one",round:2};
      if(cmd==="mcp_resume_state_call"){
        if(reply==="error")throw Error("continuation expired");
        if(reply==="pending")return {kind:"pending",ticket:"ticket-two",round:3};
        return {kind:"complete",result:{content:[{type:"text",text:"fixture completed"}]}};
      }
      if(cmd==="mcp_discard_state_call")return null;
      throw Error("unexpected command");
    });
    render(<McpManager t={t} onClose={()=>undefined}/>);
    const user=userEvent.setup();
    await user.click(await screen.findByRole("button",{name:t("mcp.probe")}));
    await user.click(await screen.findByRole("button",{name:/brain_search/}));
    const input=screen.getByLabelText(t("mcp.arguments"));
    fireEvent.change(input,{target:{value:JSON.stringify({text:"original"})}});
    await user.click(screen.getByRole("checkbox",{name:t("mcp.approve")}));
    await user.click(screen.getByRole("button",{name:t("mcp.call")}));
    await screen.findByRole("button",{name:t("mcp.mrtrContinue")});
    return {calls,user};
  }
  it("requires another explicit approval and sends only the backend ticket",async()=>{
    const {calls,user}=await setupPending();
    expect(calls.mock.calls.map(c=>c[0])).toEqual(["mcp_get","mcp_probe","mcp_begin_state_call"]);
    expect(calls.mock.calls[2]?.[1]).toMatchObject({id:"fixture",args:{text:"original"}});
    expect(screen.queryByText("ticket-one")).toBeNull();
    expect(screen.queryByRole("button",{name:t("mcp.call")})).toBeNull();
    await user.click(screen.getByRole("button",{name:t("mcp.mrtrContinue")}));
    await screen.findByText(/fixture completed/);
    expect(calls.mock.calls[3]).toEqual(["mcp_resume_state_call",{ticket:"ticket-one"}]);
  });
  it("discards pending round without invoking the original tool again",async()=>{
    const {calls,user}=await setupPending();
    await user.click(screen.getByRole("button",{name:t("mcp.mrtrDiscard")}));
    await waitFor(()=>expect(screen.queryByRole("button",{name:t("mcp.mrtrContinue")})).toBeNull());
    expect(calls.mock.calls.map(c=>c[0])).toEqual(["mcp_get","mcp_probe","mcp_begin_state_call","mcp_discard_state_call"]);
    expect(calls.mock.calls[3]).toEqual(["mcp_discard_state_call",{ticket:"ticket-one"}]);
  });
  it("does not auto-resume a subsequent round",async()=>{
    const {calls,user}=await setupPending("pending");
    await user.click(screen.getByRole("button",{name:t("mcp.mrtrContinue")}));
    await screen.findByText(/round \(3 of 4\)/);
    expect(calls.mock.calls.filter(c=>c[0]==="mcp_resume_state_call")).toHaveLength(1);
    await user.click(screen.getByRole("button",{name:t("mcp.mrtrDiscard")}));
    await waitFor(()=>expect(calls.mock.calls.at(-1)).toEqual(["mcp_discard_state_call",{ticket:"ticket-two"}]));
  });
});

describe("Manual Tasks lifecycle",()=>{
  async function setupTask(mode:"complete"|"input"|"error"="complete",delay=1000) {
    const id="local";
    const configured={enabled:true,command:"",args:[],env:[],cwd:null,http:{url:"http://127.0.0.1:9999/mcp",protocol:"stateless_2026"}};
    const registry={version:1,servers:{[id]:configured}};
    const calls=vi.fn();
    mockIPC((cmd,args)=>{
      calls(cmd,args);
      if(cmd==="mcp_get")return {registry,servers:[{id,enabled:true,installed:true}],configPath:"fixture/mcp.json"};
      if(cmd==="mcp_probe")return [tool];
      if(cmd==="mcp_begin_task_call")return {kind:"tracking",ticket:"opaque-ticket",view:{status:"working",pollAfterMs:delay,result:null}};
      if(cmd==="mcp_begin_state_call")return {kind:"complete",result:{content:[]}};
      if(cmd==="mcp_poll_task"){
        if(mode==="error")throw Error("task expired");
        if(mode==="input")return {kind:"tracking",ticket:"opaque-ticket",view:{status:"input_required",pollAfterMs:1000,result:null}};
        return {kind:"finished",view:{status:"completed",pollAfterMs:1000,result:{content:[{type:"text",text:"task fixture result"}]}}};
      }
      if(cmd==="mcp_cancel_task"||cmd==="mcp_discard_task")return null;
      throw Error("unexpected command");
    });
    render(<McpManager t={t} onClose={()=>undefined}/>);
    const user=userEvent.setup();
    await user.click(await screen.findByRole("button",{name:t("mcp.probe")}));
    await user.click(await screen.findByRole("button",{name:/brain_search/}));
    return {calls,user};
  }
  async function start(user:ReturnType<typeof userEvent.setup>){
    await user.click(screen.getByRole("checkbox",{name:t("mcp.taskOptIn")}));
    await user.click(screen.getByRole("checkbox",{name:t("mcp.approve")}));
    await user.click(screen.getByRole("button",{name:t("mcp.call")}));
    await screen.findByText(t("mcp.taskWorking"));
  }
  it("requires opt-in and approval and polls only the backend ticket",async()=>{
    const {calls,user}=await setupTask();
    await user.click(screen.getByRole("checkbox",{name:t("mcp.approve")}));
    await user.click(screen.getByRole("checkbox",{name:t("mcp.taskOptIn")}));
    expect((screen.getByRole("checkbox",{name:t("mcp.approve")}) as HTMLInputElement).checked).toBe(false);
    await user.click(screen.getByRole("checkbox",{name:t("mcp.approve")}));
    await user.click(screen.getByRole("button",{name:t("mcp.call")}));
    await screen.findByText(t("mcp.taskWorking"));
    expect(calls.mock.calls.map(c=>c[0])).toEqual(["mcp_get","mcp_probe","mcp_begin_task_call"]);
    expect(screen.queryByText("opaque-ticket")).toBeNull();
    await screen.findByText(/task fixture result/,{},{timeout:3000});
    expect(calls.mock.calls[3]).toEqual(["mcp_poll_task",{ticket:"opaque-ticket"}]);
    expect(calls.mock.calls.filter(c=>c[0]==="mcp_begin_task_call")).toHaveLength(1);
  });
  it("cancellation acknowledgement is not displayed as confirmed termination",async()=>{
    const {calls,user}=await setupTask("complete",30000);
    await start(user);
    await user.click(screen.getByRole("button",{name:t("mcp.taskCancel")}));
    await screen.findByText(t("mcp.taskCancelAck"));
    expect(calls.mock.calls.at(-1)).toEqual(["mcp_cancel_task",{ticket:"opaque-ticket"}]);
    expect(screen.queryByText(t("mcp.taskCancelled"))).toBeNull();
    expect(calls.mock.calls.filter(c=>c[0]==="mcp_poll_task")).toHaveLength(0);
  });
  it("unsupported input stops auto-polling and offers explicit discard",async()=>{
    const {calls,user}=await setupTask("input");
    await start(user);
    await screen.findByText(t("mcp.taskInput"),{},{timeout:3000});
    await user.click(screen.getByRole("button",{name:t("mcp.taskDiscard")}));
    await screen.findByText(t("mcp.taskDetached"));
    expect(calls.mock.calls.at(-1)).toEqual(["mcp_discard_task",{ticket:"opaque-ticket"}]);
    expect(calls.mock.calls.filter(c=>c[0]==="mcp_poll_task")).toHaveLength(1);
  });
});

describe("Task form responses",()=>{
  it("requires separate form opt-in and explicit submit of reviewed content",async()=>{
    const id="local";
    const configured={enabled:true,command:"",args:[],env:[],cwd:null,http:{url:"http://127.0.0.1:9999/mcp",protocol:"stateless_2026"}};
    const registry={version:1,servers:{[id]:configured}};
    const calls=vi.fn();
    mockIPC((cmd,args)=>{
      calls(cmd,args);
      if(cmd==="mcp_get")return {registry,servers:[{id,enabled:true,installed:true}],configPath:"fixture/mcp.json"};
      if(cmd==="mcp_probe")return [tool];
      if(cmd==="mcp_begin_task_call")return {kind:"tracking",ticket:"task-ticket",view:{status:"working",pollAfterMs:1000,result:null,forms:[]}};
      if(cmd==="mcp_poll_task")return {kind:"tracking",ticket:"task-ticket",view:{status:"input_required",pollAfterMs:1000,result:null,forms:[{id:"form-one",message:"Choose a value",schema:{type:"object",properties:{value:{type:"string"}},required:["value"]}}]}};
      if(cmd==="mcp_update_task"){
        const response=(args as {responses:Record<string,{content?:{value?:unknown}}>}).responses["form-one"];
        if(response.content?.value!=="ok")return {kind:"invalid_input",ticket:"task-ticket",view:{status:"input_required",pollAfterMs:1000,result:null,forms:[{id:"form-one",message:"Choose a value",schema:{type:"object",properties:{value:{type:"string"}},required:["value"]}}]}};
        return {kind:"tracking",ticket:"task-ticket",view:{status:"working",pollAfterMs:30000,result:null,forms:[]}};
      }
      if(cmd==="mcp_discard_task")return null;
      throw Error("unexpected command");
    });
    render(<McpManager t={t} onClose={()=>undefined}/>);
    const user=userEvent.setup();
    await user.click(await screen.findByRole("button",{name:t("mcp.probe")}));
    await user.click(await screen.findByRole("button",{name:/brain_search/}));
    await user.click(screen.getByRole("checkbox",{name:t("mcp.taskOptIn")}));
    await user.click(screen.getByRole("checkbox",{name:t("mcp.formOptIn")}));
    await user.click(screen.getByRole("checkbox",{name:t("mcp.approve")}));
    await user.click(screen.getByRole("button",{name:t("mcp.call")}));
    await screen.findByText("Choose a value",{},{timeout:3000});
    expect(calls.mock.calls.find(c=>c[0]==="mcp_begin_task_call")?.[1]).toMatchObject({allowForms:true});
    expect(calls.mock.calls.filter(c=>c[0]==="mcp_update_task")).toHaveLength(0);
    const send=screen.getByRole("button",{name:t("mcp.formSubmit")});
    expect((send as HTMLButtonElement).disabled).toBe(true);
    await user.selectOptions(screen.getByLabelText(t("mcp.formAction")),"accept");
    fireEvent.change(screen.getByLabelText(t("mcp.formContent")),{target:{value:'{"value":7}'}});
    await user.click(send);
    await screen.findByText(t("mcp.formInvalidSchema"));
    expect(screen.getByLabelText(t("mcp.formContent"))).toHaveProperty("value",'{"value":7}');
    fireEvent.change(screen.getByLabelText(t("mcp.formContent")),{target:{value:'{"value":"ok"}'}});
    await user.click(send);
    await waitFor(()=>expect(calls.mock.calls.filter(c=>c[0]==="mcp_update_task").at(-1)).toEqual(["mcp_update_task",{ticket:"task-ticket",responses:{"form-one":{action:"accept",content:{value:"ok"}}}}]));
    expect(calls.mock.calls.filter(c=>c[0]==="mcp_begin_task_call")).toHaveLength(1);
    await screen.findByText(t("mcp.taskWorking"));
    await user.click(screen.getByRole("button",{name:t("mcp.taskDiscard")}));
  });
});
