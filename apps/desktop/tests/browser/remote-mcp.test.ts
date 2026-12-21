import assert from "node:assert/strict";
import { before,after,test } from "node:test";
import { mkdir } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { chromium,type Browser,type Page } from "playwright";
import { createServer,type ViteDevServer } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
let browser:Browser;let server:ViteDevServer;let origin:string;
const captures=process.env.AXIOM_REMOTE_MCP_CAPTURE_DIR;
before(async()=>{
  server=await createServer({cacheDir:fileURLToPath(new URL("../../node_modules/.vite-tests/remote-mcp.test",import.meta.url)),configFile:false,root:fileURLToPath(new URL("../../src/renderer",import.meta.url)),plugins:[react(),tailwindcss()],server:{host:"127.0.0.1",port:0},logLevel:"error"});
  await server.listen();origin=server.resolvedUrls!.local[0]!;browser=await chromium.launch({headless:true});
  if(captures)await mkdir(captures,{recursive:true});
});
after(async()=>{await browser?.close();await server?.close();});
async function open(theme="light"){
  const page=await browser.newPage({viewport:{width:1120,height:860},bypassCSP:true});const errors:string[]=[];
  page.on("pageerror",error=>errors.push(error.message));page.setDefaultTimeout(8000);
  await page.addInitScript({content:"window.__name = fn => fn;"});
  await page.route("**/*",route=>{
    const url=route.request().url();
    if(url===origin)return route.fulfill({contentType:"text/html",body:`<!doctype html><html data-theme="${theme}"><head><meta charset="utf-8"></head><body><div id="root"></div><script type="module">import RefreshRuntime from "/@react-refresh"; RefreshRuntime.injectIntoGlobalHook(window); window.$RefreshReg$ = () => {}; window.$RefreshSig$ = () => (type) => type; window.__vite_plugin_react_preamble_installed__ = true; await import("/@fs/${fileURLToPath(new URL("./fixtures/remote-mcp.tsx",import.meta.url))}");</script></body></html>`});
    if(url.startsWith(origin))return route.continue();return route.abort();
  });
  await page.goto(origin);await page.getByRole("button",{name:"Agent",exact:true}).waitFor();await page.evaluate(()=>document.fonts.ready);
  return {page,errors};
}
async function capture(page:Page,name:string){if(captures)await page.screenshot({path:`${captures}/${name}.png`,animations:"disabled"});}
for(const theme of ["light","dark"])test(`remote tools expose destinations and remain independent of Agent (${theme})`,async()=>{
  const {page,errors}=await open(theme);try{
    const agent=page.getByRole("button",{name:"Agent",exact:true});
    assert.equal(await page.getByRole("button",{name:"Tools",exact:true}).count(),0);
    assert.match(await agent.getAttribute("aria-description")??"",/1 MCP connection enabled, including remote services/);
    assert.equal(await agent.locator("span").textContent(),"1","composer badge counts enabled MCP connections, not individual tools");
    assert.equal(await page.getByRole("button",{name:"Agent",exact:true}).getAttribute("aria-pressed"),"false");
    await agent.click();const dialog=page.getByRole("dialog",{name:"Agent settings"});
    await dialog.getByRole("heading",{name:"Remote services",exact:true}).waitFor();
    await dialog.getByRole("heading",{name:"On this device",exact:true}).waitFor();
    assert.match(await dialog.innerText(),/outside AstreaAI’s attested environment/);
    assert.match(await dialog.innerText(),/mcp.example.com/);
    assert.equal(await dialog.getByText("search issues",{exact:true}).count(),0,"Agent settings should not list individual MCP tools");
    assert.equal(await dialog.getByText("create issue",{exact:true}).count(),0,"Agent settings should not list individual MCP tools");
    await dialog.getByRole("checkbox",{name:"Use Project tracker in this conversation"}).check();
    assert.equal(await dialog.getByRole("button",{name:"Save changes",exact:true}).count(),0);
    assert.equal(await dialog.getByRole("button",{name:"Close Agent settings",exact:true}).evaluate(element=>{
      const bounds=element.getBoundingClientRect();return bounds.top>=0 && bounds.bottom<=innerHeight;
    }),true,"Close stays visible while the connections list scrolls");
    await dialog.getByRole("heading",{name:"MCP connections",exact:true}).scrollIntoViewIfNeeded();
    await capture(page,`${theme}-agent-connections`);
    await dialog.getByRole("button",{name:"Close Agent settings",exact:true}).click();await dialog.waitFor({state:"hidden"});
    assert.equal((await page.evaluate(()=>(window as any).__remoteMcpTest.selection())).mcpTools.length,2);
    assert.equal(await agent.locator("span").textContent(),"1","enabling all tools of one MCP still displays 1 enabled MCP in the composer");
    assert.equal(await page.getByRole("button",{name:"Agent",exact:true}).getAttribute("aria-pressed"),"false");
    await page.getByRole("button",{name:/View privacy proof$/}).click();const proof=page.getByRole("dialog",{name:"Privacy proof",exact:true});
    const external=proof.getByRole("region",{name:"External services"});
    assert.match(await external.innerText(),/Enabled for this conversation: mcp.example.com/);
    assert.match(await external.innerText(),/Requests attempted in loaded history: history.example.com/);
    assert.match(await proof.innerText(),/Model inference and environment attestation/);
    await external.scrollIntoViewIfNeeded();await capture(page,`${theme}-privacy`);
    await page.keyboard.press("Escape");
    await page.getByRole("button",{name:/Called Project tracker.*show details/}).click();
    assert.match(await page.locator('[data-tool-call-id="search"]').innerText(),/Destination: history.example.com/);
    assert.match(await page.locator('[data-tool-call-id="search"]').innerText(),/Inputs sent to this service/);
    await capture(page,`${theme}-activity`);assert.deepEqual(errors,[]);
  }finally{await page.close();}
});
test("remote connection form discloses destination before connecting and never displays saved tokens",async()=>{
  const {page,errors}=await open();try{
    await page.evaluate(()=>(window as any).__remoteMcpTest.setView("settings"));
    await page.getByRole("button",{name:"Add connection",exact:true}).click();
    await page.getByRole("textbox",{name:/^Name/}).fill("Support tools");
    await page.getByRole("textbox",{name:"Service URL",exact:true}).fill("https://support.example.com/mcp");
    await page.getByRole("combobox",{name:"Authentication",exact:true}).selectOption("bearer");
    await page.getByLabel("API token",{exact:true}).fill("synthetic-test-bearer-value");
    const notice=page.locator("[data-remote-mcp-notice]").first();assert.match(await notice.innerText(),/support.example.com/);
    await capture(page,"remote-connection-form");
    await page.getByRole("button",{name:"Connect",exact:true}).click();
    const card=page.getByRole("region",{name:"Support tools connection"});await card.getByText("Ready with 1 tool",{exact:true}).waitFor();
    assert.doesNotMatch(await page.locator("body").innerText(),/synthetic-test-bearer-value/);
    assert.doesNotMatch(JSON.stringify(await page.evaluate(()=>(window as any).__remoteMcpTest.snapshot())),/synthetic-test-bearer-value/);
    await card.getByRole("button",{name:"Edit",exact:true}).click();assert.equal(await page.getByLabel("API token",{exact:true}).inputValue(),"");
    await page.getByRole("textbox",{name:"Name",exact:true}).fill("Customer support");
    await page.getByRole("button",{name:"Connect",exact:true}).click();
    const renamed=page.getByRole("region",{name:"Customer support connection"});
    await renamed.getByText("Ready with 1 tool",{exact:true}).waitFor();
    assert.equal((await page.evaluate(()=>(window as any).__remoteMcpTest.snapshot())).servers.find((server:any)=>server.displayName==="Customer support").name,"support_tools");
    await renamed.getByRole("button",{name:"Disconnect",exact:true}).click();await renamed.getByText("Needs API token",{exact:true}).waitFor();
    await renamed.getByRole("button",{name:"Add API token",exact:true}).click();
    assert.equal(await page.getByLabel("API token",{exact:true}).evaluate(el=>document.activeElement===el),true,"Add API token opens Edit focused on the token field");
    await page.getByRole("button",{name:"Cancel",exact:true}).click();

    await renamed.getByRole("button",{name:"Remove",exact:true}).click();
    await page.getByText("Remove?",{exact:true}).waitFor();
    await page.getByRole("button",{name:"Cancel",exact:true}).click();
    await renamed.waitFor();
    assert.equal((await page.evaluate(()=>(window as any).__remoteMcpTest.calls().filter((c:any)=>c.action.kind==="delete").length)),0,"canceling inline removal must not delete");
    await renamed.getByRole("button",{name:"Remove",exact:true}).click();
    await page.getByRole("button",{name:"Confirm removal",exact:true}).click();
    await renamed.waitFor({state:"detached"});
    assert.deepEqual(errors,[]);
  }finally{await page.close();}
});
test("failed remote calls preserve inputs and distinguish attempts from calls that never started",async()=>{
  const {page,errors}=await open();try{
    await page.evaluate(()=>(window as any).__remoteMcpTest.setTool({status:"failed",started:true,content:[{type:"text",text:"Outcome unknown; call was not retried"}]}));
    await page.getByRole("button",{name:/Failed to call Project tracker.*show details/}).click();
    const card=page.locator('[data-tool-call-id="search"]');assert.match(await card.innerText(),/Request attempted/);assert.match(await card.innerText(),/customer onboarding/);
    await page.evaluate(()=>(window as any).__remoteMcpTest.setTool({started:false}));
    // setTool schedules a React update. Observe the committed state before reading the card.
    await card.getByText("This call did not start", { exact: false }).waitFor();
    assert.match(await card.innerText(),/This call did not start; inputs were not sent by this call/);
    assert.deepEqual(errors,[]);
  }finally{await page.close();}
});

