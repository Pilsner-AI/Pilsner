use pilsner_host_links::{Operation, Scope};
use serde_json::{Value, json};

#[test]
fn bounded_mcp_reads_round_trip_with_a_fixed_rpc_fallback() {
    for (method, args) in [
        (
            "workspace.discover",
            json!({"query":"orchard","projectId":"prj_one","cwd":"/orchard",
                "includeBackground":false,"limit":20}),
        ),
        ("workspace.inspect", json!({"workspaceId":"ws_one"})),
        (
            "agent.discover",
            json!({"query":"","workspaceId":"ws_one","cwd":"/orchard",
                "statuses":["initializing","idle","running","error","closed"],
                "includeBackground":false,"includeArchived":false,"limit":100}),
        ),
        ("agent.status", json!({"agentId":"agt_one"})),
        ("agent.activity", json!({"agentId":"agt_one","limit":20})),
    ] {
        let operation = Operation::tool_read(method, args.clone()).unwrap();
        for scope in [Scope::Observe, Scope::Interact] {
            assert!(scope.allows(&operation));
        }
        assert_eq!(operation.rpc(), ("mcp.host.read", json!({})));
        let wire = serde_json::to_value(&operation).unwrap();
        assert_eq!(
            wire,
            json!({"type":"tool_read","method":method,"args":args})
        );
        assert_eq!(
            serde_json::from_value::<Operation>(wire).unwrap(),
            operation
        );
    }
}

#[test]
fn invalid_tool_reads_fail_both_construction_and_wire_decoding() {
    for (method, args) in [
        ("agent.send", json!({"agentId":"agt_one","prompt":"test"})),
        ("mcp.host.read", json!({})),
        ("agent.discover", Value::Null),
        ("agent.discover", json!({"labels":{}})),
        ("agent.discover", json!({"includeArchived":true})),
        ("agent.discover", json!({"includeBackground":true})),
        ("workspace.discover", json!({"includeArchived":false})),
        ("workspace.discover", json!({"includeBackground":null})),
        ("workspace.discover", json!({"serverId":"srv_nested"})),
        (
            "workspace.discover",
            json!({"cwd":{"serverId":"srv_nested"}}),
        ),
        ("workspace.discover", json!({"cwd":" /orchard "})),
        ("workspace.discover", json!({"projectId":null})),
        ("workspace.discover", json!({"limit":0})),
        ("workspace.discover", json!({"limit":101})),
        ("workspace.discover", json!({"limit":2.5})),
        ("workspace.discover", json!({"query":"x".repeat(1025)})),
        ("workspace.discover", json!({"cwd":"/".repeat(4096)})),
        ("workspace.discover", json!({"cwd":"\\".repeat(2200)})),
        ("agent.discover", json!({"statuses":["archived"]})),
        ("agent.discover", json!({"statuses":[null]})),
        (
            "agent.status",
            json!({"agentId":{"serverId":"srv_nested","id":"agt_one"}}),
        ),
        (
            "agent.status",
            json!({"agentId":"agt_one","callerAgentId":"agt_other"}),
        ),
        ("agent.status", json!({"agentId":"srv_nested/agt_one"})),
        ("agent.status", json!({"agentId":"x".repeat(129)})),
        ("agent.status", json!({})),
        ("agent.activity", json!({"agentId":"agt_one"})),
        ("agent.activity", json!({"agentId":"agt_one","limit":101})),
        ("agent.activity", json!({"agentId":"agt_one","limit":0})),
        ("agent.activity", json!({"agentId":"agt_one","limit":2.5})),
        (
            "agent.activity",
            json!({"agentId":"agt_one","limit":20,"workspaceId":"ws_other"}),
        ),
        (
            "agent.update",
            json!({"agentId":"agt_one","settings":{"modeId":"direct"}}),
        ),
        ("workspace.inspect", json!({"workspaceId":""})),
        ("workspace.inspect", json!({})),
    ] {
        assert!(
            Operation::tool_read(method, args.clone()).is_err(),
            "{method}: {args}"
        );
        let wire = json!({"type":"tool_read","method":method,"args":args});
        assert!(
            serde_json::from_value::<Operation>(wire).is_err(),
            "{method}: {args}"
        );
    }
    assert!(
        serde_json::from_value::<Operation>(json!({"type":"tool_read","method":"agent.status",
            "args":{"agentId":"agt_one"},"serverId":"srv_nested"}))
        .is_err()
    );
}
