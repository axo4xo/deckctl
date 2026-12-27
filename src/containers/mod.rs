//! Podman on the Deck, driven by the `docker` command on the Mac. Nothing here survives a reboot,
//! and nothing listens on the network.
use crate::error::{Error, Result};
use crate::platform::Machine;
use crate::store;

/// Rootless containers live here. Builds follow the API service, so that moves in as well.
const SLICE: &str = "user.slice";
/// Together, containers and builds yield to games and servers and cannot use up the memory.
const LIMITS: [&str; 2] = ["CPUWeight=20", "MemoryMax=50%"];
const SOCKET: &str = "podman.socket";

/// Starts Podman's private API socket and returns its path.
pub fn open(machine: &Machine) -> Result<String> {
    if !machine.path("/usr/lib/systemd/user/podman.socket").exists() {
        return Err(Error::unsupported("Podman is not installed on this machine"));
    }
    let runtime = machine.runtime_dir();
    let service = machine.path(&format!("{runtime}/systemd/user/podman.service.d/deckctl.conf"));
    if !service.exists() {
        store::write_atomic(&service, format!("[Service]\nSlice={SLICE}\n").as_bytes())?;
        machine.check(machine.user_systemctl(["daemon-reload"]))?;
    }
    machine.check(machine.user_systemctl(["set-property", "--runtime", SLICE].into_iter().chain(LIMITS)))?;
    machine.check(machine.user_systemctl(["start", SOCKET]))?;
    Ok(format!("{runtime}/podman/podman.sock"))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::platform::FakeRunner;

    #[test]
    fn limits_apply_before_the_socket_starts() {
        let dir = tempfile::tempdir().unwrap();
        let runner = Arc::new(FakeRunner::default().on("systemctl", ""));
        let machine = Machine::fixture(dir.path(), dir.path(), runner.clone());
        assert!(open(&machine).is_err(), "no Podman");
        assert!(runner.calls().is_empty());

        let unit = machine.path("/usr/lib/systemd/user/podman.socket");
        std::fs::create_dir_all(unit.parent().unwrap()).unwrap();
        std::fs::write(unit, "").unwrap();
        assert!(open(&machine).unwrap().ends_with("/podman/podman.sock"));
        open(&machine).unwrap();
        let calls = runner.calls();
        let position = |part: &str| calls.iter().position(|call| call.contains(part)).unwrap();
        assert!(position("daemon-reload") < position("start podman.socket"));
        assert!(position("CPUWeight=20 MemoryMax=50%") < position("start podman.socket"));
        assert_eq!(calls.iter().filter(|c| c.contains("daemon-reload")).count(), 1, "only once per boot");
    }

    #[test]
    fn without_limits_nothing_starts() {
        let dir = tempfile::tempdir().unwrap();
        let runner =
            FakeRunner::default().on("systemctl", "").fail("systemctl --user --no-pager set-property", 1, "no");
        let runner = Arc::new(runner);
        let machine = Machine::fixture(dir.path(), dir.path(), runner.clone());
        let unit = machine.path("/usr/lib/systemd/user/podman.socket");
        std::fs::create_dir_all(unit.parent().unwrap()).unwrap();
        std::fs::write(unit, "").unwrap();
        assert!(open(&machine).is_err());
        assert!(!runner.called("start podman.socket"));
    }
}
