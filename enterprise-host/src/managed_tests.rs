use super::*;
use ed25519_dalek::{Signer, SigningKey};
use pilsner_enterprise::{
    Domain,
    approval::ApprovalRequest,
    hooks::{HookManifest, MANAGEMENT_PRINCIPAL, module_sha256},
    signed_envelope, signing_message,
};
use serde_json::json;

const NOW: i64 = 50;
const AGENT: &str = "agent-one";
const CALLBACK: &str = "fe7e2d0e-8128-4233-8e8b-a01bebde1923";

fn envelope(
    key: &SigningKey,
    id: &str,
    domain: Domain,
    value: &impl serde::Serialize,
) -> Result<String> {
    let body = serde_json::to_vec(value)?;
    let signature = key.sign(&signing_message(domain, id, &body)?);
    Ok(signed_envelope(id, &body, &signature.to_bytes())?)
}

struct Fixture {
    _dir: tempfile::TempDir,
    app: Deployment,
    policy_key: SigningKey,
    hook_key: SigningKey,
}

impl Fixture {
    fn new(config: Value) -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let db = dir.path().join("policies.sqlite");
        let policy_key = SigningKey::from_bytes(&[23; 32]);
        let hook_key = SigningKey::from_bytes(&[24; 32]);
        let path = dir.path().join("deployment.json");
        let verifier = |key: &SigningKey| {
            key.verifying_key()
                .to_bytes()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        };
        let mut binding = json!({
            "organization":"org","machine":"host","database":db,"local_subject":"member","repository":"alpha",
            "license_keys":{"test":verifier(&policy_key)},"policy_keys":{"test":verifier(&policy_key)},
            "hook_keys":{"hook":verifier(&hook_key)},"required_hooks":config
        });
        if binding["required_hooks"].is_null() {
            binding.as_object_mut().unwrap().remove("required_hooks");
            binding.as_object_mut().unwrap().remove("hook_keys");
        }
        fs::write(&path, serde_json::to_vec(&binding)?)?;
        let store = Store::open(
            &db,
            LicenseVerifier::new(BTreeMap::from([(
                "test".into(),
                policy_key.verifying_key().to_bytes(),
            )]))?,
            PolicyVerifier::new(
                BTreeMap::from([("test".into(), policy_key.verifying_key().to_bytes())]),
                None,
            )?,
        )?;
        let terms = envelope(
            &policy_key,
            "test",
            Domain::License,
            &json!({
                "schema":1,"license_id":"l","organization_id":"org","revision":1,"not_before":10,
                "expires_at":200,"max_machines":1,"machine_ids":["host"],"revoked":false
            }),
        )?;
        store.install_license("org", &terms, 11)?;
        let f = Self {
            _dir: dir,
            app: Deployment::open(&path)?,
            policy_key,
            hook_key,
        };
        f.policy(1, "*")?;
        Ok(f)
    }

    fn policy(&self, revision: u64, hook_scope: &str) -> Result<()> {
        let mut rules = vec![
            json!({"subject":MANAGEMENT_PRINCIPAL,"action":"hook_install","effect":"allow","resource":"repo/alpha/hook/*"}),
            json!({"subject":"member","action":"permission_grant","effect":"allow","resource":"repo/alpha/permission_grant/*"}),
            json!({"subject":"member","action":"tool_result","effect":"allow","resource":"repo/alpha/tool_result/*"}),
            json!({"subject":"member","action":"hook_execute","effect":"allow","resource":hook_scope}),
            json!({"subject":"member","action":"provider_choice","effect":"allow","resource":"provider/test"}),
        ];
        for action in [
            "agent_turn",
            "workspace_setup",
            "worktree_create",
            "worktree_setup",
        ] {
            rules.push(json!({"subject":"member","action":action,"effect":"allow","resource":"repo/alpha/*"}));
        }
        let policy = envelope(
            &self.policy_key,
            "test",
            Domain::PolicyLease,
            &json!({
                "schema":1,"organization_id":"org","machine_id":"host","license_id":"l",
                "license_revision":1,"revision":revision,"issued_at":11,"expires_at":100,"rules":rules
            }),
        )?;
        self.app.store.install_policy("org", "host", &policy, 12)?;
        Ok(())
    }

    fn install(
        &self,
        id: &str,
        revision: u64,
        event: HookEvent,
        code: &str,
        key: &SigningKey,
    ) -> Result<()> {
        let wasm = wat::parse_str(format!(
            r#"(module (func (export "pilsner_hook") (param i32) (result i32) {code}))"#
        ))?;
        let manifest = HookManifest {
            schema: 1,
            organization_id: "org".into(),
            repository_id: "alpha".into(),
            hook_id: id.into(),
            revision,
            module_sha256: module_sha256(&wasm),
            events: BTreeSet::from([event]),
        };
        let signed = envelope(key, "hook", Domain::ManagedHook, &manifest)?;
        let resource = manifest.resource();
        let actor = ManagedRequest {
            subject: MANAGEMENT_PRINCIPAL,
            groups: &BTreeSet::new(),
            repository: Some("alpha"),
            resource: &resource,
            action: Action::HookInstall,
        };
        let approval = self.approval(actor.subject, actor.action, &resource)?;
        Gate::new(&self.app.store, "org", "host").install_hook(
            self.app.hooks.as_ref().unwrap().context(),
            &actor,
            &signed,
            &wasm,
            &approval,
            NOW,
        )?;
        Ok(())
    }

    fn approval(&self, subject: &str, action: Action, resource: &str) -> Result<String> {
        Ok(self
            .app
            .store
            .mint_approval(
                "org",
                "host",
                &ApprovalRequest {
                    subject: subject.into(),
                    repository: Some("alpha".into()),
                    action,
                    resource: resource.into(),
                },
                30,
                NOW,
            )?
            .token)
    }

    fn check(&self, now: i64, method: &str, args: Value) -> Result<()> {
        self.app
            .check(now, Origin::ManagedLocal, None, method, &args)
    }
}

