use std::collections::HashMap;
use std::time::Duration;

use serde::Deserialize;

use crate::error::{Result, TokTallyError};
use crate::model::ModelPricingCacheEntry;

pub const MODELS_DEV_API_URL: &str = "https://models.dev/api.json";

#[derive(Debug)]
pub enum ModelsDevFetch {
    NotModified,
    Updated {
        entries: Vec<ModelPricingCacheEntry>,
        etag: Option<String>,
    },
}

#[derive(Debug, Deserialize)]
struct ProviderBlob {
    #[serde(default)]
    models: HashMap<String, ModelBlob>,
}

#[derive(Debug, Deserialize)]
struct ModelBlob {
    id: Option<String>,
    name: Option<String>,
    release_date: Option<String>,
    cost: Option<CostBlob>,
}

#[derive(Debug, Deserialize)]
struct CostBlob {
    input: Option<f64>,
    output: Option<f64>,
    cache_read: Option<f64>,
    cache_write: Option<f64>,
}

/// Downloads and parses `https://models.dev/api.json`, supporting conditional ETag requests.
pub fn fetch_models_dev(etag: Option<&str>) -> Result<ModelsDevFetch> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .http_status_as_error(false)
        .build();
    let agent: ureq::Agent = config.into();

    let mut req = agent
        .get(MODELS_DEV_API_URL)
        .header("User-Agent", "TokTally/0.1")
        .header("Accept", "application/json");
    if let Some(tag) = etag.filter(|s| !s.trim().is_empty()) {
        req = req.header("If-None-Match", tag);
    }

    let mut resp = req
        .call()
        .map_err(|e| TokTallyError::Http(format!("Failed to fetch models.dev: {e}")))?;

    let status = resp.status().as_u16();
    if status == 304 {
        return Ok(ModelsDevFetch::NotModified);
    }
    if !(200..300).contains(&status) {
        return Err(TokTallyError::Http(format!(
            "models.dev returned HTTP {status}"
        )));
    }

    let new_etag = resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);

    let body = resp
        .body_mut()
        .with_config()
        .limit(64 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| TokTallyError::Http(format!("Failed reading models.dev body: {e}")))?;

    let synced_at_ms = chrono::Utc::now().timestamp_millis();
    let entries = parse_models_dev_json(&body, synced_at_ms)?;

    Ok(ModelsDevFetch::Updated {
        entries,
        etag: new_etag,
    })
}

pub fn parse_models_dev_json(
    json_text: &str,
    synced_at_ms: i64,
) -> Result<Vec<ModelPricingCacheEntry>> {
    let providers: HashMap<String, ProviderBlob> = serde_json::from_str(json_text)?;
    let mut entries = Vec::with_capacity(2048);

    for (provider_id_raw, provider) in providers {
        let provider_id = provider_id_raw.trim().to_ascii_lowercase();
        for (model_key_id, model) in provider.models {
            let Some(cost) = model.cost else {
                continue;
            };
            let (Some(input), Some(output)) = (cost.input, cost.output) else {
                continue;
            };
            if !input.is_finite() || !output.is_finite() || input < 0.0 || output < 0.0 {
                continue;
            }

            let model_id = model
                .id
                .as_deref()
                .unwrap_or(&model_key_id)
                .trim()
                .to_ascii_lowercase();
            if model_id.is_empty() {
                continue;
            }

            let display_name = model.name.unwrap_or_else(|| model_id.clone());
            let release_date = model
                .release_date
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let model_key = format!("{provider_id}/{model_id}");

            entries.push(ModelPricingCacheEntry {
                model_key,
                provider_id: provider_id.clone(),
                model_id,
                display_name,
                input_per_m: input,
                output_per_m: output,
                cache_read_per_m: cost.cache_read.filter(|v| v.is_finite() && *v >= 0.0),
                cache_write_per_m: cost.cache_write.filter(|v| v.is_finite() && *v >= 0.0),
                release_date,
                synced_at_ms,
            });
        }
    }

    entries.sort_by(|a, b| a.model_key.cmp(&b.model_key));
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_models_dev_schema() {
        let sample = r#"{
            "anthropic": {
                "models": {
                    "claude-opus-5-5": {
                        "id": "claude-opus-5-5",
                        "name": "Claude Opus 5.5",
                        "release_date": "2026-09-22",
                        "cost": { "input": 4.0, "output": 20.0, "cache_read": 0.2, "cache_write": 5.0 }
                    }
                }
            },
            "google": {
                "models": {
                    "gemini-4-neon": {
                        "id": "gemini-4-neon",
                        "name": "Gemini 4 Neon",
                        "cost": { "input": 1.25, "output": 10.0, "cache_read": 0.125 }
                    }
                }
            }
        }"#;

        let entries = parse_models_dev_json(sample, 1000).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].model_key, "anthropic/claude-opus-5-5");
        assert_eq!(entries[0].cache_write_per_m, Some(5.0));
        assert_eq!(entries[0].release_date.as_deref(), Some("2026-09-22"));
        assert_eq!(entries[1].model_key, "google/gemini-4-neon");
        assert_eq!(entries[1].cache_write_per_m, None);
        assert_eq!(entries[1].release_date, None);
    }
}