test("remote form validates URLs, tokens, and OAuth metadata before saving and supports clearing saved tokens",async()=>{
  const {page,errors}=await open();try{
    await page.evaluate(()=>(window as any).__remoteMcpTest.setView("settings"));
    await page.getByRole("button",{name:"Add connection",exact:true}).click();
    await page.getByRole("textbox",{name:/^Name/}).fill("Bad remote");
    await page.getByRole("textbox",{name:"Service URL",exact:true}).fill("http://example.com/mcp");
    await page.getByRole("button",{name:"Connect",exact:true}).click();
    const alert=page.getByRole("alert");
    await alert.waitFor();
    assert.match(await alert.innerText(),/HTTPS MCP URL/);

    await page.getByRole("textbox",{name:"Service URL",exact:true}).fill("https://example.com/mcp?token=abc");
    await page.getByRole("button",{name:"Connect",exact:true}).click();
    assert.match(await alert.innerText(),/query strings/);

    await page.getByRole("textbox",{name:"Service URL",exact:true}).fill("https://api.example.com/mcp");
    await page.locator("summary").filter({hasText:"Advanced sign-in settings"}).click();
    await page.getByLabel("Client metadata document URL (optional)").fill("https://app.example.com/");
    await page.getByRole("button",{name:"Connect",exact:true}).click();
    assert.match(await alert.innerText(),/document path/);
    await page.getByLabel("Client metadata document URL (optional)").fill("");

    await page.getByRole("combobox",{name:"Authentication",exact:true}).selectOption("bearer");
    await page.getByRole("button",{name:"Connect",exact:true}).click();
    assert.match(await alert.innerText(),/Enter an API token/);

    const saveCalls=await page.evaluate(()=>(window as any).__remoteMcpTest.calls().filter((c:any)=>c.action.kind==="save").length);
    assert.equal(saveCalls,0,"invalid drafts must never emit save RPCs");

    await page.getByLabel("API token",{exact:true}).fill("valid-token-value");
    await page.getByRole("button",{name:"Connect",exact:true}).click();
    const card=page.getByRole("region",{name:"Bad remote connection"});
    await card.getByText("Ready with 1 tool",{exact:true}).waitFor();

    await card.getByRole("button",{name:"Edit",exact:true}).click();
    await page.getByLabel("API token",{exact:true}).fill("temporary-typed-value");
    await page.getByLabel("API token",{exact:true}).fill("");
    assert.equal(await page.getByText("Saved token will be cleared.").count(),0,"typing then backspacing must not mark saved token for clearing");

    await page.getByRole("button",{name:"Clear saved token",exact:true}).click();
    await page.getByText("Saved token will be cleared.",{exact:true}).waitFor();
    await page.getByRole("button",{name:"Keep saved token",exact:true}).click();
    assert.equal(await page.getByText("Saved token will be cleared.").count(),0,"Keep saved token cancels clearing");

    await page.getByRole("button",{name:"Clear saved token",exact:true}).click();
    await page.getByText("Saved token will be cleared.",{exact:true}).waitFor();
    const callsBeforeClear=await page.evaluate(()=>(window as any).__remoteMcpTest.calls().length);
    await page.getByRole("button",{name:"Save changes",exact:true}).click();
    await card.getByText("Needs API token",{exact:true}).waitFor();
    const callsAfterClear=await page.evaluate((n:number)=>(window as any).__remoteMcpTest.calls().slice(n), callsBeforeClear);
    assert.equal(callsAfterClear.some((c:any)=>c.action.kind==="test"),false,"clearing a bearer token must not invoke test without credentials");
    assert.deepEqual(errors,[]);
  }finally{await page.close();}
});

