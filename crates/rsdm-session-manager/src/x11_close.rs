//! Close verified X clients through ICCCM without disconnecting the X server.

use std::{collections::HashMap, sync::{Arc, atomic::{AtomicBool, AtomicU8, Ordering}}, time::Duration};

use x11rb::{connection::Connection as _, protocol::{res, res::ConnectionExt as _, xproto, xproto::ConnectionExt as _},
    rust_connection::RustConnection};

use crate::{SessionError, action_gate::ActionGate, app_dispatch::{self, Method, State}, app_result::{self, Waiting}, app_stop::ShutdownControl, bus::UserManager, deadline::Deadline,
    processes::{self, ProcessHandle}, runtime::{self, AppRecord, Runtime, SessionRecord}, window_backend::Window,
    x11_connection::{self, XServer, x11_error}};

#[derive(Clone, Copy)]
struct Atoms {
    clients: u32,
    protocols: u32,
    delete: u32,
}

struct SendPermission {
    actions: ActionGate,
    deadline: Deadline,
    cancelled: Arc<AtomicBool>,
    noncancelable: Arc<AtomicBool>,
    peer: Arc<ProcessHandle>,
    target: Arc<ProcessHandle>,
    slot: Arc<AtomicU8>,
}

const READY: u8 = 0;
const SENDING: u8 = 1;
const CLOSED: u8 = 2;

struct DispatchSlot {
    state: Arc<AtomicU8>,
    attempted: Arc<AtomicBool>,
}

impl Drop for DispatchSlot {
    fn drop(&mut self) {
        if self.state.swap(CLOSED, Ordering::AcqRel) == SENDING {
            self.attempted.store(true, Ordering::Relaxed);
        }
    }
}

impl SendPermission {
    fn allowed(&self) -> Result<bool, SessionError> {
        self.deadline.remaining(Duration::MAX)?;
        if self.cancelled.load(Ordering::SeqCst) && !self.noncancelable.load(Ordering::SeqCst) { return Ok(false); }
        self.actions.check_generation()?;
        Ok(self.peer.alive()? && self.target.alive()?)
    }
}

impl Atoms {
    fn read(wire: &RustConnection) -> Result<Self, SessionError> {
        let atom = |name| wire.intern_atom(true, name).map_err(x11_error)?.reply().map(|reply| reply.atom).map_err(x11_error);
        Ok(Self { clients: atom(b"_NET_CLIENT_LIST")?, protocols: atom(b"WM_PROTOCOLS")?, delete: atom(b"WM_DELETE_WINDOW")? })
    }
}

pub(super) async fn request(manager: &UserManager, runtime: &Runtime, app: &AppRecord, control: &ShutdownControl) -> Result<bool, SessionError> {
    let records = runtime.clone();
    let record = runtime::blocking(move || records.session()).await?;
    if record.disabled || control.cancelled() { return Ok(false); }
    let prepared = tokio::time::timeout(Duration::from_secs(2), prepare(manager, &record, app)).await;
    let Ok(Ok(Some(batch))) = prepared else { return Ok(false); };

    let transaction = control.transaction_id.as_deref();
    if !app_dispatch::claim(runtime, app, transaction, Method::X11Close, &manager.deadline).await? { return Ok(true); }
    let attempted = Arc::new(AtomicBool::new(false));
    let result = batch.close_all(manager, runtime, &record, app, control, &attempted).await;
    let state = match result {
        Ok(true) => return Ok(true),
        Err(error) if attempted.load(Ordering::Relaxed) => {
            tracing::warn!(unit = app.unit, %error, "X11 close delivery is unconfirmed");
            State::Intent
        }
        _ => State::NotSent,
    };
    app_dispatch::finish(runtime, app, transaction, Method::X11Close, state, &manager.deadline).await?;
    Ok(state != State::NotSent)
}

struct Batch {
    server: XServer,
    atoms: Atoms,
    windows: Vec<Window>,
    owners: HashMap<u32, Arc<ProcessHandle>>,
}

async fn prepare(manager: &UserManager, record: &SessionRecord, app: &AppRecord) -> Result<Option<Batch>, SessionError> {
    if processes::app_processes(manager, app).await?.is_empty() { return Ok(None); }
    let Some(server) = x11_connection::open(manager, record).await? else { return Ok(None); };
    let wire = server.wire.clone();
    let (atoms, mut windows) = runtime::blocking(move || {
        let atoms = Atoms::read(&wire)?;
        let version = wire.res_query_version(1, 2).map_err(x11_error)?.reply().map_err(x11_error)?;
        if (version.server_major, version.server_minor) < (1, 2) { return Err(x11_error("XRes 1.2 is unavailable")); }
        Ok((atoms, snapshot(&wire, &atoms)?))
    }).await?;
    let members = processes::app_processes(manager, app).await?;
    let mut owners = HashMap::new();
    for pid in windows.iter().filter_map(window_pid).filter(|pid| members.contains(pid)) {
        if let std::collections::hash_map::Entry::Vacant(entry) = owners.entry(pid)
            && let Some(handle) = ProcessHandle::open(pid)?
        { entry.insert(Arc::new(handle)); }
    }
    if owners.is_empty() { return Ok(None); }
    let leader = app.original_process.as_ref().map(|process| process.pid);
    windows.sort_by_key(|window| (window_pid(window) == leader, window.id));
    Ok(Some(Batch { server, atoms, windows, owners }))
}

