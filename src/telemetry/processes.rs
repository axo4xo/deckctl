use serde::{Deserialize, Serialize};

use super::Metric;
use crate::platform::{Machine, field, name};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Process {
    pub pid: u32,
    pub name: String,
    pub cpu: Metric,
    pub memory: Metric,
    pub unit: String,
}

struct Sample {
    pid: u32,
    ticks: u64,
}

fn samples(machine: &Machine) -> Vec<Sample> {
    machine
        .list("/proc")
        .iter()
        .filter_map(|dir| {
            let pid = name(dir).parse().ok()?;
            let stat = crate::platform::read_trimmed(&dir.join("stat"))?;
            // The command name may contain spaces, so parse after its closing parenthesis.
            let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
            let ticks = fields.get(11)?.parse::<u64>().ok()? + fields.get(12)?.parse::<u64>().ok()?;
            Some(Sample { pid, ticks })
        })
        .collect()
}

/// Busiest processes over a short window. CPU is a percentage of one core, like `top`.
pub fn processes(machine: &Machine, limit: usize, window: std::time::Duration) -> Vec<Process> {
    const TICKS_PER_SECOND: f64 = 100.0;
    let before: std::collections::HashMap<u32, u64> =
        samples(machine).into_iter().map(|s| (s.pid, s.ticks)).collect();
    let started = std::time::Instant::now();
    std::thread::sleep(window);
    let after = samples(machine);
    let seconds = started.elapsed().as_secs_f64();
    let mut busy: Vec<(u32, f64)> = after
        .into_iter()
        .filter_map(|s| {
            let ticks = s.ticks.saturating_sub(*before.get(&s.pid)?);
            Some((s.pid, ticks as f64 / TICKS_PER_SECOND / seconds * 100.0))
        })
        .collect();
    busy.sort_by(|a, b| b.1.total_cmp(&a.1));
    busy.into_iter()
        .take(limit)
        .filter_map(|(pid, cpu)| {
            let status = machine.read(&format!("/proc/{pid}/status"))?;
            let resident = field(&status, "VmRSS:")
                .and_then(|v| v.split_whitespace().next()?.parse::<f64>().ok())
                .map(|kib| kib / 1024.0);
            let unit = machine
                .read(&format!("/proc/{pid}/cgroup"))
                .and_then(|c| c.rsplit('/').next().map(str::to_string))
                .unwrap_or_default();
            Some(Process {
                pid,
                name: field(&status, "Name:").unwrap_or("?").to_string(),
                cpu: Metric::known(cpu, "%"),
                memory: Metric::from(resident, "MiB", "kernel thread"),
                unit,
            })
        })
        .collect()
}
