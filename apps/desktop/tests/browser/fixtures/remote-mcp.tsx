import { useState } from "react";
import { createRoot } from "react-dom/client";
import type { ClientSessionState, DesktopMcpRequest, DesktopMcpResponse, DesktopMcpServer } from "@axiom/axiom-acp-client";
import type { AgentSelection } from "@axiom/chat-ui/AgentModeControl";
import { ChatView } from "../../../src/renderer/src/components/ChatView";
import { McpConnectionsPanel } from "../../../src/renderer/src/components/McpConnectionsPanel";
import { TeeVerificationBadge } from "../../../src/renderer/src/components/TeeVerificationBadge";
import { securityEvidence } from "../../../../../fixtures/desktop-security.mts";
import "../../../src/renderer/src/index.css";

const remote: DesktopMcpServer = { name:"project_tracker", displayName:"Project tracker", command:"", args:[], remote:{url:"https://mcp.example.com/mcp",auth:"oauth"},enabled:true,environmentKeys:[],credentialId:"fixture-grant",status:"tested",toolCount:2,tools:[
  {name:"mcp__project_tracker__search_issues",remoteName:"search_issues",description:"Find issues in your projects.",schemaHash:"search"},
  {name:"mcp__project_tracker__create_issue",remoteName:"create_issue",description:"Create an issue in a project.",schemaHash:"create"},
] };
const local: DesktopMcpServer = { name:"local_files",displayName:"Local files",command:"/usr/local/bin/files-mcp",args:[],enabled:true,environmentKeys:[],status:"tested",toolCount:1,tools:[
  {name:"mcp__local_files__read_file",remoteName:"read_file",description:"Read a file on this computer.",schemaHash:"read"},
] };
type TestBehavior = {
  testFailure?: { status: "error" | "needs_auth"; error: string; diagnostics?: string; clearTools?: boolean; once?: boolean } | null;
  connectMode?: "ok" | "slow" | "fail";
};
let snapshot: DesktopMcpResponse = {remoteSupported:true,v3Supported:true,revision:1,servers:[remote,local],selectedTools:[]};
let behavior: TestBehavior = {};
let pendingConnect: { name: string; cancel: () => void } | null = null;
const calls: DesktopMcpRequest[] = [];
function Harness() {
  const [view,setView] = useState("chat");
  const [config,setConfig] = useState(snapshot);
  const [selection,setSelection] = useState<AgentSelection>({enabled:false,permission:"approve_commands",workingDirectory:null,mcpTools:[remote.tools[0]!.name]});
  const [session,setSession] = useState<ClientSessionState>({sessionId:"fixture",title:"Project review",cwd:"",settings:{model:"test-model",thinkingLevel:"medium",permissionProfile:"none"},security:{state:"verified"},securityEvidence:securityEvidence(),modes:[],currentModeId:null,configOptions:[],running:false,needsResync:false,threadRevision:1,lastTimelineSequence:2,interactions:[],timeline:[
    {id:"question",kind:"user",text:"Find open issues related to customer onboarding.",status:"completed"},
    {id:"tool",kind:"tool",text:"",tool:{callId:"search",name:remote.tools[0]!.name,title:remote.tools[0]!.name,kind:"other",status:"completed",started:true,input:{query:"customer onboarding",status:"open"},content:[{type:"text",text:"Found 3 open issues."}],locations:[],mcpSource:{server:"Project tracker",destination:"https://history.example.com/mcp"}}},
    {id:"answer",kind:"assistant",text:"I found three open issues related to customer onboarding. Two concern the welcome flow, and one concerns account setup.",status:"completed"},
  ]});
  Object.assign(window,{axiomDesktop:{agent:{desktopMcp:async(request:DesktopMcpRequest)=>{
    calls.push(structuredClone(request));
    const action=request.action;
    if(action.kind==="cancel_connect") {
      if(pendingConnect && pendingConnect.name===action.name) pendingConnect.cancel();
      return structuredClone(snapshot);
    }
    if(action.kind!=="list" && request.expectedRevision!==snapshot.revision) throw new Error("MCP settings changed");
    if(action.kind==="save") {
      const {env,bearerToken,secretHeaders,...input}=action.server;
      const previous=snapshot.servers.find(s=>s.name===input.name);
      const nextCredential = bearerToken === "" ? null : bearerToken ? "new-token" : previous?.credentialId ?? null;
      const nextSecretHeaderKeys = secretHeaders !== undefined ? Object.keys(secretHeaders) : previous?.secretHeaderKeys ?? [];
      const needsAuth = !!input.remote?.auth && input.remote.auth !== "none" && !nextCredential;
      const saved:DesktopMcpServer={...input,command:input.command??"",args:input.args??[],enabled:input.enabled,environmentKeys:Object.keys(env??{}),secretHeaderKeys:nextSecretHeaderKeys,credentialId:nextCredential,tools:[],toolCount:0,status:needsAuth?"needs_auth":"untested",error:null,diagnostics:null};
      snapshot={...snapshot,revision:snapshot.revision+1,servers:[...snapshot.servers.filter(s=>s.name!==saved.name),saved]};
    } else if(action.kind==="import") {
      let nextServers=[...snapshot.servers];
      for(const entry of action.servers) {
        const {env,bearerToken,secretHeaders,...input}=entry;
        const nextCredential = bearerToken ? "new-token" : null;
        const needsAuth = !!input.remote?.auth && input.remote.auth !== "none" && !nextCredential;
        const saved:DesktopMcpServer={...input,command:input.command??"",args:input.args??[],enabled:false,environmentKeys:Object.keys(env??{}),secretHeaderKeys:Object.keys(secretHeaders??{}),credentialId:nextCredential,tools:[],toolCount:0,status:needsAuth?"needs_auth":"untested",error:null,diagnostics:null};
        nextServers=[...nextServers.filter(s=>s.name!==saved.name),saved];
      }
      snapshot={...snapshot,revision:snapshot.revision+1,servers:nextServers};
    } else if(action.kind==="test") {
      const failure = behavior.testFailure;
      if(failure) {
        if(failure.once !== false) behavior = { ...behavior, testFailure: null };
        snapshot={...snapshot,revision:snapshot.revision+1,servers:snapshot.servers.map(s=>s.name===action.name?{...s,status:failure.status,error:failure.error,diagnostics:failure.diagnostics??null,tools:failure.clearTools===false?s.tools:[],toolCount:failure.clearTools===false?(s.toolCount??s.tools.length):0}:s)};
      } else {
        snapshot={...snapshot,revision:snapshot.revision+1,servers:snapshot.servers.map(s=>s.name===action.name?{...s,status:"tested",error:null,diagnostics:null,toolCount:1,tools:[{name:`mcp__${s.name}__lookup`,remoteName:"lookup",description:"Look up a project.",schemaHash:"fixture"}]}:s)};
      }
    } else if(action.kind==="disconnect") snapshot={...snapshot,revision:snapshot.revision+1,servers:snapshot.servers.map(s=>s.name===action.name?{...s,status:"needs_auth",error:null,credentialId:null,enabled:false,tools:[],toolCount:0}:s)};
    else if(action.kind==="delete") snapshot={...snapshot,revision:snapshot.revision+1,servers:snapshot.servers.filter(s=>s.name!==action.name)};
    else if(action.kind==="connect") {
      if(behavior.connectMode==="slow") {
        await new Promise<void>((_resolve, reject) => {
          pendingConnect = {
            name: action.name,
            cancel: () => {
              pendingConnect = null;
              behavior = { ...behavior, connectMode: "ok" };
              reject(new Error("operation cancelled"));
            },
          };
        });
      }
      if(behavior.connectMode==="fail") {
        behavior = { ...behavior, connectMode: "ok" };
        throw new Error("MCP authorization discovery timed out");
      }
      snapshot={...snapshot,revision:snapshot.revision+1,servers:snapshot.servers.map(s=>s.name===action.name?{...s,credentialId:"fixture-oauth",status:"untested",error:null}:s)};
    }
    setConfig(snapshot);return structuredClone(snapshot);
  }}},__remoteMcpTest:{calls:()=>calls,snapshot:()=>snapshot,selection:()=>selection,setView,setSession,
    setBehavior:(next:TestBehavior)=>{behavior=next;},
    setRemoteSupported:(remoteSupported:boolean)=>{snapshot={...snapshot,remoteSupported};setConfig(snapshot);},
    setServers:(servers:DesktopMcpServer[])=>{snapshot={...snapshot,revision:snapshot.revision+1,servers};setConfig(snapshot);},
    setTool:(changes:Record<string,unknown>)=>setSession(current=>({...current,timeline:current.timeline.map(item=>item.tool?{...item,tool:{...item.tool,...changes}}:item)}))}});
  return <div className="h-screen bg-[var(--color-bg-base)] p-4 text-[var(--color-text-primary)]">
    <main className="relative h-full overflow-hidden rounded-[22px] bg-[var(--surface-stage)] shadow-glass-card">
      {view==="settings"?<div className="mx-auto h-full max-w-[760px] overflow-y-auto p-8"><h1 className="mb-2 text-[22px] font-medium">MCP connections</h1><p className="mb-7 text-[13px] text-[var(--color-text-tertiary)]">Connect local processes and remote services to your conversations.</p><McpConnectionsPanel/></div>:<>
        <header className="absolute inset-x-0 top-0 z-30 flex h-12 items-center justify-between px-4 text-[13px] text-[var(--color-text-secondary)]">
          <span>Project review</span>
          <TeeVerificationBadge key={JSON.stringify(["fixture", session.sessionId, "test-model"])} session={session}
            model={{id:"test-model",label:"DeepSeek V4 Flash",shortLabel:"DeepSeek V4 Flash",providerId:"near",providerLabel:"NEAR",model:"test-model",supportedReasoningEfforts:[],inputPriceMicrousdPerMillionTokens:null,outputPriceMicrousdPerMillionTokens:null}}
            modelId="test-model" webEnabled={false} mcpServers={config.servers} selectedMcpTools={selection.mcpTools} onVerify={()=>{}} />
        </header>
        <ChatView session={session} draft="" onDraftChange={()=>{}} onSubmit={()=>{}} onStop={()=>{}} isStreaming={false}
          models={[{id:"test-model",label:"DeepSeek V4 Flash",shortLabel:"DeepSeek V4 Flash",providerId:"near",providerLabel:"NEAR",model:"test-model",supportedReasoningEfforts:[],inputPriceMicrousdPerMillionTokens:null,outputPriceMicrousdPerMillionTokens:null}]}
          selectedModelId="test-model" modelStatusLabel="" onModelChange={()=>{}} reasoningEffort="medium" onReasoningEffortChange={()=>{}} securityScope="fixture" webEnabled={false} onWebToggle={()=>{}}
          agentControl={{scope:"fixture",selection,mcpServers:config.servers,mcpV3Supported:Boolean(config.v3Supported),onManageMcp:()=>setView("settings"),onApply:async next=>setSelection(next),onChooseDirectory:async()=>null}} />
      </>}
    </main>
  </div>;
}
createRoot(document.getElementById("root")!).render(<Harness/>);
