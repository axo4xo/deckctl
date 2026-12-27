use serde::{Deserialize, Serialize};

use super::holds;
use crate::error::{Error, Result};
use crate::modes::jobs;
use crate::platform::{Cmd, Machine};
use crate::telemetry::Inhibitor;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SleepReport {
    pub allowed: bool,
    pub holds: Vec<Inhibitor>,
    pub active_jobs: Vec<String>,
    pub submitted: bool,
}

/// Explains what keeps the Deck awake and suspends it only when nothing does.
pub fn sleep(machine: &Machine, dry_run: bool) -> Result<SleepReport> {
    let holds = holds::blocking_sleep(machine);
    let active_jobs: Vec<String> =
        jobs::list(machine).into_iter().filter(|j| j.status.is_active()).map(|j| j.id).collect();
    let allowed = holds.is_empty() && active_jobs.is_empty();
    let mut report = SleepReport { allowed, holds, active_jobs, submitted: false };
    if allowed && !dry_run {
        // Delayed and detached, so the answer reaches the caller before the network goes down.
        // The seated user may suspend through logind, which is also what Steam does.
        let args = ["--user", "--quiet", "--collect", "--on-active=1s", "systemctl", "suspend"];
        machine.check(Cmd::new("systemd-run", args))?;
        report.submitted = true;
    }
    Ok(report)
}

/// Successful suspends since boot. The only proof that a wake trial really slept.
pub fn suspend_count(machine: &Machine) -> Result<u64> {
    machine
        .read("/sys/power/suspend_stats/success")
        .and_then(|text| text.parse().ok())
        .ok_or_else(|| Error::unsupported("the kernel does not count suspends"))
}
