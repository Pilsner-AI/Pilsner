import type { SwarmInspect } from "@getpaseo/protocol/swarm";


export function comparisonFixture(): SwarmInspect {
  return {
    requestId:"fixture", runId:"run", policy:{providerAllowlist:[],hostAllowlist:[],networkAllowed:false,
      externalDestinations:[],requireTwoPersonR3:false},
    swarm:{id:"s",workspaceId:"workspace",ownerId:"owner",title:"Document checks",
      nodes:["first","second","third"].map((id,index)=>({id,agentId:["agent-a","agent-b","agent-c"][index],provider:"fixture",title:id,kind:"review",topology:"local",riskClass:"r0",maxAttempts:1,
        requiredArtifacts:[],dependsOn:[]})),
      budget:{wallClockSeconds:60,providerBudgetCents:0,maxParallel:1,maxChildren:3,maxDepth:3},
      autoApproveThrough:0,evaluatorRequired:false,createdAt:"now",updatedAt:"now"},
    runs:[{id:"run",swarmId:"s",status:"completed",revision:4,spentSeconds:0,spentCents:0,activeChildren:0,createdAt:"now"}],
    attempts:[
      { id:"a",nodeId:"first",runId:"run",status:"completed",attempt:1,
        reviewer:{agentId:"agent-a",provider:"fixture",model:"Fixture A"},reviewerEvidence:"The manual has a contents page." },
      { id:"b",nodeId:"second",runId:"run",status:"completed",attempt:1,
        reviewer:{agentId:"agent-b",provider:"fixture",model:"Fixture B"},reviewerEvidence:"The manual lacks an index." },
      { id:"c",nodeId:"third",runId:"run",status:"completed",attempt:1,
        reviewer:{agentId:"agent-c",provider:"fixture",model:"Fixture A"},reviewerEvidence:"Original reader two." },
    ],
    approvals:[], evaluations:[{id:"operator",runId:"run",nodeId:"first",attemptId:"a",rubric:"Contents",passed:true,blocking:false,
      reason:"This is an operator judgment, not a model quote.",createdAt:"now"}], artifacts:[],
  };
}