impl Batch {
    async fn close_all(&self, manager: &UserManager, runtime: &Runtime, record: &SessionRecord, app: &AppRecord, control: &ShutdownControl, attempted: &Arc<AtomicBool>) -> Result<bool, SessionError> {
        let mut previous = None;
        for window in self.windows.iter().filter(|window| window_pid(window).is_some_and(|pid| self.owners.contains_key(&pid))) {
            if let Some(last) = previous {
                match self.wait_for_previous(manager, runtime, app, control, last, Some(window)).await {
                    Ok(true) => {}
                    Ok(false) => return Ok(true),
                    Err(error) => {
                        tracing::debug!(unit = app.unit, %error, "could not observe an X11 window after close");
                        return Ok(true);
                    }
                }
            }
            match self.close(manager, record, app, control, window, attempted).await {
                Ok(true) => {}
                Ok(false) => continue,
                Err(error) if previous.is_some() => {
                    tracing::debug!(unit = app.unit, %error, "could not confirm the next X11 close");
                    return Ok(true);
                }
                Err(error) => return Err(error),
            }
            if previous.is_none() {
                app_dispatch::finish(runtime, app, control.transaction_id.as_deref(), Method::X11Close, State::Sent, &manager.deadline).await?;
            }
            previous = Some(window);
        }
        if let Some(last) = previous
            && let Err(error) = self.wait_for_previous(manager, runtime, app, control, last, None).await
        {
            tracing::debug!(unit = app.unit, %error, "could not observe the application after X11 close");
        }
        Ok(previous.is_some())
    }

    async fn wait_for_previous(&self, manager: &UserManager, runtime: &Runtime, app: &AppRecord, control: &ShutdownControl, previous: &Window, next: Option<&Window>) -> Result<bool, SessionError> {
        let Some(deadline) = app.deadline_usec else { return Ok(false); };
        let mut last_wait = None;
        loop {
            if control.cancelled() || processes::monotonic_usec()? >= deadline { return Ok(false); }
            let members = processes::app_processes(manager, app).await?;
            if members.is_empty() { return Ok(false); }
            let wire = self.server.wire.clone();
            let atoms = self.atoms;
            let current = tokio::time::timeout(Duration::from_secs(1), runtime::blocking(move || snapshot(&wire, &atoms))).await.map_err(x11_error)??;
            let wait = match crate::window_close::window_wait(&current, &self.windows, previous, &members) {
                Some(wait) => wait,
                None => match next {
                    Some(next) if crate::window_close::waiting_for_child(next, &self.windows, app.original_process.as_ref().map(|process| process.pid), &members)
                        => Waiting::ChildProcess,
                    Some(_) => return Ok(true),
                    None => Waiting::ProcessExit,
                },
            };
            if last_wait != Some(wait) {
                app_result::wait_for_window_progress(runtime, app, control.transaction_id.as_deref(), wait, &manager.deadline).await?;
                last_wait = Some(wait);
            }
            let poll = Duration::from_micros(deadline.saturating_sub(processes::monotonic_usec()?)).min(Duration::from_millis(100));
            tokio::time::sleep(manager.deadline.remaining(poll)?).await;
        }
    }

    async fn close(&self, manager: &UserManager, record: &SessionRecord, app: &AppRecord,
        control: &ShutdownControl, window: &Window, attempted: &Arc<AtomicBool>) -> Result<bool, SessionError>
    {
        let Some(pid) = window_pid(window) else { return Ok(false); };
        let Some(handle) = self.owners.get(&pid) else { return Ok(false); };
        let xid = u32::try_from(window.id).map_err(x11_error)?;
        let connection = manager.connection();
        let wire = self.server.wire.clone();
        let atoms = self.atoms;
        let slot = DispatchSlot { state: Arc::new(AtomicU8::new(READY)), attempted: attempted.clone() };
        let result = manager.request(async {
            let systemd = x11_connection::systemd_proxy(&connection).await?;
            if !x11_connection::current(&systemd, record, self.server.pid, &self.server.peer).await?
                || !crate::app_ownership::current(&systemd, app, pid, handle).await?
            { return Ok(Ok(false)); }
            let permission = SendPermission { actions: manager.actions.clone(), deadline: manager.deadline.clone(),
                cancelled: control.cancelled.clone(), noncancelable: control.noncancelable.clone(),
                peer: self.server.peer.clone(), target: handle.clone(), slot: slot.state.clone() };
            let result = tokio::time::timeout(Duration::from_secs(1),
                runtime::blocking(move || delete_window(&wire, &atoms, xid, pid, &permission))).await;
            Ok(result.map_err(x11_error).and_then(|result| result))
        }).await;
        drop(slot);
        result?
    }
}

