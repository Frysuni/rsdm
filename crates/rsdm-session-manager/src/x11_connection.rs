//! A local X server must belong to the recorded compositor invocation.

use std::{fs::OpenOptions, io::{self, Read}, net::Shutdown, os::unix::{fs::OpenOptionsExt, net::UnixStream},
    path::{Path, PathBuf}, sync::Arc, time::Duration};

use x11rb::rust_connection::{DefaultStream, RustConnection};
use zbus::Proxy;

use crate::{SessionError, app_ownership::unit_proxy, bus::UserManager, compositor_socket,
    processes::{self, ProcessHandle}, runtime::{self, SessionRecord}};

pub(super) struct XServer {
    pub(super) wire: Arc<RustConnection>,
    pub(super) pid: u32,
    pub(super) peer: Arc<ProcessHandle>,
    _socket: CloseOnDrop,
}

struct CloseOnDrop(UnixStream);

impl Drop for CloseOnDrop {
    fn drop(&mut self) { let _ = self.0.shutdown(Shutdown::Both); }
}

pub(super) async fn open(manager: &UserManager, record: &SessionRecord) -> Result<Option<XServer>, SessionError> {
    let Some(display) = environment(record, "DISPLAY").and_then(local_display) else { return Ok(None); };
    let path = PathBuf::from(format!("/tmp/.X11-unix/X{display}"));
    let (stream, pid, peer) = compositor_socket::connect(&path, record.identity.uid).await?;

    let connection = manager.connection();
    if !manager.request(async {
        let systemd = systemd_proxy(&connection).await?;
        current(&systemd, record, pid, &peer).await
    }).await? { return Ok(None); }

    let stream = stream.into_std()?;
    let socket = CloseOnDrop(stream.try_clone()?);
    let authority = environment(record, "XAUTHORITY").map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".Xauthority")));
    let wire = tokio::time::timeout(Duration::from_secs(1), runtime::blocking(move || {
        let auth = authority.as_deref().map(|path| cookie(path, display)).transpose()?.flatten();
        let (stream, _) = DefaultStream::from_unix_stream(stream)?;
        let wire = if let Some(data) = auth {
            RustConnection::connect_to_stream_with_auth_info(stream, 0, b"MIT-MAGIC-COOKIE-1".to_vec(), data)
        } else { RustConnection::connect_to_stream(stream, 0) };
        wire.map_err(x11_error)
    })).await.map_err(x11_error)??;
    Ok(Some(XServer { wire: Arc::new(wire), pid, peer: Arc::new(peer), _socket: socket }))
}

pub(super) async fn current(systemd: &Proxy<'_>, record: &SessionRecord, pid: u32, peer: &ProcessHandle) -> zbus::Result<bool> {
    let Some(name) = record.compositor_unit.as_deref() else { return Ok(false); };
    if !peer.alive()? || !crate::app_ownership::valid_invocation(&record.compositor_invocation) { return Ok(false); }
    let unit = unit_proxy(systemd, name, "Unit").await?;
    if unit.get_property::<Vec<u8>>("InvocationID").await? != record.compositor_invocation { return Ok(false); }
    let service = unit_proxy(systemd, name, "Service").await?;
    let group: String = service.get_property("ControlGroup").await?;
    if !group.starts_with('/') || group == "/" { return Ok(false); }
    let membership = runtime::blocking(move || Ok(std::fs::read_to_string(format!("/proc/{pid}/cgroup"))?)).await
        .map_err(|error| zbus::fdo::Error::Failed(error.to_string()))?;
    Ok(processes::belongs_to_cgroup(&membership, &group) && peer.alive()?
        && unit.get_property::<Vec<u8>>("InvocationID").await? == record.compositor_invocation)
}

pub(super) async fn systemd_proxy(connection: &zbus::Connection) -> zbus::Result<Proxy<'_>> {
    Proxy::new(connection, "org.freedesktop.systemd1", "/org/freedesktop/systemd1", "org.freedesktop.systemd1.Manager").await
}

fn environment<'a>(record: &'a SessionRecord, name: &str) -> Option<&'a str> {
    record.exported_environment.iter().find_map(|(key, value)| (key == name).then_some(value.as_str()))
}

fn local_display(value: &str) -> Option<u16> {
    let address = value.strip_prefix(':').or_else(|| value.strip_prefix("unix:"))?;
    let (display, screen) = address.split_once('.').unwrap_or((address, "0"));
    if screen != "0" || display.is_empty() || !display.bytes().all(|byte| byte.is_ascii_digit()) { return None; }
    display.parse().ok()
}

fn cookie(path: &Path, display: u16) -> io::Result<Option<Vec<u8>>> {
    if !path.is_absolute() { return Ok(None); }
    let file = match OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !file.metadata()?.is_file() { return Ok(None); }
    let mut data = Vec::new();
    file.take(65_537).read_to_end(&mut data)?;
    if data.len() > 65_536 { return Ok(None); }
    let hostname = std::fs::read("/proc/sys/kernel/hostname")?;
    Ok(local_cookie(&data, display, hostname.strip_suffix(b"\n").unwrap_or(&hostname)).map(<[u8]>::to_vec))
}

fn local_cookie<'a>(mut data: &'a [u8], display: u16, hostname: &[u8]) -> Option<&'a [u8]> {
    let display = display.to_string();
    while !data.is_empty() {
        let (family, rest) = data.split_first_chunk::<2>()?;
        let family = u16::from_be_bytes(*family);
        data = rest;
        let address = field(&mut data)?;
        let number = field(&mut data)?;
        let name = field(&mut data)?;
        let value = field(&mut data)?;
        if (family == 65535 || (family == 256 && address == hostname)) && number == display.as_bytes()
            && name == b"MIT-MAGIC-COOKIE-1" && value.len() == 16
        {
            return Some(value);
        }
    }
    None
}

fn field<'a>(data: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (length, rest) = data.split_first_chunk::<2>()?;
    let (field, rest) = rest.split_at_checked(usize::from(u16::from_be_bytes(*length)))?;
    *data = rest;
    Some(field)
}

pub(super) fn x11_error(error: impl std::fmt::Display) -> SessionError {
    SessionError::State(format!("X11 window close: {error}"))
}

#[cfg(test)]
#[path = "x11_connection_tests.rs"]
mod tests;
