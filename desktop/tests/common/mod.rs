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
    #[allow(dead_code)]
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

    /// A bus that starts nothing on demand: a name nobody owns is missing at
    /// once, rather than D-Bus activating the system's own service (say the
    /// user's keyring) for it. Its socket is abstract, so the temporary
    /// folder's path can be any length.
    #[allow(dead_code)]
    pub fn start_without_activation() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let name = dir.path().file_name().unwrap().to_string_lossy();
        let address = format!("unix:abstract=tawam-test-{}-{name}", std::process::id());
        let config = dir.path().join("bus.conf");
        std::fs::write(
            &config,
            format!(
                r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>{address}</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#
            ),
        )
        .unwrap();
        let child = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--nopidfile"])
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
