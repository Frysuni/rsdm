//! Discover a running application's declared quit action on the session bus.

use std::{collections::HashMap, sync::atomic::{AtomicBool, Ordering}, time::Duration};

use zbus::{Connection, OwnedObjectPath, OwnedVariant, Proxy, Signature, Variant,
    fdo::DBusProxy, names::{BusName, OwnedBusName, OwnedUniqueName}, proxy::MethodFlags};

use crate::{SessionError, app_dispatch::{self, Method, State}, app_stop::ShutdownControl,
    bus::UserManager, control_caller::Caller, runtime::{AppRecord, Runtime}};

pub(super) struct Snapshot {
    connection: Connection,
    names: HashMap<u32, Vec<Candidate>>,
}

struct Candidate {
    name: OwnedBusName,
    owner: OwnedUniqueName,
    path: OwnedObjectPath,
}

struct Target<'a> {
    candidate: &'a Candidate,
    caller: Caller,
}

pub(super) async fn request(manager: &UserManager, runtime: &Runtime, app: &AppRecord, control: &ShutdownControl) -> Result<bool, SessionError> {
    let snapshot = control.quit_bus.get_or_init(|| discover(manager)).await;
    let Some(snapshot) = snapshot else { return Ok(false); };
    let Some(target) = target(manager, snapshot, app).await else { return Ok(false); };
    if control.cancelled() { return Ok(true); }
    let adopted = if app.adopted() {
        let records = runtime.clone();
        Some(crate::runtime::blocking(move || records.session()).await?)
    } else { None };

    let transaction = control.transaction_id.as_deref();
    if !app_dispatch::claim(runtime, app, transaction, Method::DbusQuit, &manager.deadline).await? { return Ok(true); }
    let submitted = AtomicBool::new(false);
    let result = manager.request(async {
        if let Some(record) = &adopted
            && !crate::app_adoption::single_login(record).await?
        {
            return Ok(false);
        }
        dispatch(manager, snapshot, &target, app, control, &submitted).await
    }).await;
    let state = dispatch_state(result, submitted.load(Ordering::Relaxed), &app.unit);
    app_dispatch::finish(runtime, app, transaction, Method::DbusQuit, state, &manager.deadline).await?;
    Ok(state != State::NotSent)
}

pub(super) async fn available(manager: &UserManager, app: &AppRecord, control: &ShutdownControl) -> bool {
    let Some(snapshot) = control.quit_bus.get_or_init(|| discover(manager)).await else { return false; };
    target(manager, snapshot, app).await.is_some()
}

fn dispatch_state(result: zbus::Result<bool>, submitted: bool, unit: &str) -> State {
    match result {
        Ok(true) => State::Sent,
        Err(error) if submitted => {
            tracing::warn!(unit, %error, "D-Bus quit delivery is unconfirmed; observing the application");
            State::Intent
        }
        Ok(false) | Err(_) => State::NotSent,
    }
}

async fn discover(manager: &UserManager) -> Option<Snapshot> {
    let connection = manager.connection();
    if !connection.is_bus() { return None; }
    let result = tokio::time::timeout(Duration::from_millis(750), manager.request(list_candidates(&connection))).await;
    match result {
        Ok(Ok(names)) => Some(Snapshot { connection, names }),
        _ => None,
    }
}

async fn list_candidates(connection: &Connection) -> zbus::Result<HashMap<u32, Vec<Candidate>>> {
    let dbus = DBusProxy::new(connection).await?;
    let mut names = dbus.list_names().await?;
    names.sort_unstable_by(|left, right| left.as_str().cmp(right.as_str()));
    let mut candidates = HashMap::<u32, Vec<Candidate>>::new();
    for name in names {
        let Some(path) = action_path(name.inner()) else { continue; };
        let Ok(owner) = dbus.get_name_owner(name.inner().clone()).await else { continue; };
        let Ok(pid) = dbus.get_connection_unix_process_id(BusName::Unique(owner.inner().clone())).await else { continue; };
        candidates.entry(pid).or_default().push(Candidate { name, owner, path });
    }
    Ok(candidates)
}

fn action_path(name: &BusName<'_>) -> Option<OwnedObjectPath> {
    let BusName::WellKnown(name) = name else { return None; };
    OwnedObjectPath::try_from(format!("/{}", name.as_str().replace('.', "/").replace('-', "_"))).ok()
}

