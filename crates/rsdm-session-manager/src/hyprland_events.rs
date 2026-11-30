//! Veto lifecycle changes on Hyprland's separately authenticated event socket.

use tokio::net::UnixStream;

use super::{Client, Connection, SessionError, Window, compositor_socket, parse_hex};
use crate::processes::ProcessHandle;

pub(crate) struct EventStream {
    stream: UnixStream,
    peer: ProcessHandle,
    targets: Vec<(u64, u64)>,
}

impl EventStream {
    pub(crate) async fn subscribe(mut connection: Connection) -> Result<(Self, Vec<Window>), SessionError> {
        let (stream, pid, peer) = compositor_socket::connect(&connection.directory.join(".socket2.sock"), connection.uid).await?;
        if pid != connection.pid || !connection.peer.alive()? { return Err(SessionError::State("Hyprland event instance changed".into())); }
        let windows = connection.windows().await?;
        let targets = connection.clients.iter().filter_map(|client| {
            let window = Client::window(client)?;
            Some((window.id, parse_hex(client.address.strip_prefix("0x")?)?))
        }).collect();
        Ok((Self { stream, peer, targets }, windows))
    }

    #[cfg(test)]
    pub(crate) fn unchanged(&mut self, window: &Window) -> Result<bool, SessionError> {
        let mut windows = vec![*window];
        self.retain_unchanged(&mut windows)?;
        Ok(!windows.is_empty())
    }

    pub(crate) fn retain_unchanged(&mut self, windows: &mut Vec<Window>) -> Result<(), SessionError> {
        if !self.peer.alive()? { windows.clear(); return Ok(()); }
        windows.retain(|window| self.targets.iter().any(|(id, _)| *id == window.id));
        let pending = compositor_socket::pending_events(&self.stream, Vec::new())?;
        if !pending.is_empty() && !pending.ends_with(b"\n") { return Err(SessionError::State("incomplete Hyprland event".into())); }
        let events = std::str::from_utf8(&pending).map_err(|error| SessionError::State(format!("invalid Hyprland event: {error}")))?;
        for line in events.lines() {
            let (kind, data) = line.split_once(">>").ok_or_else(|| SessionError::State("invalid Hyprland event frame".into()))?;
            if matches!(kind, "openwindow" | "closewindow") {
                let changed = data.split(',').next().and_then(parse_hex)
                    .ok_or_else(|| SessionError::State("Hyprland window event has no address".into()))?;
                windows.retain(|window| !self.targets.iter().any(|(id, address)| *id == window.id && *address == changed));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "hyprland_events_tests.rs"]
mod tests;
