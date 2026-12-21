pub mod heatmap;
pub mod hourly_chart;
pub mod trend_chart;

use toktally_core::model::DailyUsagePoint;
use toktally_core::{format_tokens, format_usd};

use crate::state::ChartMetric;

pub fn daily_metric_value(d: &DailyUsagePoint, metric: ChartMetric) -> f64 {
    match metric {
        ChartMetric::Tokens => d.total_tokens as f64,
        ChartMetric::Cost => d.total_cost_usd,
        ChartMetric::Requests => d.requests as f64,
    }
}

pub fn format_metric_value(val: f64, metric: ChartMetric) -> String {
    match metric {
        ChartMetric::Tokens => format_tokens(val.max(0.0).round() as u64),
        ChartMetric::Cost => format_usd(val.max(0.0)),
        ChartMetric::Requests => format!("{} 次", val.max(0.0).round() as u64),
    }
}
