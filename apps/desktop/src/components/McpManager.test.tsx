import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen, within, waitFor } from "@testing-library/react";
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
