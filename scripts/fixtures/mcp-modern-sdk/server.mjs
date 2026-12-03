// Opt-in interoperability fixture using the actual published v2 SDK.
// Bind only loopback, require a synthetic bearer, no filesystem tool actions.
import { createServer } from "node:http";
import { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";
import { McpServer, createMcpHandler } from "@modelcontextprotocol/server";
import { z } from "zod";

let calls=0;
const factory=()=>{
  const server=new McpServer({name:"wit-modern-sdk-fixture",version:"1.0.0"},
    {supportedProtocolVersions:["2026-07-28"]});
  server.registerTool("echo",{description:"Synthetic SDK evidence",
    inputSchema:{text:z.string()},annotations:{readOnlyHint:true}},async({text})=>{
      calls++;
      return {content:[{type:"text",text:text+":"+calls}]};
    });
  return server;
};
const handlers={
  "/json":createMcpHandler(factory,{legacy:"reject",responseMode:"json"}),
  "/sse":createMcpHandler(factory,{legacy:"reject",responseMode:"sse"}),
};
const listener=createServer(async(req,res)=>{
  try{
    if(req.headers.host!=="127.0.0.1:"+listener.address().port || req.headers.origin || !Object.hasOwn(handlers,req.url)){
      res.writeHead(404);res.end();return;
    }
    if(req.headers.authorization!=="Bearer wit-modern-sdk-fixture"){
      res.writeHead(401);res.end();return;
    }
    if(req.method!=="POST" || req.headers["mcp-session-id"]){res.writeHead(405);res.end();return;}
    const chunks=[];let size=0;
    for await(const chunk of req){size+=chunk.length;if(size>65536){res.writeHead(413);res.end();return;}chunks.push(chunk);}
    const body=Buffer.concat(chunks);
    const msg=JSON.parse(body);
    if(!["server/discover","tools/list","tools/call"].includes(msg.method)||req.headers["mcp-method"]!==msg.method||
      req.headers["mcp-protocol-version"]!=="2026-07-28"||
      (msg.method==="tools/call"&&req.headers["mcp-name"]!==msg.params.name)){
      res.writeHead(400);res.end();return;
    }
    const request=new Request("http://"+req.headers.host+req.url,{method:"POST",headers:req.headers,body});
    const response=await handlers[req.url].fetch(request);
    res.writeHead(response.status,Object.fromEntries(response.headers));
    if(response.body)await pipeline(Readable.fromWeb(response.body),res);else res.end();
  }catch{if(!res.headersSent)res.writeHead(500);res.end();}
});
listener.listen(0,"127.0.0.1",()=>console.log("http://127.0.0.1:"+listener.address().port));
