//! Include verifiable graphical user services in cooperative preparation.

use std::time::Duration;

use zbus::{OwnedObjectPath, Proxy};

use crate::{SessionError, app_origin::OriginalProcess, app_record::adopted_unit, app_stop::ShutdownControl,
    bus::UserManager, processes::ProcessHandle, runtime::{self, AppRecord, Runtime, SessionRecord}};

const SERVICE: &str = "org.freedesktop.systemd1.Service";

pub(super) async fn discover(manager: &UserManager, runtime: &Runtime, apps: &mut Vec<AppRecord>, control: &ShutdownControl) -> Result<(), SessionError> {
    let records = runtime.clone();
    let record = runtime::blocking(move || records.session()).await?;
    if record.disabled || record.compositor_unit.is_none() || control.cancelled() { return Ok(()); }
    let candidates = tokio::time::timeout(Duration::from_secs(2), candidates(manager, &record, control)).await;
    let Ok(candidates) = candidates else { return Ok(()); };
    for app in candidates {
        if control.cancelled() { break; }
        if let Some(index) = apps.iter().position(|registered| registered.unit == app.unit) {
            if apps[index].invocation_id == app.invocation_id { continue; }
            if let Err(error) = crate::apps::finish(manager, runtime, &apps[index]).await {
                tracing::debug!(unit = app.unit, %error, "could not retire an earlier independent application invocation");
                continue;
            }
            apps.remove(index);
        }
        if let Err(error) = manager.retain(&app.unit, &app.invocation_id).await {
            tracing::debug!(unit = app.unit, %error, "could not hold adopted application");
            let _ = manager.unref(&app.unit).await;
            continue;
        }
        if let Err(error) = save(manager, runtime, &record, &app).await {
            let _ = manager.unref(&app.unit).await;
            return Err(error);
        }
        apps.push(app);
    }
    Ok(())
}

async fn candidates(manager: &UserManager, record: &SessionRecord, control: &ShutdownControl) -> Vec<AppRecord> {
    if !single_login(record).await.unwrap_or(false) { return Vec::new(); }
    let mut apps = Vec::new();
    for pid in crate::window_close::graphical_pids(manager, record).await {
        if control.cancelled() { break; }
        let Ok(Some(app)) = candidate(manager, pid).await else { continue; };
        if crate::app_dbus_quit::available(manager, &app, control).await { apps.push(app); }
    }
    apps
}

async fn candidate(manager: &UserManager, pid: u32) -> Result<Option<AppRecord>, SessionError> {
    let Some(handle) = ProcessHandle::open(pid)? else { return Ok(None); };
    let unit = manager.unit_for_pid(pid).await?;
    if !adopted_unit(&unit) { return Ok(None); }
    let invocation_id = manager.invocation_id(&unit).await?;
    if !crate::app_ownership::valid_invocation(&invocation_id)
        || manager.unit_property::<u32>(&unit, SERVICE, "MainPID").await? != pid
        || manager.unit_property::<String>(&unit, SERVICE, "Restart").await? != "no" || !handle.alive()?
    { return Ok(None); }
    let Some(pidfd_id) = handle.id()? else { return Ok(None); };
    Ok(Some(AppRecord { unit, invocation_id, original_process: Some(OriginalProcess { pid, pidfd_id }),
        migrated_scope: None, lifetime_process: None, policy: Default::default(), deadline_usec: None,
        quit_started: false, dispatch: None, window_close_sent: false, preparation: None }))
}

async fn save(manager: &UserManager, runtime: &Runtime, record: &SessionRecord, app: &AppRecord) -> Result<(), SessionError> {
    manager.actions.check_generation_async().await?;
    let deadline = manager.deadline.clone();
    let runtime = runtime.clone();
    let app = app.clone();
    let transaction = record.pending_transaction_id().map(str::to_owned);
    runtime::blocking(move || {
        let _lease = runtime.app_lease_until(&app.unit, &deadline)?;
        let current = runtime.session()?;
        if current.disabled || current.pending_transaction_id() != transaction.as_deref() {
            return Err(SessionError::State("shutdown changed before application adoption".into()));
        }
        runtime.save_app(&app)
    }).await
}

pub(super) async fn single_login(record: &SessionRecord) -> zbus::Result<bool> {
    let connection = zbus::connection::Builder::system().method_timeout(Duration::from_millis(500)).build().await?;
    let manager = Proxy::new(&connection, "org.freedesktop.login1", "/org/freedesktop/login1", "org.freedesktop.login1.Manager").await?;
    let path: OwnedObjectPath = manager.call("GetUser", &(record.identity.uid,)).await?;
    let user = Proxy::new(&connection, "org.freedesktop.login1", path, "org.freedesktop.login1.User").await?;
    let sessions: Vec<(String, OwnedObjectPath)> = user.get_property("Sessions").await?;
    let mut classes = Vec::new();
    for (id, path) in sessions {
        let session = Proxy::new(&connection, "org.freedesktop.login1", path, "org.freedesktop.login1.Session").await?;
        classes.push((id, session.get_property::<String>("Class").await?));
    }
    Ok(sole_login(&classes, &record.identity.login_session_id))
}

fn sole_login(sessions: &[(String, String)], expected: &str) -> bool {
    let mut logins = sessions.iter().filter(|(_, class)| !matches!(class.as_str(),
        "manager" | "manager-early" | "background" | "background-light"));
    logins.next().is_some_and(|(id, _)| id == expected) && logins.next().is_none()
}

#[cfg(test)]
#[path = "app_adoption_tests.rs"]
mod tests;
