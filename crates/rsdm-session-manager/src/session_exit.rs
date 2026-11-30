//! Read the result of the exact systemd service invocation being observed.

use zbus::{Connection, OwnedObjectPath, Proxy};

pub(super) async fn read(connection: &Connection, unit: &str, expected: &[u8]) -> zbus::Result<Option<i32>> {
    service(connection, unit, expected, ExitPhase::Terminal).await?
        .map(|exit| exit.status_code()).transpose()
}

enum ExitPhase { Terminal, ProcessesGone }

pub(super) struct ServiceExit {
    result: String,
    code: i32,
    status: i32,
}

impl ServiceExit {
    pub(super) fn app_outcome(&self) -> crate::app_result::Outcome {
        use crate::app_result::Outcome;

        if self.result != "success" || self.code == libc::CLD_DUMPED {
            tracing::warn!(result = self.result, code = self.code, status = self.status, "application service failed");
            return Outcome::Failed;
        }
        match self.code {
            libc::CLD_EXITED if self.status == 0 => Outcome::Clean,
            // systemd recognizes an expected termination signal as success.
            libc::CLD_KILLED => Outcome::Clean,
            libc::CLD_EXITED => Outcome::Failed,
            _ => Outcome::Exited,
        }
    }

    fn status_code(&self) -> zbus::Result<i32> {
        let exit = match self.code {
            libc::CLD_EXITED if (0..=255).contains(&self.status) => self.status,
            libc::CLD_KILLED | libc::CLD_DUMPED if (1..128).contains(&self.status) => 128 + self.status,
            0 if self.result != "success" => 1,
            _ => return Err(zbus::fdo::Error::Failed("compositor exited but its main process status is unconfirmed".into()).into()),
        };
        Ok(if exit == 0 && self.result != "success" { 1 } else { exit })
    }
}

pub(super) async fn application(connection: &Connection, unit: &str, expected: &[u8]) -> zbus::Result<crate::app_result::Outcome> {
    use crate::app_result::Outcome;
    Ok(service(connection, unit, expected, ExitPhase::ProcessesGone).await?
        .map_or(Outcome::Exited, |exit| exit.app_outcome()))
}

async fn service(connection: &Connection, unit: &str, expected: &[u8], phase: ExitPhase) -> zbus::Result<Option<ServiceExit>> {
    let manager = Proxy::new(connection, "org.freedesktop.systemd1", "/org/freedesktop/systemd1",
        "org.freedesktop.systemd1.Manager").await?;
    let path: OwnedObjectPath = manager.call("GetUnit", &(unit,)).await?;
    let unit = zbus::proxy::Builder::<Proxy<'_>>::new(connection).destination("org.freedesktop.systemd1").path(path.clone())
        .interface("org.freedesktop.systemd1.Unit").cache_properties(zbus::proxy::CacheProperties::No).build().await?;
    let id: Vec<u8> = unit.get_property("InvocationID").await?;
    if !id.iter().any(|byte| *byte != 0) || id != expected {
        return Err(zbus::fdo::Error::Failed("exit status belongs to an unconfirmed invocation".into()).into());
    }
    if matches!(phase, ExitPhase::Terminal) {
        let state: String = unit.get_property("ActiveState").await?;
        if !matches!(state.as_str(), "inactive" | "failed") { return Ok(None); }
    }

    let service = zbus::proxy::Builder::<Proxy<'_>>::new(connection).destination("org.freedesktop.systemd1").path(path)
        .interface("org.freedesktop.systemd1.Service").cache_properties(zbus::proxy::CacheProperties::No).build().await?;
    let result: String = service.get_property("Result").await?;
    let code: i32 = service.get_property("ExecMainCode").await?;
    let status: i32 = service.get_property("ExecMainStatus").await?;
    if unit.get_property::<Vec<u8>>("InvocationID").await? != id {
        return Err(zbus::fdo::Error::Failed("invocation changed while its exit status was read".into()).into());
    }
    Ok(Some(ServiceExit { result, code, status }))
}