test("settings cards recover from unreachable/unauthorized errors, cancel pending OAuth, and surface status in Agent settings",async()=>{
  const {page,errors}=await open();try{
    await page.evaluate(()=>(window as any).__remoteMcpTest.setView("settings"));
    const card=page.getByRole("region",{name:"Project tracker connection"});

    await page.evaluate(()=>(window as any).__remoteMcpTest.setBehavior({
      testFailure:{status:"error",error:"MCP server `project_tracker`: could not connect to the remote service; check its URL and network availability"}
    }));
    await card.getByRole("button",{name:"Test connection",exact:true}).click();
    await card.getByText("Connection failed",{exact:true}).waitFor();
    assert.match(await card.innerText(),/could not connect to the remote service/);

    await card.getByRole("button",{name:"Test connection",exact:true}).click();
    await card.getByText("Ready with 1 tool",{exact:true}).waitFor();

    await page.evaluate(()=>(window as any).__remoteMcpTest.setBehavior({
      testFailure:{status:"needs_auth",error:"MCP server `project_tracker`: rejected the OAuth sign-in (HTTP 401); reconnect in Settings"}
    }));
    await card.getByRole("button",{name:"Test connection",exact:true}).click();
    await card.getByText("Needs sign-in",{exact:true}).waitFor();
    assert.match(await card.innerText(),/HTTP 401/);

    await page.evaluate(()=>(window as any).__remoteMcpTest.setBehavior({connectMode:"slow"}));
    await card.getByRole("button",{name:"Reconnect",exact:true}).click();
    await page.getByText("Finish signing in to Project tracker in your browser",{exact:false}).waitFor();
    await page.getByRole("button",{name:"Cancel sign-in",exact:true}).click();
    await page.getByRole("alert").waitFor();

    await card.getByRole("button",{name:"Reconnect",exact:true}).click();
    await card.getByText("Ready with 1 tool",{exact:true}).waitFor();

    await page.evaluate(()=>{
      (window as any).__remoteMcpTest.setServers([
        {name:"broken_remote",displayName:"Broken remote",command:"",args:[],remote:{url:"https://broken.example.com/mcp",auth:"bearer"},enabled:true,environmentKeys:[],credentialId:null,tools:[],status:"needs_auth",error:"MCP server `broken_remote`: rejected the API token (HTTP 401); update the API token in Settings"},
        {name:"down_remote",displayName:"Down remote",command:"",args:[],remote:{url:"https://down.example.com/mcp",auth:"none"},enabled:true,environmentKeys:[],credentialId:null,tools:[],status:"error",error:"MCP server `down_remote`: remote service returned HTTP 503"},
      ]);
      (window as any).__remoteMcpTest.setView("chat");
    });
    await page.getByRole("button",{name:"Agent",exact:true}).click();
    const dialog=page.getByRole("dialog",{name:"Agent settings"});
    await dialog.getByText("Add an API token for this service in Settings.",{exact:true}).waitFor();
    await dialog.getByText(/HTTP 401/).waitFor();
    await dialog.getByText(/HTTP 503/).waitFor();
    await capture(page,"light-agent-errors");
    await dialog.getByRole("button",{name:"Open MCP settings",exact:true}).first().click();
    await dialog.waitFor({state:"hidden"});
    await page.getByRole("region",{name:"Broken remote connection"}).waitFor();
    await capture(page,"light-settings-cards");
    assert.deepEqual(errors,[]);
  }finally{await page.close();}
});

