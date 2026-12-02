use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use craft_application::ports::{
    ToolCallRequest, ToolDisposition, ToolHost, ToolHostError, ToolInvocationContext, ToolOutcome,
    ToolOutcomeStatus, ToolScope, ToolSpec,
};
use craft_domain::entities::SideEffectClass;
use craft_domain::ids::{ApprovalId, ToolExecutionId};
use craft_domain::names::ToolId;
use serde_json::{Value, json};

/// How a scripted tool behaves.
#[derive(Debug, Clone)]
pub enum Behavior {
    /// Succeed with this text.
    Text(String),
    /// Report an error result.
    Error(String),
    /// Park on an approval; after `approve` run and return this text.
    Approval(String),
    /// Run until the cancellation token fires, then report `Cancelled`.
    WaitForCancel,
    /// Never return and ignore cancellation.
    Hang,
    /// Sleep (virtual time friendly) then return text.
    Slow(Duration, String),
    /// Take the store's single writer (see [`ScriptedToolHost::writer`]),
    /// keep it while sleeping, then return text: a call suspended inside a
    /// store transaction.
    HoldsWriter(Duration, String),
}

pub fn tool_spec(name: &str) -> ToolSpec {
    ToolSpec {
        id: ToolId::new(format!("test.{name}")).unwrap(),
        name: name.to_owned(),
        description: format!("test tool {name}"),
        input_schema: json!({"type": "object"}),
        version: "1".to_owned(),
    }
}

#[derive(Debug, Clone)]
enum Rec {
    Awaiting(ApprovalId),
    Running,
    Completed(ToolOutcome),
}

#[derive(Debug, Clone)]
struct Record {
    tool: String,
    rec: Rec,
}

#[derive(Debug)]
struct Def {
    spec: ToolSpec,
    behavior: Behavior,
    class: SideEffectClass,
}

#[derive(Default)]
struct State {
    records: BTreeMap<ToolExecutionId, Record>,
    approved: BTreeSet<ToolExecutionId>,
    runs: BTreeMap<String, usize>,
    begins: Vec<(String, Value)>,
    resumes: Vec<ToolExecutionId>,
}

type RunHook = Box<dyn Fn(&str) + Send + Sync>;

/// A `ToolHost` fake with the documented semantics.
#[derive(Default)]
pub struct ScriptedToolHost {
    defs: Mutex<BTreeMap<String, Def>>,
    state: Mutex<State>,
    hook: Mutex<Option<RunHook>>,
    fail_with: Mutex<Option<ToolHostError>>,
    /// Models a store with one writer connection (the SQLite store): the
    /// test gateway takes it for every write, [`Behavior::HoldsWriter`]
    /// holds it across a suspension point.
    pub writer: Arc<tokio::sync::Mutex<()>>,
}

impl std::fmt::Debug for ScriptedToolHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptedToolHost").finish_non_exhaustive()
    }
}

impl ScriptedToolHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_tool(self, name: &str, behavior: Behavior, class: SideEffectClass) -> Self {
        self.defs.lock().unwrap().insert(
            name.to_owned(),
            Def {
                spec: tool_spec(name),
                behavior,
                class,
            },
        );
        self
    }

    /// Called at the start of every tool body with the tool name.
    pub fn on_run(&self, f: impl Fn(&str) + Send + Sync + 'static) {
        *self.hook.lock().unwrap() = Some(Box::new(f));
    }

    pub fn fail_next_with(&self, e: ToolHostError) {
        *self.fail_with.lock().unwrap() = Some(e);
    }

    /// How many times a tool body ran.
    pub fn runs(&self, tool: &str) -> usize {
        self.state
            .lock()
            .unwrap()
            .runs
            .get(tool)
            .copied()
            .unwrap_or(0)
    }

    pub fn total_runs(&self) -> usize {
        self.state.lock().unwrap().runs.values().sum()
    }

    /// `(tool name, arguments)` of every `begin` call, in order.
    pub fn begins(&self) -> Vec<(String, Value)> {
        self.state.lock().unwrap().begins.clone()
    }

    pub fn resumes(&self) -> Vec<ToolExecutionId> {
        self.state.lock().unwrap().resumes.clone()
    }

    pub fn approve(&self, id: ToolExecutionId) {
        self.state.lock().unwrap().approved.insert(id);
    }

    /// Approve whatever is waiting.
    pub fn approve_all_waiting(&self) {
        let mut st = self.state.lock().unwrap();
        let waiting: Vec<_> = st
            .records
            .iter()
            .filter(|(_, r)| matches!(r.rec, Rec::Awaiting(_)))
            .map(|(id, _)| *id)
            .collect();
        st.approved.extend(waiting);
    }

    pub fn waiting(&self) -> Vec<ToolExecutionId> {
        self.state
            .lock()
            .unwrap()
            .records
            .iter()
            .filter(|(_, r)| matches!(r.rec, Rec::Awaiting(_)))
            .map(|(id, _)| *id)
            .collect()
    }

    /// A call that was `Running` when the "previous process" died.
    pub fn seed_running(&self, id: ToolExecutionId, tool: &str) {
        self.state.lock().unwrap().records.insert(
            id,
            Record {
                tool: tool.to_owned(),
                rec: Rec::Running,
            },
        );
    }

    /// A call that completed but whose result was never delivered.
    pub fn seed_completed(&self, id: ToolExecutionId, tool: &str, text: &str) {
        let mut st = self.state.lock().unwrap();
        *st.runs.entry(tool.to_owned()).or_default() += 1;
        st.records.insert(
            id,
            Record {
                tool: tool.to_owned(),
                rec: Rec::Completed(ToolOutcome::text(ToolOutcomeStatus::Succeeded, text)),
            },
        );
    }

    fn set(&self, id: ToolExecutionId, tool: &str, rec: Rec) {
        self.state.lock().unwrap().records.insert(
            id,
            Record {
                tool: tool.to_owned(),
                rec,
            },
        );
    }

    fn def(&self, tool: &str) -> Option<(Behavior, SideEffectClass)> {
        self.defs
            .lock()
            .unwrap()
            .get(tool)
            .map(|d| (d.behavior.clone(), d.class))
    }

    async fn run_body(
        &self,
        id: ToolExecutionId,
        tool: &str,
        ctx: &ToolInvocationContext,
    ) -> ToolOutcome {
        let (behavior, _) = self.def(tool).expect("tool defined");
        self.set(id, tool, Rec::Running);
        *self
            .state
            .lock()
            .unwrap()
            .runs
            .entry(tool.to_owned())
            .or_default() += 1;
        if let Some(h) = self.hook.lock().unwrap().as_ref() {
            h(tool);
        }
        let outcome = match behavior {
            Behavior::Text(t) | Behavior::Approval(t) => {
                ToolOutcome::text(ToolOutcomeStatus::Succeeded, t)
            }
            Behavior::Error(t) => ToolOutcome::text(ToolOutcomeStatus::Failed, t),
            Behavior::WaitForCancel => {
                ctx.cancel.cancelled().await;
                ToolOutcome::text(ToolOutcomeStatus::Cancelled, "cancelled")
            }
            Behavior::Hang => {
                futures::future::pending::<()>().await;
                unreachable!()
            }
            Behavior::Slow(d, t) => {
                tokio::time::sleep(d).await;
                ToolOutcome::text(ToolOutcomeStatus::Succeeded, t)
            }
            Behavior::HoldsWriter(d, t) => {
                let writer = Arc::clone(&self.writer);
                let _held = writer.lock().await;
                tokio::time::sleep(d).await;
                ToolOutcome::text(ToolOutcomeStatus::Succeeded, t)
            }
        };
        self.set(id, tool, Rec::Completed(outcome.clone()));
        outcome
    }
}

