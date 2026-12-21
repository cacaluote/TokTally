//! Core engine for TokTally: local coding agent log parsing, SQLite storage,
//! `models.dev` pricing synchronization, and usage aggregation.

pub mod adapters;
pub mod error;
pub mod logging;
pub mod model;
pub mod normalize;
pub mod pricing;
pub mod storage;
pub mod sync;
pub mod update;

pub const APP_NAME: &str = "TokTally";

pub fn format_tokens(n: u64) -> String {
    if n >= 1_000_000_000 {
        format!("{:.2}B", n as f64 / 1_000_000_000.0)
    } else if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

pub fn format_tokens_exact(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

pub fn format_usd(v: f64) -> String {
    if v >= 1_000.0 {
        let whole = v.trunc() as u64;
        let frac = ((v - v.trunc()).abs() * 100.0).round() as u64;
        if frac >= 100 {
            format!("${}.00", format_tokens_exact(whole + 1))
        } else {
            format!("${}.{frac:02}", format_tokens_exact(whole))
        }
    } else if v >= 1.0 {
        format!("${v:.2}")
    } else if v >= 0.01 {
        format!("${v:.3}")
    } else if v > 0.0 {
        format!("${v:.4}")
    } else {
        "$0.00".to_owned()
    }
}

pub fn format_ttft_ms(ms: i64) -> String {
    if ms < 1_000 {
        format!("{ms}ms")
    } else {
        format!("{:.1}s", ms as f64 / 1000.0)
    }
}

pub fn format_duration_ms(ms: i64) -> String {
    if ms < 1_000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        let total_secs = (ms as f64 / 1000.0).round() as i64;
        let mins = total_secs / 60;
        let secs = total_secs % 60;
        format!("{mins}m{secs:02}s")
    }
}

pub fn format_tps(tps: f64, estimated: bool) -> String {
    let prefix = if estimated { "≈" } else { "" };
    let rounded = tps.round();
    if rounded < 1.0 {
        format!("{prefix}<1 tok/s")
    } else {
        format!("{prefix}{rounded:.0} tok/s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_tps_rounds_to_integer_tokens_per_second() {
        assert_eq!(format_tps(126.4, false), "126 tok/s");
        assert_eq!(format_tps(51.5, false), "52 tok/s");
        assert_eq!(format_tps(39.0, true), "≈39 tok/s");
        assert_eq!(format_tps(0.4, false), "<1 tok/s");
    }
}