fn snapshot(wire: &RustConnection, atoms: &Atoms) -> Result<Vec<Window>, SessionError> {
    let root = wire.setup().roots[0].root;
    let clients = if atoms.clients == 0 { Vec::new() } else {
        let list = wire.get_property(false, root, atoms.clients, xproto::AtomEnum::WINDOW, 0, 1024)
            .map_err(x11_error)?.reply().map_err(x11_error)?;
        list.value32().map_or_else(Vec::new, Iterator::collect)
    };
    let clients = if clients.is_empty() { wire.query_tree(root).map_err(x11_error)?.reply().map_err(x11_error)?.children } else { clients };
    let mut windows = Vec::new();
    for xid in clients.into_iter().take(1024) {
        if !mapped_client(wire, xid) { continue; }
        let Some(pid) = owner(wire, xid)?.and_then(|pid| i32::try_from(pid).ok()) else { continue; };
        windows.push(Window { id: u64::from(xid), pid: Some(pid) });
    }
    Ok(windows)
}

fn window_pid(window: &Window) -> Option<u32> { window.pid.and_then(|pid| u32::try_from(pid).ok()).filter(|pid| *pid != 0) }

fn mapped_client(wire: &RustConnection, xid: u32) -> bool {
    wire.get_window_attributes(xid).ok().and_then(|cookie| cookie.reply().ok()).is_some_and(|attributes|
        !attributes.override_redirect && attributes.class == xproto::WindowClass::INPUT_OUTPUT
        && attributes.map_state != xproto::MapState::UNMAPPED)
}

fn owner(wire: &RustConnection, xid: u32) -> Result<Option<u32>, SessionError> {
    let spec = res::ClientIdSpec { client: xid, mask: res::ClientIdMask::LOCAL_CLIENT_PID };
    let reply = wire.res_query_client_ids(&[spec]).map_err(x11_error)?.reply().map_err(x11_error)?;
    Ok(reply.ids.iter().find_map(|entry| entry.value.first().copied().filter(|_| entry.spec.mask == spec.mask)))
}

fn delete_window(wire: &RustConnection, atoms: &Atoms, xid: u32, pid: u32, permission: &SendPermission) -> Result<bool, SessionError> {
    if !mapped_client(wire, xid) || owner(wire, xid)? != Some(pid) || atoms.protocols == 0 || atoms.delete == 0 { return Ok(false); }
    let protocols = wire.get_property(false, xid, atoms.protocols, xproto::AtomEnum::ATOM, 0, 128)
        .map_err(x11_error)?.reply().map_err(x11_error)?;
    if !protocols.value32().is_some_and(|mut protocols| protocols.any(|atom| atom == atoms.delete)) { return Ok(false); }
    if !permission.allowed()? { return Ok(false); }
    let message = xproto::ClientMessageEvent::new(32, xid, atoms.protocols, [atoms.delete, x11rb::CURRENT_TIME, 0, 0, 0]);
    if permission.slot.compare_exchange(READY, SENDING, Ordering::AcqRel, Ordering::Acquire).is_err() { return Ok(false); }
    wire.send_event(false, xid, xproto::EventMask::NO_EVENT, message).map_err(x11_error)?.check().map_err(x11_error)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_a_queued_x11_write_excludes_a_later_send() {
        let attempted = Arc::new(AtomicBool::new(false));
        let state = Arc::new(AtomicU8::new(READY));
        let slot = DispatchSlot { state: state.clone(), attempted: attempted.clone() };
        drop(slot);
        assert!(state.compare_exchange(READY, SENDING, Ordering::AcqRel, Ordering::Acquire).is_err());
        assert!(!attempted.load(Ordering::Relaxed));
    }

    #[test]
    fn dropping_a_pending_reply_preserves_the_attempt() {
        let attempted = Arc::new(AtomicBool::new(false));
        let state = Arc::new(AtomicU8::new(SENDING));
        drop(DispatchSlot { state, attempted: attempted.clone() });
        assert!(attempted.load(Ordering::Relaxed));
    }
}