for(const theme of ["light","dark"])test(`settings cards render mixed states cleanly (${theme})`,async()=>{
  const {page,errors}=await open(theme);try{
    await page.evaluate(()=>{
      (window as any).__remoteMcpTest.setServers([
        {name:"project_tracker",displayName:"Project tracker",command:"",args:[],remote:{url:"https://mcp.example.com/mcp",auth:"oauth"},enabled:true,environmentKeys:[],credentialId:"grant-1",status:"tested",tools:[{name:"mcp__project_tracker__search",description:"Search issues.",schemaHash:"s1"}]},
        {name:"billing_api",displayName:"Billing API",command:"",args:[],remote:{url:"https://billing.example.com/v1/mcp",auth:"bearer"},enabled:true,environmentKeys:[],credentialId:null,tools:[],status:"needs_auth",error:"MCP server `billing_api`: save an API token to connect"},
        {name:"local_files",displayName:"Local files",command:"npx",args:["-y","files-mcp"],enabled:false,environmentKeys:["ROOT_DIR"],tools:[],status:"error",error:"MCP server `local_files`: process exited during initialize"},
      ]);
      (window as any).__remoteMcpTest.setView("settings");
    });
    await page.getByRole("region",{name:"Project tracker connection"}).waitFor();
    await page.getByRole("button",{name:"Add API token",exact:true}).waitFor();
    await capture(page,`${theme}-settings-overview`);
    assert.deepEqual(errors,[]);
  }finally{await page.close();}
});

