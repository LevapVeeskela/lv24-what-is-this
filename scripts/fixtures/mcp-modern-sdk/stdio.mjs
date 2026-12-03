// Opt-in modern stdio interoperability, using actual published SDK v2.
import { McpServer } from "@modelcontextprotocol/server";
import { serveStdio } from "@modelcontextprotocol/server/stdio";
import { z } from "zod";
serveStdio(()=>{
  const server = new McpServer({name:"wit-modern-stdio",version:"1.0.0"},
    {supportedProtocolVersions:["2026-07-28"]});
  server.registerTool("echo",{description:"Synthetic stdio evidence",inputSchema:{text:z.string()},annotations:{readOnlyHint:true}},
    async({text})=>({content:[{type:"text",text}]}));
  return server;
},{legacy:"reject"});