#[async_trait]
impl ToolHost for ScriptedToolHost {
    fn definitions(&self, scope: &ToolScope) -> Vec<ToolSpec> {
        self.defs
            .lock()
            .unwrap()
            .values()
            .map(|d| d.spec.clone())
            .filter(|s| scope.allowed.as_ref().is_none_or(|a| a.contains(&s.id)))
            .collect()
    }

    async fn begin(
        &self,
        call: ToolCallRequest,
        ctx: ToolInvocationContext,
    ) -> Result<ToolDisposition, ToolHostError> {
        if let Some(e) = self.fail_with.lock().unwrap().take() {
            return Err(e);
        }
        self.state
            .lock()
            .unwrap()
            .begins
            .push((call.tool_name.clone(), call.arguments.clone()));
        let id = call.tool_execution_id.unwrap_or_else(ToolExecutionId::new);
        if self.state.lock().unwrap().records.contains_key(&id) {
            return self.resume(id, ctx).await;
        }
        let Some((behavior, _)) = self.def(&call.tool_name) else {
            return Ok(ToolDisposition::Rejected(
                ToolOutcome::text(
                    ToolOutcomeStatus::Failed,
                    format!("unknown tool {}", call.tool_name),
                )
                .with_code("tool.unknown"),
            ));
        };
        if matches!(behavior, Behavior::Approval(_)) {
            let approval = ApprovalId::new();
            self.set(id, &call.tool_name, Rec::Awaiting(approval));
            return Ok(ToolDisposition::AwaitingApproval {
                tool_execution_id: id,
                approval_id: approval,
            });
        }
        let outcome = self.run_body(id, &call.tool_name, &ctx).await;
        Ok(ToolDisposition::Completed(outcome))
    }

    async fn resume(
        &self,
        id: ToolExecutionId,
        ctx: ToolInvocationContext,
    ) -> Result<ToolDisposition, ToolHostError> {
        if let Some(e) = self.fail_with.lock().unwrap().take() {
            return Err(e);
        }
        self.state.lock().unwrap().resumes.push(id);
        let rec = self.state.lock().unwrap().records.get(&id).cloned();
        let Some(rec) = rec else {
            return Err(ToolHostError::NotFound(id));
        };
        match rec.rec {
            Rec::Completed(o) => Ok(ToolDisposition::Completed(o)),
            Rec::Awaiting(a) => {
                if self.state.lock().unwrap().approved.contains(&id) {
                    let o = self.run_body(id, &rec.tool, &ctx).await;
                    Ok(ToolDisposition::Completed(o))
                } else {
                    Ok(ToolDisposition::AwaitingApproval {
                        tool_execution_id: id,
                        approval_id: a,
                    })
                }
            }
            Rec::Running => {
                let class = self
                    .def(&rec.tool)
                    .map_or(SideEffectClass::Unknown, |d| d.1);
                if class.may_have_external_effects() {
                    Ok(ToolDisposition::NeedsIntervention {
                        tool_execution_id: id,
                        reason: format!("{} was running when the runtime stopped", rec.tool),
                    })
                } else {
                    let o = self.run_body(id, &rec.tool, &ctx).await;
                    Ok(ToolDisposition::Completed(o))
                }
            }
        }
    }
}
