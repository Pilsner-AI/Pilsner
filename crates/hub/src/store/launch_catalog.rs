//! Fresh, workspace-scoped choices reported by the connectors with execution grants.
use super::*;

const TTL_MS: i64 = 60_000;
const MAX_WORKERS: usize = 1024;
pub(crate) type Catalogs = Arc<Mutex<BTreeMap<String, Reported>>>;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WorkspaceCatalog {
    pub(crate) workspace: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    worktrees: bool,
    pub(crate) providers: Vec<Provider>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Provider {
    pub(crate) id: String,
    modes: BTreeSet<String>,
    models: BTreeMap<String, BTreeSet<String>>,
    default_model: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    native_options: BTreeMap<String, NativeOptions>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    approval_options: Vec<serde_json::Map<String, Value>>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct NativeOptions {
    plan_mode: bool,
    service_tier: BTreeSet<String>,
}

impl Provider {
    fn supports_option(&self, agent: &Agent, key: &str, value: &Value) -> bool {
        if pilsner_domain::native_approval::adapter(key).is_some() {
            return pilsner_domain::native_approval::select(&agent.options).is_ok_and(|selected| {
                selected.is_some_and(|(_, set)| self.approval_options.contains(&set))
            });
        }
        let Some(controls) = agent
            .model
            .as_ref()
            .or(self.default_model.as_ref())
            .and_then(|model| self.native_options.get(model))
        else {
            return false;
        };
        match key {
            "plan_mode" => controls.plan_mode && value.is_boolean(),
            "service_tier" => value
                .as_str()
                .is_some_and(|tier| controls.service_tier.contains(tier)),
            _ => false,
        }
    }
}

pub(crate) struct Reported {
    until: i64,
    spaces: String,
    grant_revision: i64,
    catalogs: Vec<WorkspaceCatalog>,
}

fn choice(value: &str) -> bool {
    !value.is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

pub(crate) struct Validation {
    pub(crate) field: &'static str,
    pub(crate) message: &'static str,
    choice: Option<String>,
}

impl Validation {
    pub(crate) fn path(&self) -> String {
        if self.field == "target" {
            "target.workspace".into()
        } else if self.field == "target.cwd" {
            "target.cwd".into()
        } else {
            self.choice.as_ref().map_or_else(
                || format!("agent.{}", self.field),
                |choice| format!("agent.choices.{}.{}", choice, self.field),
            )
        }
    }
}

impl Store {
    pub(super) fn directory_binding(
        &self,
        conn: &Connection,
        org: &str,
        daemon: &str,
        cwd: &str,
        now: i64,
    ) -> Result<Option<model::DirectoryBinding>> {
        let Some((worker, grant, revision)): Option<(String, String, i64)> = conn
            .query_row(
                "SELECT w.id,w.workspaces,COALESCE(g.revision,0) FROM workers w
             LEFT JOIN worker_grant_revisions g ON g.worker=w.id
             WHERE w.org=?1 AND w.name=?2 AND w.revoked_ms IS NULL",
                params![org, daemon],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?
        else {
            return Ok(None);
        };
        let reports = self.launch_catalogs.lock().map_err(|_| Fault::Internal)?;
        let Some(report) = reports.get(&worker).filter(|report| {
            report.until > now && report.spaces == grant && report.grant_revision == revision
        }) else {
            return Ok(None);
        };
        let mut matches = report
            .catalogs
            .iter()
            .filter(|catalog| catalog.cwd.as_deref() == Some(cwd));
        let Some(target) = matches.next().filter(|_| matches.next().is_none()) else {
            return Ok(None);
        };
        Ok(Some(model::DirectoryBinding {
            worker,
            workspace: target.workspace.clone(),
        }))
    }

    pub(super) fn bind_trigger_directory(
        &self,
        conn: &Connection,
        org: &str,
        trigger: &mut Trigger,
        now: i64,
    ) -> Result<()> {
        if let model::Target::Directory {
            daemon,
            cwd,
            binding,
            ..
        } = &mut trigger.run.target
        {
            *binding = self.directory_binding(conn, org, daemon, cwd, now)?;
            if binding.is_none() {
                return Err(Fault::Invalid(
                    "run.target.cwd: No fresh, unique directory grant for this daemon".into(),
                ));
            }
        }
        Ok(())
    }

    pub(super) fn directory_allows_worktrees(&self, worker: &str, workspace: &str) -> Result<bool> {
        let reports = self.launch_catalogs.lock().map_err(|_| Fault::Internal)?;
        Ok(reports.get(worker).is_some_and(|report| {
            report
                .catalogs
                .iter()
                .any(|entry| entry.workspace == workspace && entry.worktrees)
        }))
    }

    pub(super) fn worker_advertises_agent(
        &self,
        conn: &Connection,
        worker: &str,
        grant: &str,
        workspace: &str,
        agent: &Agent,
        now: i64,
    ) -> Result<bool> {
        let revision: i64 = conn.query_row(
            "SELECT COALESCE(g.revision,0) FROM workers w LEFT JOIN worker_grant_revisions g ON g.worker=w.id WHERE w.id=?1",
            params![worker], |row| row.get(0),
        )?;
        let current = self.launch_catalogs.lock().map_err(|_| Fault::Internal)?;
        let Some(report) = current.get(worker).filter(|report| {
            report.until > now && report.spaces == grant && report.grant_revision == revision
        }) else {
            return Ok(false);
        };
        Ok(report
            .catalogs
            .iter()
            .filter(|catalog| catalog.workspace == workspace)
            .flat_map(|catalog| &catalog.providers)
            .any(|provider| {
                provider.id == agent.provider
                    && agent
                        .model
                        .as_ref()
                        .is_none_or(|model| provider.models.contains_key(model))
                    && agent
                        .mode
                        .as_ref()
                        .is_none_or(|mode| provider.modes.contains(mode))
                    && agent.thinking_option_id.as_ref().is_none_or(|thinking| {
                        agent
                            .model
                            .as_ref()
                            .or(provider.default_model.as_ref())
                            .and_then(|model| provider.models.get(model))
                            .is_some_and(|options| options.contains(thinking))
                    })
                    && agent
                        .options
                        .iter()
                        .all(|(key, value)| provider.supports_option(agent, key, value))
            }))
    }

    pub(crate) fn publish_launch_catalog(
        &self,
        worker: &str,
        auth: &str,
        catalogs: Vec<WorkspaceCatalog>,
        now: i64,
    ) -> Result<()> {
        let conn = self.lock()?;
        let (_, spaces) = worker_grant(&conn, worker, auth)?;
        let grant_revision: i64 = conn.query_row(
            "SELECT COALESCE(g.revision,0) FROM workers w LEFT JOIN worker_grant_revisions g ON g.worker=w.id WHERE w.id=?1",
            params![worker], |row| row.get(0),
        )?;
        let granted: BTreeSet<String> = serde_json::from_str(&spaces)?;
        let mut workspaces = BTreeSet::new();
        if catalogs.len() > 100
            || catalogs.iter().any(|catalog| {
                !workspaces.insert(&catalog.workspace)
                    || !granted.contains(&catalog.workspace)
                    || catalog.cwd.as_ref().is_some_and(|cwd| {
                        !cwd.starts_with('/') || !crate::project_grants::valid_cwd(cwd)
                    })
                    || catalog.providers.len() > 32
                    || {
                        let mut providers = BTreeSet::new();
                        catalog.providers.iter().any(|provider| {
                            !providers.insert(&provider.id)
                                || !model::valid_slug(&provider.id)
                                || provider.modes.len() > 64
                                || !provider.modes.iter().all(|value| choice(value))
                                || provider.models.len() > 128
                                || provider.models.iter().any(|(model, thinking)| {
                                    !choice(model)
                                        || thinking.len() > 32
                                        || !thinking.iter().all(|value| choice(value))
                                })
                                || provider
                                    .default_model
                                    .as_ref()
                                    .is_some_and(|model| !provider.models.contains_key(model))
                                || provider.approval_options.len() > 16
                                || provider.approval_options.iter().any(|set| {
                                    !pilsner_domain::native_approval::select(set).is_ok_and(
                                        |entry| {
                                            entry.is_some_and(|(_, validated)| &validated == set)
                                        },
                                    )
                                })
                                || provider.native_options.iter().any(|(model, options)| {
                                    !provider.models.contains_key(model)
                                        || options.service_tier.len() > 32
                                        || !options.service_tier.iter().all(|tier| {
                                            !tier.is_empty()
                                                && tier.len() <= 128
                                                && tier.bytes().all(|b| {
                                                    b.is_ascii_alphanumeric() || b"-_".contains(&b)
                                                })
                                        })
                                })
                        })
                    }
            })
        {
            return Err(Fault::Invalid("Invalid or ungranted launch catalog".into()));
        }
        let mut current = self.launch_catalogs.lock().map_err(|_| Fault::Internal)?;
        current.retain(|_, report| report.until > now);
        if current.len() >= MAX_WORKERS && !current.contains_key(worker) {
            return Err(Fault::RateLimit);
        }
        current.insert(
            worker.to_owned(),
            Reported {
                until: now.saturating_add(TTL_MS),
                spaces,
                grant_revision,
                catalogs,
            },
        );
        Ok(())
    }

    pub(crate) fn with_launch_choices<T>(
        &self,
        conn: &Connection,
        org: &str,
        workspace: &str,
        now: i64,
        read: impl FnOnce(Vec<&WorkspaceCatalog>) -> T,
    ) -> Result<T> {
        let workers: Vec<(String, String, i64)> = conn.query(
            "SELECT w.id,w.workspaces,COALESCE(g.revision,0) FROM workers w
             LEFT JOIN worker_grant_revisions g ON g.worker=w.id WHERE w.org=?1 AND w.revoked_ms IS NULL",
            params![org],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let current = self.launch_catalogs.lock().map_err(|_| Fault::Internal)?;
        let catalogs = workers
            .iter()
            .filter_map(|(id, grant, revision)| {
                current.get(id).filter(|report| {
                    report.until > now
                        && report.spaces == *grant
                        && report.grant_revision == *revision
                })
            })
            .filter_map(|report| {
                report
                    .catalogs
                    .iter()
                    .find(|catalog| catalog.workspace == workspace)
            })
            .collect();
        Ok(read(catalogs))
    }

    pub(super) fn validate_launch_catalog(
        &self,
        conn: &Connection,
        org: &str,
        trigger: &Trigger,
        now: i64,
    ) -> Result<Option<Validation>> {
        if trigger.run.fixed_schedule() {
            return Ok(None);
        }
        if let model::Target::Directory {
            daemon,
            cwd,
            worktree,
            ..
        } = &trigger.run.target
        {
            let Some(binding) = self.directory_binding(conn, org, daemon, cwd, now)? else {
                return Ok(Some(Validation {
                    field: "target.cwd",
                    message: "No fresh, unique directory grant for this daemon",
                    choice: None,
                }));
            };
            let reports = self.launch_catalogs.lock().map_err(|_| Fault::Internal)?;
            let catalog = reports
                .get(&binding.worker)
                .into_iter()
                .flat_map(|report| &report.catalogs)
                .find(|catalog| {
                    catalog.workspace == binding.workspace && catalog.cwd.as_deref() == Some(cwd)
                });
            if worktree.is_some() && !catalog.is_some_and(|catalog| catalog.worktrees) {
                return Ok(Some(Validation {
                    field: "target.cwd",
                    message: "This worker has not authorized trigger worktrees",
                    choice: None,
                }));
            }
            return Ok(trigger.run.agent.all().find_map(|(choice, agent)| {
                let choices: Vec<_> = catalog.into_iter().collect();
                Self::validate_agent_choices(&choices, choice, agent)
            }));
        }
        let workspace = trigger.run.target.workspace().ok_or(Fault::Internal)?;
        self.with_launch_choices(conn, org, workspace, now, |catalogs| {
            if catalogs.is_empty() {
                return Some(Validation {
                    field: "target",
                    message: "No connected worker reports choices for this workspace",
                    choice: None,
                });
            }
            trigger
                .run
                .agent
                .all()
                .find_map(|(choice, agent)| Self::validate_agent_choices(&catalogs, choice, agent))
        })
    }

    fn validate_agent_choices(
        catalogs: &[&WorkspaceCatalog],
        choice: Option<&str>,
        agent: &Agent,
    ) -> Option<Validation> {
        let invalid = |field, message| {
            Some(Validation {
                field,
                message,
                choice: choice.map(str::to_owned),
            })
        };
        let mut providers = catalogs
            .iter()
            .flat_map(|catalog| &catalog.providers)
            .filter(|provider| provider.id == agent.provider)
            .peekable();
        if providers.peek().is_none() {
            return invalid(
                "provider",
                "Provider is unavailable on the target workspace",
            );
        }
        let mut models = providers
            .filter(|provider| {
                agent
                    .model
                    .as_ref()
                    .is_none_or(|model| provider.models.contains_key(model))
            })
            .peekable();
        if models.peek().is_none() {
            return invalid("model", "Model is unavailable for this provider");
        }
        let mut modes = models
            .filter(|provider| {
                agent
                    .mode
                    .as_ref()
                    .is_none_or(|mode| provider.modes.contains(mode))
            })
            .peekable();
        if modes.peek().is_none() {
            return invalid("mode", "Mode is unavailable for this provider");
        }
        let mut thinking = modes
            .filter(|provider| {
                agent.thinking_option_id.as_ref().is_none_or(|thinking| {
                    agent
                        .model
                        .as_ref()
                        .or(provider.default_model.as_ref())
                        .and_then(|model| provider.models.get(model))
                        .is_some_and(|options| options.contains(thinking))
                })
            })
            .peekable();
        if thinking.peek().is_none() {
            return invalid(
                "thinkingOptionId",
                "Thinking option is unavailable for this model",
            );
        }
        let mut eligible: Vec<_> = thinking.collect();
        for (key, value) in &agent.options {
            eligible.retain(|provider| provider.supports_option(agent, key, value));
            if eligible.is_empty() {
                let field = match key.as_str() {
                    "plan_mode" => "options.plan_mode",
                    "service_tier" => "options.service_tier",
                    _ => "options",
                };
                return invalid(
                    field,
                    "Provider option is unavailable on the selected model or connector",
                );
            }
        }
        None
    }

    pub(crate) fn trigger_launch_validation(
        &self,
        org: &str,
        trigger: &Trigger,
    ) -> Result<Option<Validation>> {
        let db = self.lock()?;
        self.validate_launch_catalog(&db, org, trigger, now_ms())
    }

    pub(crate) fn trigger_launch_selection(&self, org: &str, workspace: &str) -> Result<Value> {
        let db = self.lock()?;
        self.with_launch_choices(
            &db,
            org,
            workspace,
            now_ms(),
            |catalogs| serde_json::json!({"online":!catalogs.is_empty(),"catalogs":catalogs}),
        )
    }

    pub(crate) fn trigger_draft_choices(
        &self,
        org: &str,
        target: &model::Target,
    ) -> Result<(String, Value)> {
        if let model::Target::Directory { daemon, cwd, .. } = target {
            let conn = self.lock()?;
            let Some(binding) = self.directory_binding(&conn, org, daemon, cwd, now_ms())? else {
                return Ok((
                    cwd.clone(),
                    serde_json::json!({"online":false,"catalogs":[]}),
                ));
            };
            let reports = self.launch_catalogs.lock().map_err(|_| Fault::Internal)?;
            let catalogs: Vec<_> = reports
                .get(&binding.worker)
                .into_iter()
                .flat_map(|report| &report.catalogs)
                .filter(|catalog| {
                    catalog.workspace == binding.workspace && catalog.cwd.as_deref() == Some(cwd)
                })
                .collect();
            return Ok((
                binding.workspace,
                serde_json::json!({"online":!catalogs.is_empty(),"catalogs":catalogs}),
            ));
        }
        let workspace = target.workspace().ok_or(Fault::Internal)?;
        Ok((
            workspace.into(),
            self.trigger_launch_selection(org, workspace)?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOOTSTRAP: &str = "synthetic-launch-catalog-bootstrap";
    const YAML: &str = "name: native\non:\n  webhook.received: {}\nrun:\n  target: {workspace: fixture}\n  agent: {provider: codex, model: fixture-model, options: {plan_mode: true, service_tier: priority}}\n  prompt: fixture\n";

    fn scoped_options(store: Store) {
        store.create_org("demo", "demo").unwrap();
        let permitted = store
            .enroll("demo", "permitted", ["fixture".into()].into())
            .unwrap();
        let unpermitted = store
            .enroll("demo", "unpermitted", ["fixture".into()].into())
            .unwrap();
        let report = |tier: &str| {
            serde_json::from_value(serde_json::json!([{"workspace":"fixture","providers":[
                {"id":"codex","models":{"fixture-model":[]},"modes":[],"default_model":"fixture-model",
                 "native_options":{"fixture-model":{"plan_mode":true,"service_tier":[tier]}}}
            ]}])).unwrap()
        };
        store
            .publish_launch_catalog(
                &permitted.id,
                &permitted.token,
                report("priority"),
                now_ms(),
            )
            .unwrap();
        store
            .publish_launch_catalog(
                &unpermitted.id,
                &unpermitted.token,
                report("flex"),
                now_ms(),
            )
            .unwrap();
        let trigger = Trigger::parse("native", YAML).unwrap();
        assert!(
            store
                .trigger_launch_validation("demo", &trigger)
                .unwrap()
                .is_none()
        );
        let invalid = Trigger::parse("native", &YAML.replace("priority", "unavailable")).unwrap();
        assert_eq!(
            store
                .trigger_launch_validation("demo", &invalid)
                .unwrap()
                .unwrap()
                .path(),
            "agent.options.service_tier"
        );
        store.save_trigger("demo", "native", YAML, Some(0)).unwrap();
        let event =
            serde_json::from_value(serde_json::json!({"source":"webhook.received"})).unwrap();
        let receipt = store
            .ingest("demo", Some("native"), "native", event)
            .unwrap();
        assert_eq!(receipt.run_ids.len(), 1);
        assert!(
            store
                .claim(&unpermitted.id, &unpermitted.token, now_ms())
                .unwrap()
                .is_none()
        );
        let job = store
            .claim(&permitted.id, &permitted.token, now_ms())
            .unwrap()
            .unwrap();
        assert_eq!(job.run_id, receipt.run_ids[0]);
        assert_eq!(job.agent.options["plan_mode"], true);
        assert_eq!(job.agent.options["service_tier"], "priority");
    }

    #[test]
    fn sqlite_scoped_trigger_native_options() {
        let dir = tempfile::tempdir().unwrap();
        scoped_options(Store::open(&dir.path().join("catalog.sqlite"), BOOTSTRAP).unwrap());
    }

    #[test]
    #[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
    fn postgres_scoped_trigger_native_options() {
        let dsn = std::env::var("PILSNER_TEST_POSTGRES_URL").unwrap();
        scoped_options(Store::open_postgres(&dsn, BOOTSTRAP).unwrap());
    }

    fn named_directory(store: Store) {
        let yaml = "name: choose\non:\n  manual.run: {}\ninputs:\n  agent: {type: string, required: true, choices: [read, work]}\nrun:\n  target: {daemon: mine, cwd: /fixture/repo}\n  agent:\n    select: ${{ paseo.inputs.agent }}\n    choices:\n      read: {provider: codex, model: alpha}\n      work: {provider: codex, model: beta}\n  prompt: fixture\n";
        for org in ["demo", "other"] {
            store.create_org(org, org).unwrap();
        }
        let enroll = |org, name| store.enroll(org, name, ["fixture".into()].into()).unwrap();
        let mine = enroll("demo", "mine");
        let peer = enroll("demo", "peer");
        let foreign = enroll("other", "mine");
        let publish = |worker: &NewCredential, cwd, models| {
            store
                .publish_launch_catalog(
                    &worker.id,
                    &worker.token,
                    serde_json::from_value(serde_json::json!([{"workspace":"fixture","cwd":cwd,
                    "providers":[{"id":"codex","models":models,"modes":[]}]}]))
                    .unwrap(),
                    now_ms(),
                )
                .unwrap();
        };
        publish(
            &peer,
            "/fixture/repo",
            serde_json::json!({"alpha":[],"beta":[]}),
        );
        publish(
            &foreign,
            "/fixture/repo",
            serde_json::json!({"alpha":[],"beta":[]}),
        );
        publish(&mine, "/fixture/repo", serde_json::json!({"alpha":[]}));
        let trigger = Trigger::parse("choose", yaml).unwrap();
        assert_eq!(
            store
                .trigger_launch_validation("demo", &trigger)
                .unwrap()
                .unwrap()
                .path(),
            "agent.choices.work.model"
        );
        assert!(
            store
                .save_dashboard_trigger("demo", "choose", yaml, Some(0))
                .is_err()
        );
        publish(
            &mine,
            "/fixture/repo",
            serde_json::json!({"alpha":[],"beta":[]}),
        );
        assert!(
            store
                .save_dashboard_trigger(
                    "demo",
                    "choose",
                    &yaml.replace("/fixture/repo", "/fixture/ungranted"),
                    Some(0)
                )
                .is_err()
        );
        assert!(
            Trigger::parse(
                "choose",
                &yaml.replace("[read, work]", "[read, work, unknown]")
            )
            .is_err()
        );
        store
            .save_dashboard_trigger("demo", "choose", yaml, Some(0))
            .unwrap();
        let admit = |input: &str| {
            store
                .ingest(
                    "demo",
                    Some("choose"),
                    input,
                    serde_json::from_value(
                        serde_json::json!({"source":"manual.run","inputs":{"agent": input}}),
                    )
                    .unwrap(),
                )
                .unwrap()
                .run_ids
                .remove(0)
        };
        let good = admit("work");
        let bad = admit("invalid");
        assert_eq!(
            store
                .activity("demo", 10, 0, Some("rejected"))
                .unwrap()
                .runs[0]["run_id"],
            bad
        );
        assert!(
            store
                .claim(&peer.id, &peer.token, now_ms())
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .claim(&foreign.id, &foreign.token, now_ms())
                .unwrap()
                .is_none()
        );
        publish(
            &mine,
            "/fixture/moved",
            serde_json::json!({"alpha":[],"beta":[]}),
        );
        assert!(
            store
                .claim(&mine.id, &mine.token, now_ms())
                .unwrap()
                .is_none()
        );
        publish(
            &mine,
            "/fixture/repo",
            serde_json::json!({"alpha":[],"beta":[]}),
        );
        let job = store
            .claim(&mine.id, &mine.token, now_ms())
            .unwrap()
            .unwrap();
        assert_eq!(job.run_id, good);
        assert_eq!(job.agent.model.as_deref(), Some("beta"));
        assert_eq!(job.workspace, "fixture");
        assert_eq!(job.expected_cwd.as_deref(), Some("/fixture/repo"));
    }

    #[test]
    fn sqlite_named_trigger_directory() {
        let dir = tempfile::tempdir().unwrap();
        named_directory(Store::open(&dir.path().join("named.sqlite"), BOOTSTRAP).unwrap());
    }

    #[test]
    #[ignore = "requires an isolated PostgreSQL database and PILSNER_TEST_POSTGRES_URL"]
    fn postgres_named_trigger_directory() {
        let dsn = std::env::var("PILSNER_TEST_POSTGRES_URL").unwrap();
        named_directory(Store::open_postgres(&dsn, BOOTSTRAP).unwrap());
    }
}