test("import configuration validates remote entries and respects native remote support",async()=>{
  const {page,errors}=await open();try{
    await page.evaluate(()=>(window as any).__remoteMcpTest.setView("settings"));
    await page.getByRole("button",{name:"Import configuration",exact:true}).click();
    await page.evaluate(()=>(window as any).__remoteMcpTest.setRemoteSupported(false));
    await page.getByRole("button",{name:"Refresh MCP connections",exact:true}).click();
    await page.getByLabel("MCP configuration JSON",{exact:true}).fill('{"mcpServers":{"Imported Remote":{"url":"https://imported.example.com/mcp"}}}');
    await page.getByRole("button",{name:"Import connections",exact:true}).click();
    assert.match(await page.getByRole("alert").innerText(),/updated native app/);

    await page.evaluate(()=>(window as any).__remoteMcpTest.setRemoteSupported(true));
    await page.getByRole("button",{name:"Refresh MCP connections",exact:true}).click();
    await page.getByRole("button",{name:"Import connections",exact:true}).click();
    const card=page.getByRole("region",{name:"Imported Remote connection"});
    await card.getByText("Not tested",{exact:true}).waitFor();
    assert.equal(await card.getByRole("checkbox",{name:"Enabled"}).isChecked(),false);
    await card.getByRole("button",{name:"Test connection",exact:true}).click();
    await card.getByText("Ready with 1 tool",{exact:true}).waitFor();
    assert.deepEqual(errors,[]);
  }finally{await page.close();}
});

