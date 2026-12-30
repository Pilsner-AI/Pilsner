use crate::{
    Domain, LicenseError, Trust,
    gate::{Action, Gate, ManagedRequest},
    policy::Decision,
    store::{Store, StoreError},
    valid_id,
};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Mutex,
};
use wasmtime::{Config, Engine, Instance, Module, StoreLimits, StoreLimitsBuilder};

pub const MAX_MODULE_BYTES: usize = 64 * 1024;
pub const MAX_MEMORY_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_FUEL: u64 = 100_000;
const HOOK_LIMIT_PER_MACHINE: u32 = 64;
pub const MANAGEMENT_PRINCIPAL: &str = "organization_administrator";

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    WorkspaceSetup,
    WorktreeSetup,
    BeforeAgentTurn,
}

impl HookEvent {
    const fn as_input(self) -> i32 {
        match self {
            Self::WorkspaceSetup => 1,
            Self::WorktreeSetup => 2,
            Self::BeforeAgentTurn => 3,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HookOutcome {
    Passed,
    Blocked,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HookManifest {
    pub schema: u16,
    pub organization_id: String,
    pub repository_id: String,
    pub hook_id: String,
    pub revision: u64,
    pub module_sha256: String,
    pub events: BTreeSet<HookEvent>,
}

impl HookManifest {
    pub fn resource(&self) -> String {
        format!(
            "repo/{}/hook/{}/{}",
            self.repository_id, self.hook_id, self.module_sha256
        )
    }
}

#[derive(Clone)]
pub struct HookTrust(Trust);

impl HookTrust {
    pub fn new(keys: BTreeMap<String, [u8; 32]>) -> Result<Self, LicenseError> {
        Ok(Self(Trust::new(keys)?))
    }

    pub fn verify(&self, signed: &str, wasm: &[u8]) -> Result<HookManifest, StoreError> {
        let manifest: HookManifest = self.0.verify(signed, Domain::ManagedHook)?;
        if wasm.is_empty()
            || wasm.len() > MAX_MODULE_BYTES
            || manifest.schema != 1
            || manifest.events.is_empty()
            || !(1..=i64::MAX as u64).contains(&manifest.revision)
            || !valid_id(&manifest.organization_id)
            || !valid_id(&manifest.repository_id)
            || !valid_id(&manifest.hook_id)
            || manifest.module_sha256 != module_sha256(wasm)
        {
            return Err(StoreError::InvalidHook);
        }
        Ok(manifest)
    }
}

pub fn module_sha256(wasm: &[u8]) -> String {
    base16ct::lower::encode_string(&Sha256::digest(wasm))
}

pub struct HookRuntime {
    engine: Engine,
    execution: Mutex<()>,
}

impl HookRuntime {
    pub fn new() -> Result<Self, StoreError> {
        let mut config = Config::new();
        config
            .consume_fuel(true)
            .max_wasm_stack(128 * 1024)
            .wasm_simd(false)
            .wasm_relaxed_simd(false)
            .wasm_multi_memory(false)
            .wasm_memory64(false)
            .wasm_tail_call(false)
            .wasm_backtrace_max_frames(None);
        Ok(Self {
            engine: Engine::new(&config).map_err(|_| StoreError::InvalidHook)?,
            execution: Mutex::new(()),
        })
    }

    fn compile(&self, wasm: &[u8]) -> Result<Module, StoreError> {
        let module =
            Module::from_binary(&self.engine, wasm).map_err(|_| StoreError::InvalidHook)?;
        if module.imports().next().is_some() {
            return Err(StoreError::InvalidHook);
        }
        let export = module
            .get_export("pilsner_hook")
            .ok_or(StoreError::InvalidHook)?;
        let wasmtime::ExternType::Func(ty) = export else {
            return Err(StoreError::InvalidHook);
        };
        let matches_i32 = |mut types: Box<dyn ExactSizeIterator<Item = wasmtime::ValType> + '_>| {
            types.len() == 1 && matches!(types.next(), Some(wasmtime::ValType::I32))
        };
        if !matches_i32(Box::new(ty.params())) || !matches_i32(Box::new(ty.results())) {
            return Err(StoreError::InvalidHook);
        }
        Ok(module)
    }

    fn execute(&self, module: &Module, event: HookEvent) -> Result<HookOutcome, StoreError> {
        let limits: StoreLimits = StoreLimitsBuilder::new()
            .memory_size(MAX_MEMORY_BYTES)
            .table_elements(512)
            .instances(1)
            .memories(1)
            .tables(1)
            .trap_on_grow_failure(true)
            .build();
        let mut store = wasmtime::Store::new(&self.engine, limits);
        store.limiter(|limits| limits);
        store
            .set_fuel(MAX_FUEL)
            .map_err(|_| StoreError::InvalidHook)?;
        let instance =
            Instance::new(&mut store, module, &[]).map_err(|_| StoreError::InvalidHook)?;
        let function = instance
            .get_typed_func::<i32, i32>(&mut store, "pilsner_hook")
            .map_err(|_| StoreError::InvalidHook)?;
        match function
            .call(&mut store, event.as_input())
            .map_err(|_| StoreError::InvalidHook)?
        {
            0 => Ok(HookOutcome::Passed),
            1 => Ok(HookOutcome::Blocked),
            _ => Err(StoreError::InvalidHook),
        }
    }
}

/// Execution limits and signature trust always travel together.
#[derive(Clone, Copy)]
pub struct HookContext<'a> {
    pub runtime: &'a HookRuntime,
    pub trust: &'a HookTrust,
}

/// A repository hook revision pinned in the host operator's deployment.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HookRequirement {
    pub hook_id: String,
    pub revision: u64,
    pub expires_at: Option<i64>,
}

impl HookRequirement {
    pub fn is_valid(&self) -> bool {
        valid_id(&self.hook_id)
            && !matches!(self.hook_id.as_str(), "." | "..")
            && (1..=i64::MAX as u64).contains(&self.revision)
            && self.expires_at.is_none_or(|expiry| expiry > 0)
    }
}

enum HookBinding<'a> {
    Resource(&'a str),
    Required(&'a HookRequirement),
}

impl Gate<'_> {
    /// Only call with identity and current groups previously verified by the daemon.
    pub fn install_hook(
        &self,
        context: HookContext<'_>,
        actor: &ManagedRequest<'_>,
        signed: &str,
        wasm: &[u8],
        approval: &str,
        now: i64,
    ) -> Result<HookManifest, StoreError> {
        let HookContext { runtime, trust } = context;
        let manifest = trust.verify(signed, wasm)?;
        if actor.action != Action::HookInstall
            || manifest.organization_id != self.organization
            || actor.repository != Some(&manifest.repository_id)
            || actor.resource != manifest.resource()
        {
            return Err(StoreError::WrongScope);
        }
        let _guard = runtime
            .execution
            .lock()
            .map_err(|_| StoreError::StoreUnavailable)?;
        runtime.compile(wasm)?;
        let mut db = self.store.conn()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if self.store.authorize_managed(
            &tx,
            self.organization,
            self.machine,
            actor,
            Some(approval),
            now,
        )? != Decision::Allow
        {
            tx.commit()?;
            return Err(StoreError::PolicyDenied);
        }
        let revision = manifest.revision as i64;
        let prior: Option<i64> = tx.query_row(
            "SELECT revision FROM managed_hooks WHERE org=?1 AND machine=?2 AND repository=?3 AND id=?4",
            params![self.organization,self.machine,manifest.repository_id,manifest.hook_id], |row| row.get(0)
        ).optional()?;
        if prior.is_some_and(|old| old >= revision) {
            return Err(StoreError::RevisionConflict);
        }
        if prior.is_none() {
            let count: u32 = tx.query_row(
                "SELECT count(*) FROM managed_hooks WHERE org=?1 AND machine=?2",
                params![self.organization, self.machine],
                |row| row.get(0),
            )?;
            if count >= HOOK_LIMIT_PER_MACHINE {
                return Err(StoreError::InvalidHook);
            }
        }
        tx.execute(
            "INSERT INTO managed_hooks (org,machine,repository,id,revision,signed,wasm) VALUES (?1,?2,?3,?4,?5,?6,?7)
             ON CONFLICT(org,machine,repository,id) DO UPDATE SET revision=excluded.revision,signed=excluded.signed,wasm=excluded.wasm",
            params![self.organization,self.machine,manifest.repository_id,manifest.hook_id,revision,signed,wasm],
        )?;
        Store::audit(
            &tx,
            now,
            self.organization,
            Some(self.machine),
            "hook_installed",
            manifest.revision,
        )?;
        tx.commit()?;
        Ok(manifest)
    }

    /// No module is run unless the signed scope, event, and current machine policy all match.
    pub fn run_hook(
        &self,
        context: HookContext<'_>,
        actor: &ManagedRequest<'_>,
        hook_id: &str,
        event: HookEvent,
        approval: Option<&str>,
        now: i64,
    ) -> Result<HookOutcome, StoreError> {
        if actor.action != Action::HookExecute || !valid_id(hook_id) {
            return Err(StoreError::WrongScope);
        }
        self.run_scoped_hook(
            context,
            actor,
            (hook_id, event, HookBinding::Resource(actor.resource)),
            approval,
            now,
        )
    }

    /// After authorizing the dispatch itself, resolve its required hook from trusted deployment scope.
    /// The installed document supplies the HookExecute resource after its signature is rechecked.
    pub fn run_required_hook(
        &self,
        context: HookContext<'_>,
        actor: &ManagedRequest<'_>,
        required: &HookRequirement,
        event: HookEvent,
        now: i64,
    ) -> Result<HookOutcome, StoreError> {
        let matching_action = match event {
            HookEvent::WorkspaceSetup => actor.action == Action::WorkspaceSetup,
            HookEvent::WorktreeSetup => {
                matches!(actor.action, Action::WorktreeCreate | Action::WorktreeSetup)
            }
            HookEvent::BeforeAgentTurn => actor.action == Action::AgentTurn,
        };
        if !matching_action {
            return Err(StoreError::WrongScope);
        }
        if !required.is_valid() || required.expires_at.is_some_and(|expiry| now >= expiry) {
            return Err(StoreError::InvalidHook);
        }
        self.run_scoped_hook(
            context,
            actor,
            (&required.hook_id, event, HookBinding::Required(required)),
            None,
            now,
        )
    }

    fn run_scoped_hook(
        &self,
        context: HookContext<'_>,
        actor: &ManagedRequest<'_>,
        (hook_id, event, binding): (&str, HookEvent, HookBinding<'_>),
        approval: Option<&str>,
        now: i64,
    ) -> Result<HookOutcome, StoreError> {
        let HookContext { runtime, trust } = context;
        let repository = actor
            .repository
            .filter(|repo| valid_id(repo))
            .ok_or(StoreError::WrongScope)?;
        let _guard = runtime
            .execution
            .lock()
            .map_err(|_| StoreError::StoreUnavailable)?;
        let (revision, signed, wasm): (i64, String, Vec<u8>) = self.store.conn()?.query_row(
            "SELECT revision,signed,wasm FROM managed_hooks WHERE org=?1 AND machine=?2 AND repository=?3 AND id=?4",
            params![self.organization,self.machine,repository,hook_id], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?))
        ).optional()?.ok_or(StoreError::InvalidHook)?;
        let manifest = trust.verify(&signed, &wasm)?;
        let resource = manifest.resource();
        if manifest.organization_id != self.organization
            || manifest.repository_id != repository
            || manifest.hook_id != hook_id
            || !manifest.events.contains(&event)
            || manifest.revision as i64 != revision
        {
            return Err(StoreError::WrongScope);
        }
        match binding {
            HookBinding::Resource(expected) if expected != resource => {
                return Err(StoreError::WrongScope);
            }
            HookBinding::Required(expected) if manifest.revision != expected.revision => {
                return Err(StoreError::RevisionConflict);
            }
            _ => {}
        }
        let hook_actor = ManagedRequest {
            subject: actor.subject,
            groups: actor.groups,
            repository: actor.repository,
            action: Action::HookExecute,
            resource: &resource,
        };
        {
            let mut db = self.store.conn()?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let current: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM managed_hooks WHERE org=?1 AND machine=?2 AND repository=?3 AND id=?4 AND signed=?5 AND revision=?6 AND wasm=?7)",
                params![self.organization,self.machine,repository,hook_id,signed,revision,wasm], |row| row.get(0)
            )?;
            if !current {
                return Err(StoreError::InvalidHook);
            }
            if self.store.authorize_managed(
                &tx,
                self.organization,
                self.machine,
                &hook_actor,
                approval,
                now,
            )? != Decision::Allow
            {
                tx.commit()?;
                return Err(StoreError::PolicyDenied);
            }
            tx.commit()?;
        }
        let result = runtime
            .compile(&wasm)
            .and_then(|module| runtime.execute(&module, event));
        let mut db = self.store.conn()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let kind = match &result {
            Ok(HookOutcome::Passed) => "hook_passed",
            Ok(HookOutcome::Blocked) => "hook_blocked",
            Err(_) => "hook_trapped",
        };
        Store::audit(
            &tx,
            now,
            self.organization,
            Some(self.machine),
            kind,
            manifest.revision,
        )?;
        tx.commit()?;
        result
    }
}
