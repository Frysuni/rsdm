//! Preparation outcomes stay bound to their application invocation.

use serde::{Deserialize, Serialize};

use crate::{SessionError, deadline::Deadline, runtime::{AppRecord, Runtime, blocking}};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Outcome { Clean, Failed, Exited, Forced, Cancelled, Unknown }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Waiting { Window, NewWindow, ChildProcess, ProcessExit }

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Preparation {
    pub(super) transaction_id: Option<String>,
    pub(super) outcome: Outcome,
    pub(super) escalated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) waiting: Option<Waiting>,
    // A pending attempt survives recovery and overlapping stop hooks.
    pub(super) escalation_pending: u32,
}

impl Preparation {
    pub(super) fn uncertain_escalation(&self) -> bool {
        self.escalation_pending > 0
    }
}

pub(super) fn start(app: &mut AppRecord, transaction_id: Option<&str>) {
    let escalated = app.preparation.as_ref().is_some_and(|preparation| preparation.escalated);
    let pending = app.preparation.as_ref().map_or(0, |preparation| preparation.escalation_pending);
    let waiting = app.preparation.as_ref().filter(|preparation| preparation.transaction_id.as_deref() == transaction_id
        && preparation.outcome == Outcome::Unknown).and_then(|preparation| preparation.waiting);
    app.preparation = Some(Preparation { transaction_id: transaction_id.map(str::to_string), outcome: Outcome::Unknown,
        escalated, escalation_pending: pending, waiting });
}

pub(super) async fn begin(runtime: &Runtime, prepared: &AppRecord, transaction_id: Option<&str>, deadline: &Deadline) -> Result<(), SessionError> {
    let runtime = runtime.clone();
    let prepared = prepared.clone();
    let transaction_id = transaction_id.map(str::to_string);
    let deadline = deadline.clone();
    blocking(move || {
        let _lease = runtime.app_lease_until(&prepared.unit, &deadline)?;
        let mut app = runtime.app(&prepared.unit)?;
        if app.invocation_id != prepared.invocation_id { return Err(SessionError::State("application invocation changed before preparation tracking".into())); }
        start(&mut app, transaction_id.as_deref());
        runtime.save_app(&app)
    }).await
}

pub(super) async fn escalating(runtime: &Runtime, prepared: &AppRecord, transaction_id: Option<&str>, deadline: &Deadline) -> Result<(), SessionError> {
    let runtime = runtime.clone();
    let prepared = prepared.clone();
    let transaction_id = transaction_id.map(str::to_string);
    let deadline = deadline.clone();
    blocking(move || {
        let _lease = runtime.app_lease_until(&prepared.unit, &deadline)?;
        let mut app = runtime.app(&prepared.unit)?;
        if app.invocation_id != prepared.invocation_id || app.invocation_id.is_empty() {
            return Err(SessionError::State("application invocation changed before escalation tracking".into()));
        }
        if app.preparation.is_none() { start(&mut app, transaction_id.as_deref()); }
        let preparation = app.preparation.as_mut().expect("preparation initialized");
        if preparation.transaction_id != transaction_id { return Err(SessionError::State("application preparation changed before escalation".into())); }
        let pending = preparation.escalation_pending.checked_add(1)
            .ok_or_else(|| SessionError::State("pending application escalations overflow".into()))?;
        preparation.escalation_pending = pending;
        preparation.outcome = Outcome::Unknown;
        preparation.waiting = None;
        runtime.save_app(&app)
    }).await
}

pub(super) async fn escalation_finished(runtime: &Runtime, prepared: &AppRecord, transaction_id: Option<&str>, sent: bool, deadline: &Deadline) -> Result<(), SessionError> {
    let runtime = runtime.clone();
    let prepared = prepared.clone();
    let transaction_id = transaction_id.map(str::to_string);
    let deadline = deadline.clone();

    blocking(move || {
        let _lease = runtime.app_lease_until(&prepared.unit, &deadline)?;
        let (mut app, archived) = result_record(&runtime, &prepared.unit)?;
        if app.invocation_id != prepared.invocation_id { return Err(SessionError::State("application invocation changed after escalation".into())); }
        let preparation = app.preparation.as_mut().ok_or_else(|| SessionError::State("application preparation is missing after escalation".into()))?;
        if preparation.transaction_id != transaction_id { return Err(SessionError::State("application preparation changed after escalation".into())); }

        let pending = preparation.escalation_pending.checked_sub(1)
            .ok_or_else(|| SessionError::State("application has no pending escalation to confirm".into()))?;
        preparation.escalated |= sent;
        preparation.escalation_pending = pending;

        if archived { runtime.archive_app(&app) } else { runtime.save_app(&app) }
    }).await
}

pub(super) async fn finish(runtime: &Runtime, prepared: &AppRecord, transaction_id: Option<&str>, outcome: Outcome, deadline: &Deadline) -> Result<Outcome, SessionError> {
    let runtime = runtime.clone();
    let prepared = prepared.clone();
    let transaction_id = transaction_id.map(str::to_string);
    let deadline = deadline.clone();
    blocking(move || {
        let _lease = runtime.app_lease_until(&prepared.unit, &deadline)?;
        let (mut app, archived) = result_record(&runtime, &prepared.unit)?;
        if app.invocation_id != prepared.invocation_id { return Ok(Outcome::Unknown); }
        let Some(preparation) = &mut app.preparation else { return Ok(Outcome::Unknown); };
        if preparation.transaction_id != transaction_id { return Ok(Outcome::Unknown); }
        let outcome = match outcome {
            Outcome::Clean | Outcome::Exited if preparation.escalated => Outcome::Forced,
            Outcome::Clean | Outcome::Exited if preparation.uncertain_escalation() || app.invocation_id.is_empty() => Outcome::Unknown,
            other => other,
        };
        preparation.outcome = outcome;
        preparation.waiting = None;
        if archived { runtime.archive_app(&app)?; } else { runtime.save_app(&app)?; }
        Ok(outcome)
    }).await
}

pub(super) async fn wait_for_window_progress(
    runtime: &Runtime, app: &AppRecord, transaction_id: Option<&str>, waiting: Waiting, deadline: &Deadline,
) -> Result<(), SessionError> {
    let runtime = runtime.clone();
    let unit = app.unit.clone();
    let invocation = app.invocation_id.clone();
    let transaction_id = transaction_id.map(str::to_owned);
    let deadline = deadline.clone();
    blocking(move || {
        let _lease = runtime.app_lease_until(&unit, &deadline)?;
        let mut current = runtime.app(&unit)?;
        if current.invocation_id != invocation || !current.quit_started { return Ok(()); }
        let Some(preparation) = &mut current.preparation else { return Ok(()); };
        if preparation.transaction_id == transaction_id && preparation.outcome == Outcome::Unknown
            && preparation.waiting != Some(waiting) && !preparation.escalated && !preparation.uncertain_escalation()
        {
            preparation.waiting = Some(waiting);
            runtime.save_app(&current)?;
        }
        Ok(())
    }).await
}

fn result_record(runtime: &Runtime, unit: &str) -> Result<(AppRecord, bool), SessionError> {
    match runtime.app(unit) {
        Ok(app) => Ok((app, false)),
        Err(SessionError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => Ok((runtime.archived_app(unit)?, true)),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
#[path = "app_result_tests.rs"]
mod tests;
