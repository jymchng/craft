//! Loading everything recorded about one execution: the shared input of
//! manifest capture, comparison, timelines and the replay plan.

use std::collections::BTreeSet;

use craft_domain::entities::{Execution, Item, ItemPayload, ProviderInvocation, ToolExecution};
use craft_domain::ids::{ExecutionId, ToolExecutionId, TurnId};

use crate::ports::{MAX_PAGE_LIMIT, PageRequest};
use crate::services::context::ServiceContext;
use crate::services::error::ServiceResult;

/// Upper bound on records loaded per execution (protects the debugger from
/// pathological executions; the timeline pages through events instead).
pub(crate) const MAX_RECORDS: usize = 10_000;

/// Everything durable about one execution.
#[derive(Debug, Clone)]
pub struct ExecutionRecord {
    /// The execution.
    pub execution: Execution,
    /// Turns of the execution in order (normally exactly its trigger turn).
    pub turn_ids: Vec<TurnId>,
    /// Items of those turns in ordinal order.
    pub items: Vec<Item>,
    /// Provider invocation attempts in start order.
    pub invocations: Vec<ProviderInvocation>,
    /// Tool invocations in request order.
    pub tools: Vec<ToolExecution>,
    /// Whether a bound was hit and the record is partial.
    pub truncated: bool,
}

impl ExecutionRecord {
    /// The tool invocation with `id`, if recorded.
    #[must_use]
    pub fn tool(&self, id: &ToolExecutionId) -> Option<&ToolExecution> {
        self.tools.iter().find(|t| t.id == *id)
    }

    /// The recorded tool result item of a tool invocation.
    #[must_use]
    pub fn tool_result(&self, id: &ToolExecutionId) -> Option<&Item> {
        self.items.iter().find(|i| {
            matches!(&i.payload, ItemPayload::ToolResult(r) if r.tool_execution_id == *id)
        })
    }

    /// Text of the user message(s) that started the trigger turn.
    #[must_use]
    pub fn user_input(&self) -> Option<String> {
        let texts: Vec<&str> = self
            .items
            .iter()
            .filter_map(|i| match &i.payload {
                ItemPayload::UserMessage(m) => Some(m.text.as_str()),
                _ => None,
            })
            .collect();
        (!texts.is_empty()).then(|| texts.join("\n\n"))
    }

    /// The last assistant text of the execution (its final output).
    #[must_use]
    pub fn final_text(&self) -> Option<String> {
        self.items.iter().rev().find_map(|i| match &i.payload {
            ItemPayload::AssistantMessage(m) => Some(m.content.text().to_owned()),
            _ => None,
        })
    }
}

/// Load the record of `id`.
pub(crate) async fn load_execution(
    ctx: &ServiceContext,
    id: &ExecutionId,
) -> ServiceResult<ExecutionRecord> {
    let execution = ctx.ports.executions.get(id).await?.value;
    let mut truncated = false;

    let mut invocations = Vec::new();
    let mut page = PageRequest::first(MAX_PAGE_LIMIT);
    loop {
        let p = ctx
            .ports
            .provider_invocations
            .list_by_execution(id, &page)
            .await?;
        invocations.extend(p.items);
        match p.next_cursor {
            Some(c) if invocations.len() < MAX_RECORDS => {
                page = PageRequest::after(c, MAX_PAGE_LIMIT);
            }
            Some(_) => {
                truncated = true;
                break;
            }
            None => break,
        }
    }
    let mut tools = Vec::new();
    let mut page = PageRequest::first(MAX_PAGE_LIMIT);
    loop {
        let p = ctx
            .ports
            .tool_executions
            .list_by_execution(id, &page)
            .await?;
        tools.extend(p.items);
        match p.next_cursor {
            Some(c) if tools.len() < MAX_RECORDS => page = PageRequest::after(c, MAX_PAGE_LIMIT),
            Some(_) => {
                truncated = true;
                break;
            }
            None => break,
        }
    }

    // Turns: the trigger turn first, then any other turn the records name.
    let mut turn_ids: Vec<TurnId> = execution.trigger_turn_id.into_iter().collect();
    let mut seen: BTreeSet<TurnId> = turn_ids.iter().copied().collect();
    for t in invocations
        .iter()
        .filter_map(|i| i.turn_id)
        .chain(tools.iter().map(|t| t.turn_id))
    {
        if seen.insert(t) {
            turn_ids.push(t);
        }
    }
    let mut items = Vec::new();
    for t in &turn_ids {
        items.extend(ctx.ports.items.list_by_turn(t).await?);
    }
    items.sort_by_key(|i| i.ordinal);
    if items.len() > MAX_RECORDS {
        items.truncate(MAX_RECORDS);
        truncated = true;
    }
    Ok(ExecutionRecord {
        execution,
        turn_ids,
        items,
        invocations,
        tools,
        truncated,
    })
}