#[test]
fn required_hooks_verify_separate_signer_scope_policy_event_and_revision() -> Result<()> {
    let f = Fixture::new(json!({
        "before_agent_turn":[{"hook_id":"turn","revision":1}],
        "workspace_setup":[{"hook_id":"script","revision":1}],
        "worktree_setup":[{"hook_id":"tree","revision":1}]
    }))?;
    let turn = json!({"provider":"test","repository":"forged","hook_id":"ignored"});
    let script = json!({"program":"not-executed"});
    assert!(f.check(NOW, "agent.turn", turn.clone()).is_err());
    assert!(f.check(NOW, "script.run", script.clone()).is_err());
    assert!(f.check(NOW, "worktree.create", Value::Null).is_err());
    assert!(
        f.install(
            "turn",
            1,
            HookEvent::BeforeAgentTurn,
            "i32.const 0",
            &f.policy_key
        )
        .is_err()
    );
    f.install(
        "turn",
        1,
        HookEvent::BeforeAgentTurn,
        "local.get 0 i32.const 3 i32.ne",
        &f.hook_key,
    )?;
    f.install(
        "script",
        1,
        HookEvent::WorktreeSetup,
        "i32.const 0",
        &f.hook_key,
    )?;
    f.install(
        "tree",
        1,
        HookEvent::WorktreeSetup,
        "local.get 0 i32.const 2 i32.ne",
        &f.hook_key,
    )?;
    f.check(NOW, "agent.turn", turn.clone())?;
    assert!(f.check(NOW, "script.run", script.clone()).is_err());
    f.check(NOW, "worktree.create", Value::Null)?;
    f.check(NOW, "worktree.copy_include", Value::Null)?;
    f.policy(2, "repo/other/*")?;
    assert!(f.check(NOW, "agent.turn", turn.clone()).is_err());
    f.policy(3, "repo/alpha/hook/*")?;
    assert!(f.check(100, "agent.turn", turn.clone()).is_err());
    f.install(
        "turn",
        2,
        HookEvent::BeforeAgentTurn,
        "i32.const 0",
        &f.hook_key,
    )?;
    assert!(f.check(NOW, "agent.turn", turn).is_err());
    Ok(())
}

#[test]
fn setup_denies_traps_blocks_and_expired_requirement() -> Result<()> {
    let f = Fixture::new(json!({
        "workspace_setup":[{"hook_id":"setup","revision":1,"expires_at":51}],
        "worktree_setup":[{"hook_id":"trap","revision":1}]
    }))?;
    f.install(
        "setup",
        1,
        HookEvent::WorkspaceSetup,
        "local.get 0 i32.const 1 i32.ne",
        &f.hook_key,
    )?;
    f.install(
        "trap",
        1,
        HookEvent::WorktreeSetup,
        "unreachable",
        &f.hook_key,
    )?;
    f.check(NOW, "script.run", Value::Null)?;
    f.check(NOW, "service.start", Value::Null)?;
    assert!(f.check(51, "script.run", Value::Null).is_err());
    f.check(51, "service.stop", Value::Null)?;
    assert!(f.check(NOW, "worktree.copy_include", Value::Null).is_err());
    let f = Fixture::new(json!({"workspace_setup":[{"hook_id":"block","revision":1}]}))?;
    f.install(
        "block",
        1,
        HookEvent::WorkspaceSetup,
        "i32.const 1",
        &f.hook_key,
    )?;
    assert!(f.check(NOW, "script.run", Value::Null).is_err());
    Ok(())
}

#[test]
fn allow_tokens_bind_both_callback_ids_and_are_single_use_across_wire_shapes() -> Result<()> {
    let f = Fixture::new(Value::Null)?;
    let broad = f.approval(
        "member",
        Action::PermissionGrant,
        "repo/alpha/permission_grant",
    )?;
    let grant = f.approval(
        "member",
        Action::PermissionGrant,
        &format!("repo/alpha/permission_grant/{AGENT}/{CALLBACK}"),
    )?;
    let request = |agent: &str, id: &str, choice: &str, token: &str| json!({"id":agent,"requestId":id,"choice":choice,"approval":token});
    assert!(
        f.check(
            NOW,
            "permission.resolve",
            request(AGENT, CALLBACK, "allow_once", &broad)
        )
        .is_err()
    );
    assert!(
        f.check(
            NOW,
            "permission.resolve",
            request("different", CALLBACK, "allow_once", &grant)
        )
        .is_err()
    );
    assert!(
        f.check(
            NOW,
            "permission.resolve",
            request(
                AGENT,
                "d2bce931-7d1f-4597-a2bb-bad050dae27d",
                "allow_once",
                &grant
            )
        )
        .is_err()
    );
    f.check(
        NOW,
        "permission.resolve",
        request(AGENT, CALLBACK, "deny", &grant),
    )?;
    f.check(NOW,"agent_permission_response",json!({
        "agentId":AGENT,"requestId":CALLBACK,"response":{"behavior":"deny","selectedActionId":"cancel"}
    }))?;
    f.check(NOW,"agent_permission_response",json!({
        "agentId":AGENT,"requestId":CALLBACK,"approval":grant,"response":{"behavior":"allow","selectedActionId":"allow_once"}
    }))?;
    assert!(
        f.check(
            NOW,
            "permission.resolve",
            request(AGENT, CALLBACK, "allow_once", &grant)
        )
        .is_err()
    );
    Ok(())
}
