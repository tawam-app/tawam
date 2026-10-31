//! Shared by the D-Bus tests.

use std::process::{Child, Command, Stdio};
use std::time::Duration;

use tempfile::TempDir;
use zbus::Connection;

/// A throwaway session bus, so tests never touch the user's.
pub struct PrivateBus {
    child: Child,
    address: String,
    _dir: TempDir,
}

impl PrivateBus {
    pub fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let address = format!("unix:path={}", dir.path().join("bus").display());
        let child = Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--nopidfile"])
            .arg(format!("--address={address}"))
            .stdout(Stdio::null())
            .spawn()
            .expect("dbus-daemon (package dbus) is needed for these tests");
        Self {
            child,
            address,
            _dir: dir,
        }
    }

    pub async fn connect(&self) -> Connection {
        for _ in 0..100 {
            if let Ok(builder) = zbus::connection::Builder::address(self.address.as_str())
                && let Ok(conn) = builder.build().await
            {
                return conn;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("private bus didn't come up");
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
