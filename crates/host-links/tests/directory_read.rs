use pilsner_host_links::{Operation, Scope};
use serde_json::{Value, json};

#[test]
fn only_known_bounded_read_queries_cross_the_device_operation_boundary() {
    for request in [
        json!({"type":"fetch_agent_request","agentId":"agt_one","requestId":"test"}),
        json!({"type":"fetch_workspace_request","workspaceId":"ws_one","requestId":"test"}),
        json!({"type":"fetch_agents_request","requestId":"test","scope":"active",
            "filter":{"workspaceId":"ws_one","excludeSubagents":true},
            "sort":[{"key":"updated_at","direction":"desc"}],"page":{"limit":10,"cursor":"previous"}}),
        json!({"type":"fetch_workspaces_request","requestId":"test","filter":{"projectId":"prj_one"}}),
        json!({"type":"fetch_agent_timeline_request","agentId":"agt_one","requestId":"test",
            "direction":"after","projection":"projected","cursor":{"epoch":"epoch","seq":42},"limit":100}),
    ] {
        let operation = Operation::directory_read(request.clone()).unwrap();
        assert!(Scope::Observe.allows(&operation));
        assert_eq!(operation.rpc(), ("directory.read", json!({})));
        assert_eq!(
            serde_json::to_value(&operation).unwrap(),
            json!({"type":"directory_read","request":request}),
        );
        let decoded: Operation =
            serde_json::from_value(serde_json::to_value(&operation).unwrap()).unwrap();
        assert_eq!(operation, decoded);
    }
    for invalid in [
        json!({"type":"agent.send","requestId":"test","id":"agt_one","prompt":"fixture"}),
        json!({"type":"session","requestId":"test","message":{"type":"fetch_agents_request"}}),
        json!({"type":"fetch_agents_request","requestId":"test","subscribe":{}}),
        json!({"type":"fetch_workspaces_request","requestId":"test","sync":{}}),
        json!({"type":"fetch_agents_request","requestId":"test","filter":{"includeInternal":true}}),
        json!({"type":"fetch_agents_request","requestId":"test","filter":{"includeArchived":true}}),
        json!({"type":"fetch_agents_request","requestId":"test","filter":{"arbitrary":true}}),
        json!({"type":"fetch_workspaces_request","requestId":"test","page":{"limit":101}}),
        json!({"type":"fetch_agent_timeline_request","requestId":"test","agentId":"agt_one","limit":0}),
        json!({"type":"fetch_agent_timeline_request","requestId":"test","agentId":"agt_one","projection":"canonical"}),
        json!({"type":"fetch_agent_timeline_request","requestId":"test","agentId":"agt_one","wholeTurns":true}),
        json!({"type":"fetch_agent_timeline_request","requestId":"test","agentId":"agt_one",
            "cursor":{"epoch":"e","seq":9_007_199_254_740_992u64}}),
        json!({"type":"fetch_agent_request","requestId":"","agentId":"agt_one"}),
        json!({"type":"fetch_workspace_request","requestId":"test","workspaceId":"x".repeat(129)}),
        json!({"type":"fetch_agents_request","requestId":"t".repeat(129)}),
        Value::Null,
    ] {
        assert!(
            Operation::directory_read(invalid.clone()).is_err(),
            "{invalid}"
        );
    }
}