test("Agent settings supports expandable per-tool selection and Settings exposes advanced headers, legacy SSE, and redacted diagnostics",async()=>{
  const {page,errors}=await open();try{
    // 1. Expand Customize tools in Agent settings and toggle individual tools cleanly.
    await page.getByRole("button",{name:"Agent",exact:true}).click();
    const dialog=page.getByRole("dialog",{name:"Agent settings"});
    const trackerGroup=dialog.getByRole("group",{name:"Project tracker"});
    assert.equal(await trackerGroup.getByText("search_issues",{exact:true}).count(),0,"tools remain collapsed by default");
    await trackerGroup.getByRole("button",{name:/Customize tools/}).click();
    const searchCb=trackerGroup.getByRole("checkbox",{name:"Use tool search_issues from Project tracker"});
    const createCb=trackerGroup.getByRole("checkbox",{name:"Use tool create_issue from Project tracker"});
    assert.equal(await searchCb.isChecked(),true);
    assert.equal(await createCb.isChecked(),false);
    await createCb.check();
    assert.equal(await trackerGroup.getByRole("checkbox",{name:"Use Project tracker in this conversation"}).isChecked(),true);
    await searchCb.uncheck();
    const parentIndeterminate=await trackerGroup.getByRole("checkbox",{name:"Use Project tracker in this conversation"}).evaluate((el:HTMLInputElement)=>el.indeterminate);
    assert.equal(parentIndeterminate,true,"partial per-tool selection sets indeterminate parent checkbox");
    await dialog.getByRole("button",{name:"Close Agent settings",exact:true}).click();
    await dialog.waitFor({state:"hidden"});
    const sel=await page.evaluate(()=>(window as any).__remoteMcpTest.selection());
    assert.deepEqual(sel.mcpTools,["mcp__project_tracker__create_issue"]);

    // 2. Settings Advanced settings saves secret headers (write-only) + legacy SSE, and renders redacted diagnostics.
    await page.evaluate(()=>(window as any).__remoteMcpTest.setView("settings"));
    await page.getByRole("button",{name:"Add connection",exact:true}).click();
    await page.getByRole("textbox",{name:/^Name/}).fill("Legacy Gateway");
    await page.getByRole("textbox",{name:"Service URL",exact:true}).fill("https://legacy.example.com/sse");
    await page.getByRole("combobox",{name:"Authentication",exact:true}).selectOption("none");
    await page.locator("summary").filter({hasText:"Advanced settings"}).click();
    await page.getByLabel(/Prefer legacy HTTP\+SSE transport/).check();
    await page.getByRole("button",{name:"Add secret header",exact:true}).click();
    await page.getByLabel("Secret header 1 name").fill("X-Api-Key");
    await page.getByLabel("Secret header 1 value").fill("top-secret-ui-header-val");
    await page.getByRole("button",{name:"Connect",exact:true}).click();
    const legacyCard=page.getByRole("region",{name:"Legacy Gateway connection"});
    await legacyCard.getByText("Ready with 1 tool",{exact:true}).waitFor();
    assert.match(await legacyCard.innerText(),/Saved secret headers: X-Api-Key/);
    assert.doesNotMatch(await page.locator("body").innerText(),/top-secret-ui-header-val/);

    await page.evaluate(()=>(window as any).__remoteMcpTest.setBehavior({
      testFailure:{status:"error",error:"MCP server `local_files`: process exited during initialize",diagnostics:"stderr: failed to load config key=[REDACTED]"}
    }));
    const localCard=page.getByRole("region",{name:"Local files connection"});
    await localCard.getByRole("button",{name:"Test connection",exact:true}).click();
    await localCard.getByText("Connection failed",{exact:true}).waitFor();
    await localCard.locator("summary").filter({hasText:"Error diagnostics"}).click();
    assert.match(await localCard.innerText(),/failed to load config key=\[REDACTED\]/);
    assert.deepEqual(errors,[]);
  }finally{await page.close();}
});
