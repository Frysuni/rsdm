//! Graceful waiting and escalation leave time for infrastructure teardown.

use rsdm_core::domain::TimeoutAction;
use std::{sync::atomic::{AtomicBool, Ordering}, time::Duration};

use super::{AppOutcome, ShutdownControl};
use crate::{
    SessionError, bus::UserManager, deadline::Deadline,
    processes::{app_processes, monotonic_usec, signal_app_tracked}, runtime::{AppRecord, Runtime},
};

pub(super) async fn observe_result(manager: &UserManager, app: &AppRecord, outcome: AppOutcome) -> AppOutcome {
    if outcome != AppOutcome::Clean { return outcome; }
    match manager.request(async {
        crate::session_exit::application(&manager.connection(), &app.unit, &app.invocation_id).await
    }).await {
        Ok(AppOutcome::Clean) if app.migrated_scope.is_some() => AppOutcome::Exited,
        Ok(outcome) => outcome,
        Err(error) => {
            tracing::debug!(unit = app.unit, %error, "application exit status unavailable");
            AppOutcome::Exited
        }
    }
}

pub(super) async fn await_exit(
    manager: &UserManager, runtime: &Runtime, app: &AppRecord, control: &ShutdownControl,
) -> Result<AppOutcome, SessionError> {
    let deadline = app.deadline_usec.expect("prepared deadline");
    if let Some(outcome) = wait_until(manager, app, deadline, control).await? { return Ok(outcome); }
    if app.policy.on_timeout == TimeoutAction::Cancel && !control.noncancelable.load(Ordering::SeqCst) {
        control.cancelled.store(true, Ordering::SeqCst);
        return Ok(AppOutcome::Cancelled);
    }
    force_exit(manager, runtime, app, control, &manager.deadline).await
}

pub(super) async fn force_exit(
    manager: &UserManager, runtime: &Runtime, app: &AppRecord, control: &ShutdownControl, grace: &Deadline,
) -> Result<AppOutcome, SessionError> {
    if control.cancelled() { return Ok(AppOutcome::Cancelled); }
    let mut force_manager = manager.clone();
    force_manager.deadline = control.hard_deadline.reserving(Duration::from_secs(1))?;
    if app_processes(&force_manager, app).await?.is_empty() { return Ok(AppOutcome::Clean); }
    if app.adopted() {
        return Ok(if control.noncancelable.load(Ordering::SeqCst) { AppOutcome::Unknown } else {
            control.cancelled.store(true, Ordering::SeqCst);
            AppOutcome::Cancelled
        });
    }

    let mut escalated = escalate(&force_manager, runtime, app, control, libc::SIGTERM).await?;
    let mut grace_manager = force_manager.clone();
    grace_manager.deadline = grace.clone();
    if let Some(outcome) = wait_until(&grace_manager, app, monotonic_usec()?.saturating_add(5_000_000), control).await? {
        return Ok(if outcome == AppOutcome::Clean && escalated { AppOutcome::Forced } else { outcome });
    }
    if control.cancelled() { return Ok(AppOutcome::Cancelled); }
    escalated |= escalate(&force_manager, runtime, app, control, libc::SIGKILL).await?;
    match wait_until(&force_manager, app, monotonic_usec()?.saturating_add(5_000_000), control).await? {
        Some(AppOutcome::Clean) if escalated => Ok(AppOutcome::Forced),
        Some(outcome) => Ok(outcome),
        None => Err(SessionError::State(format!("{} still has processes after SIGKILL", app.unit))),
    }
}

async fn escalate(manager: &UserManager, runtime: &Runtime, app: &AppRecord, control: &ShutdownControl, signal: i32) -> Result<bool, SessionError> {
    if control.cancelled() { return Ok(false); }
    let transaction = control.transaction_id.as_deref();
    crate::app_result::escalating(runtime, app, transaction, &manager.deadline).await?;

    let confirmed = AtomicBool::new(false);
    let dispatched = signal_app_tracked(manager, app, signal, control, &confirmed).await;
    let sent = confirmed.load(Ordering::Relaxed);

    crate::app_result::escalation_finished(runtime, app, transaction, sent, &manager.deadline).await?;
    dispatched?;
    Ok(sent)
}

async fn wait_until(
    manager: &UserManager, app: &AppRecord, deadline: u64, control: &ShutdownControl,
) -> Result<Option<AppOutcome>, SessionError> {
    let mut poll_delay = Duration::from_millis(20);
    loop {
        if control.cancelled() { return Ok(Some(AppOutcome::Cancelled)); }
        let effective = match manager.deadline.get() {
            0 => deadline,
            hard => deadline.min(hard),
        };
        let remaining = effective.saturating_sub(monotonic_usec()?);
        if remaining == 0 && manager.deadline.remaining(Duration::MAX).is_err() { return Ok(None); }
        match app_processes(manager, app).await {
            Ok(processes) if processes.is_empty() => return Ok(Some(AppOutcome::Clean)),
            Ok(_) => {}
            Err(_) if manager.deadline.remaining(Duration::MAX).is_err() => return Ok(None),
            Err(error) => return Err(error),
        }
        if remaining == 0 { return Ok(None); }
        let sleep = Duration::from_micros(deadline.saturating_sub(monotonic_usec()?)).min(poll_delay);
        if let Ok(sleep) = manager.deadline.remaining(sleep) { tokio::time::sleep(sleep).await; }
        poll_delay = poll_delay.saturating_mul(2).min(Duration::from_millis(250));
    }
}