async fn target<'a>(manager: &UserManager, snapshot: &'a Snapshot, app: &AppRecord) -> Option<Target<'a>> {
    let pid = match &app.original_process {
        Some(process) => process.pid,
        None => manager.unit_property::<u32>(&app.unit, "org.freedesktop.systemd1.Service", "MainPID").await.ok()?,
    };
    let candidates = snapshot.names.get(&pid)?;
    let result = tokio::time::timeout(Duration::from_millis(500), manager.request(find_target(snapshot, candidates, app, pid))).await;
    result.ok()?.ok()?
}

async fn find_target<'a>(snapshot: &Snapshot, candidates: &'a [Candidate], app: &AppRecord, pid: u32) -> zbus::Result<Option<Target<'a>>> {
    let connection = &snapshot.connection;
    let dbus = DBusProxy::new(connection).await?;
    let systemd = systemd_proxy(connection).await?;
    for candidate in candidates {
        let Ok(credentials) = dbus.get_connection_credentials(BusName::Unique(candidate.owner.inner().clone())).await else { continue; };
        if credentials.process_fd().is_none() || credentials.process_id() != Some(pid) { continue; }
        // SAFETY: the session bus can also carry names from outside this session.
        let Ok(caller) = Caller::from_credentials(&credentials, unsafe { libc::geteuid() }) else { continue; };
        if !crate::app_ownership::current(&systemd, app, pid, caller.process_handle()).await? { continue; }
        if let Some(original) = &app.original_process
            && caller.process_handle().id()? != Some(original.pidfd_id)
        {
            continue;
        }
        if declares_quit(connection, candidate).await.unwrap_or(false) {
            return Ok(Some(Target { candidate, caller }));
        }
    }
    Ok(None)
}

async fn declares_quit(connection: &Connection, candidate: &Candidate) -> zbus::Result<bool> {
    let proxy = Proxy::new(connection, candidate.owner.as_str(), candidate.path.as_str(), "org.gtk.Actions").await?;
    let reply: Option<((bool, Signature, Vec<OwnedVariant>),)> = proxy.call_with_flags("Describe", MethodFlags::NO_AUTO_START, &("quit",)).await?;
    Ok(reply.is_some_and(|((enabled, signature, state),)| is_quit(enabled, &signature, &state)))
}

fn is_quit(enabled: bool, signature: &Signature, state: &[OwnedVariant]) -> bool {
    enabled && matches!(signature, Signature::Unit) && state.is_empty()
}

async fn dispatch(manager: &UserManager, snapshot: &Snapshot, target: &Target<'_>, app: &AppRecord, control: &ShutdownControl, submitted: &AtomicBool) -> zbus::Result<bool> {
    let connection = &snapshot.connection;
    let candidate = target.candidate;
    // The action can change while the durable claim is waiting for its lease.
    let declaration = tokio::time::timeout(Duration::from_millis(500), declares_quit(connection, candidate)).await;
    if !matches!(declaration, Ok(Ok(true))) { return Ok(false); }
    let systemd = systemd_proxy(connection).await?;
    if !crate::app_ownership::current(&systemd, app, target.caller.pid, target.caller.process_handle()).await? { return Ok(false); }
    let dbus = DBusProxy::new(connection).await?;
    if dbus.get_name_owner(candidate.name.inner().clone()).await? != candidate.owner { return Ok(false); }
    let proxy = Proxy::new(connection, candidate.owner.as_str(), candidate.path.as_str(), "org.freedesktop.Application").await?;

    manager.actions.check_generation_async().await.map_err(|error| zbus::fdo::Error::Failed(error.to_string()))?;
    manager.deadline.remaining(Duration::MAX)?;
    if control.cancelled() || !target.caller.process_handle().alive()? { return Ok(false); }
    manager.actions.check().map_err(|error| zbus::fdo::Error::Failed(error.to_string()))?;
    submitted.store(true, Ordering::Relaxed);
    let _: Option<()> = proxy.call_with_flags("ActivateAction", MethodFlags::NO_AUTO_START,
        &("quit", Vec::<Variant<'_>>::new(), HashMap::<&str, Variant<'_>>::new())).await?;
    Ok(true)
}

async fn systemd_proxy(connection: &Connection) -> zbus::Result<Proxy<'_>> {
    Proxy::new(connection, "org.freedesktop.systemd1", "/org/freedesktop/systemd1", "org.freedesktop.systemd1.Manager").await
}

#[cfg(test)]
#[path = "app_dbus_quit_tests.rs"]
mod tests;
