//! Frame times as the game or MangoHud logged them. Never derived from process statistics.
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrameStats {
    pub frames: usize,
    pub seconds: f64,
    pub average_fps: f64,
    /// Frame times in milliseconds.
    pub median_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub worst_ms: f64,
    /// Average rate of the slowest 1 % of frames.
    pub low_1_percent_fps: f64,
}

/// One log with a value per frame. Extra MangoHud columns become averages.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Log {
    pub frame_ms: Vec<f64>,
    pub columns: Vec<(String, Vec<f64>)>,
}

impl Log {
    pub fn average(&self, column: &str) -> Option<f64> {
        let values = &self.columns.iter().find(|(name, _)| name == column)?.1;
        (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64)
    }

    pub fn peak(&self, column: &str) -> Option<f64> {
        self.columns.iter().find(|(name, _)| name == column)?.1.iter().copied().reduce(f64::max)
    }
}

/// Reads a MangoHud CSV, or plain text with one frame time in milliseconds per line.
pub fn parse(text: &str) -> Result<Log> {
    let header = text.lines().position(|l| l.split(',').any(|c| c.trim() == "frametime"));
    let Some(header) = header else {
        let frame_ms: Vec<f64> = text.lines().filter_map(|l| positive(l.trim())).collect();
        if frame_ms.is_empty() {
            return Err(Error::unsupported("the frame log has no frame times"));
        }
        return Ok(Log { frame_ms, columns: Vec::new() });
    };
    let names: Vec<&str> = text.lines().nth(header).unwrap_or_default().split(',').map(str::trim).collect();
    let mut columns: Vec<(String, Vec<f64>)> = names.iter().map(|n| (n.to_string(), Vec::new())).collect();
    for line in text.lines().skip(header + 1) {
        let cells: Vec<Option<f64>> = line.split(',').map(|c| c.trim().parse().ok()).collect();
        // The last line may be cut off when the game was stopped.
        if cells.len() != names.len() {
            continue;
        }
        for (column, value) in columns.iter_mut().zip(cells) {
            column.1.extend(value);
        }
    }
    let index = names.iter().position(|n| *n == "frametime").unwrap_or(0);
    let frame_ms: Vec<f64> = columns.remove(index).1.into_iter().filter(|v| *v > 0.0 && v.is_finite()).collect();
    if frame_ms.is_empty() {
        return Err(Error::unsupported("the frame log has no frame times"));
    }
    Ok(Log { frame_ms, columns })
}

fn positive(text: &str) -> Option<f64> {
    text.parse().ok().filter(|v: &f64| *v > 0.0 && v.is_finite())
}

pub fn stats(frame_ms: &[f64]) -> Option<FrameStats> {
    let mut sorted = frame_ms.to_vec();
    sorted.sort_by(f64::total_cmp);
    let worst_ms = *sorted.last()?;
    let total: f64 = sorted.iter().sum();
    // Nearest rank, so every percentile is a frame that really happened.
    let percentile = |p: f64| sorted[((p * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len()) - 1];
    let slowest = &sorted[sorted.len() - sorted.len().div_ceil(100)..];
    let round = |v: f64| (v * 100.0).round() / 100.0;
    Some(FrameStats {
        frames: sorted.len(),
        seconds: round(total / 1000.0),
        average_fps: round(sorted.len() as f64 * 1000.0 / total),
        median_ms: round(percentile(0.5)),
        p95_ms: round(percentile(0.95)),
        p99_ms: round(percentile(0.99)),
        worst_ms: round(worst_ms),
        low_1_percent_fps: round(slowest.len() as f64 * 1000.0 / slowest.iter().sum::<f64>()),
    })
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn mangohud_csv() {
        let log = parse(
            "os,cpu,gpu\nSteamOS,AMD,RADV\nfps,frametime,cpu_load,gpu_power\n100,10,20,4\n50,20,40,6\n100,10,60,8\n90,1",
        )
        .unwrap();
        assert_eq!(log.frame_ms, [10.0, 20.0, 10.0]);
        assert_eq!(
            (log.average("cpu_load"), log.peak("gpu_power"), log.average("nope")),
            (Some(40.0), Some(8.0), None)
        );
        assert_eq!(stats(&log.frame_ms).unwrap().average_fps, 75.0);
    }

    #[test]
    fn plain_logs_and_missing_data() {
        assert_eq!(parse("16.6\n16.7\n\nbye\n").unwrap().frame_ms.len(), 2);
        assert!(parse("").is_err());
        assert!(parse("fps,frametime\n").is_err());
        assert!(stats(&[]).is_none());
    }

    #[test]
    fn slow_frames_show_up() {
        let mut frames = vec![10.0; 990];
        frames.extend([100.0; 10]);
        let s = stats(&frames).unwrap();
        assert_eq!((s.median_ms, s.p95_ms, s.p99_ms, s.worst_ms, s.low_1_percent_fps), (10.0, 10.0, 10.0, 100.0, 10.0));
    }

    proptest! {
        #[test]
        fn percentiles_are_ordered(frames in proptest::collection::vec(0.1f64..500.0, 1..500)) {
            let s = stats(&frames).unwrap();
            prop_assert!(s.median_ms <= s.p95_ms && s.p95_ms <= s.p99_ms && s.p99_ms <= s.worst_ms);
            prop_assert!(s.low_1_percent_fps <= s.average_fps + 0.01);
        }

        #[test]
        fn any_text_is_handled(text in ".{0,300}") {
            let _ = parse(&text);
        }
    }
}
