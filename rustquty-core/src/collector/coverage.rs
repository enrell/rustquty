//! Coverage collector — runs `cargo llvm-cov`.

use super::{Collector, CollectorError, CollectorOutput};
use crate::config::ConfigGateCoverage;
use crate::context::Context;
use crate::schema::FileCoverage;
use std::path::Path;
use std::process::Command;

pub struct CoverageCollector {
    config: ConfigGateCoverage,
}

impl CoverageCollector {
    pub fn new() -> Self {
        Self::with_config(ConfigGateCoverage::default())
    }

    pub fn with_config(config: ConfigGateCoverage) -> Self {
        Self { config }
    }

    /// Files under `min-file-line-percent`, lowest first, with project-relative paths.
    fn files_below_minimum(&self, stdout: &str, root: &Path) -> Vec<FileCoverage> {
        let Some(threshold) = self.config.min_file_line_percent else {
            return Vec::new();
        };
        let json = serde_json::from_str::<serde_json::Value>(stdout).unwrap_or_default();
        let files = json["data"][0]["files"].as_array();
        let mut below: Vec<FileCoverage> = files
            .into_iter()
            .flatten()
            .filter_map(|file| {
                let lines = &file["summary"]["lines"];
                let percent = lines["percent"].as_f64()?;
                // A file with no executable line has nothing to cover.
                if lines["count"].as_u64() == Some(0) || percent >= threshold {
                    return None;
                }
                let name = Path::new(file["filename"].as_str()?);
                Some(FileCoverage {
                    file: name
                        .strip_prefix(root)
                        .unwrap_or(name)
                        .to_string_lossy()
                        .into_owned(),
                    line_percent: percent,
                    threshold,
                })
            })
            .collect();
        below.sort_by(|a, b| {
            a.line_percent
                .total_cmp(&b.line_percent)
                .then_with(|| a.file.cmp(&b.file))
        });
        below
    }

    fn parse_json_output(&self, stdout: &str) -> Option<f64> {
        let json = serde_json::from_str::<serde_json::Value>(stdout).ok()?;
        json.get("data")
            .and_then(|v| v.as_array())
            .and_then(|arr| arr.first())
            .and_then(|entry| entry.get("totals"))
            .and_then(|v| v.get("lines"))
            .and_then(|v| v.get("percent"))
            .and_then(|v| v.as_f64())
            .or_else(|| {
                json.get("lines")
                    .and_then(|v| v.get("percent"))
                    .and_then(|v| v.as_f64())
            })
            .or_else(|| {
                json.get("totals")
                    .and_then(|v| v.get("lines"))
                    .and_then(|v| v.get("percent"))
                    .and_then(|v| v.as_f64())
            })
    }
}

impl Collector for CoverageCollector {
    fn name(&self) -> &'static str {
        "coverage"
    }

    fn is_available(&self) -> bool {
        Command::new("cargo")
            .args(["llvm-cov", "--version"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    fn collect(&self, ctx: &Context) -> Result<CollectorOutput, CollectorError> {
        let start = std::time::Instant::now();
        // Isolate the instrumented build in its own target dir. llvm-cov
        // rebuilds with different RUSTFLAGS than clippy/nextest, and in the
        // shared target dir the concurrent collectors evict each other's
        // artifacts mid-build, hard-failing one another (parallel scans).
        let output = Command::new("cargo")
            .args(["llvm-cov", "--json", "--quiet"])
            .current_dir(&ctx.workspace_root)
            .env(
                "CARGO_TARGET_DIR",
                ctx.workspace_root.join("target").join("rustquty-llvm-cov"),
            )
            .output()
            .map_err(|e| CollectorError::IoError(e.to_string()))?;

        let duration_ms = start.elapsed().as_millis() as u64;
        let raw_stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();

        let line_percent = self.parse_json_output(&raw_stdout).unwrap_or(0.0);
        let root = ctx
            .workspace_root
            .canonicalize()
            .unwrap_or_else(|_| ctx.workspace_root.clone());
        let files_below_minimum = self.files_below_minimum(&raw_stdout, &root);
        let status = if !output.status.success() {
            crate::schema::CollectorStatus::Error
        } else if files_below_minimum.is_empty() {
            crate::schema::CollectorStatus::Pass
        } else {
            crate::schema::CollectorStatus::Fail
        };

        let details = serde_json::json!({
            "linePercent": line_percent,
            "filesBelowMinimum": files_below_minimum,
        });

        Ok(CollectorOutput {
            status,
            duration_ms,
            stdout: serde_json::to_string(&details).unwrap_or_default(),
            stderr,
        })
    }
}

impl Default for CoverageCollector {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_llvm_cov_export_format() {
        let collector = CoverageCollector::new();
        let json = concat!(
            r#"{"data":[{"totals":{"lines":{"count":100,"covered":84,"percent":84.0}}}],"#,
            r#""type":"llvm.coverage.json.export"}"#
        );
        assert!((collector.parse_json_output(json).unwrap() - 84.0).abs() < f64::EPSILON);
    }

    #[test]
    fn test_files_below_minimum_are_relative_sorted_and_skip_empty_files() {
        let json = serde_json::json!({
            "data": [{
                "files": [
                    { "filename": "/work/shop/src/a.rs",
                      "summary": { "lines": { "count": 10, "covered": 9, "percent": 90.0 } } },
                    { "filename": "/work/shop/src/b.rs",
                      "summary": { "lines": { "count": 10, "covered": 4, "percent": 40.0 } } },
                    { "filename": "/work/shop/src/c.rs",
                      "summary": { "lines": { "count": 20, "covered": 2, "percent": 10.0 } } },
                    { "filename": "/work/shop/src/empty.rs",
                      "summary": { "lines": { "count": 0, "covered": 0, "percent": 0.0 } } },
                ],
                "totals": { "lines": { "count": 40, "covered": 15, "percent": 37.5 } }
            }]
        })
        .to_string();
        let root = Path::new("/work/shop");

        let collector = CoverageCollector::with_config(ConfigGateCoverage {
            min_file_line_percent: Some(70.0),
            ..ConfigGateCoverage::default()
        });
        let below = collector.files_below_minimum(&json, root);
        let found: Vec<(&str, f64)> = below
            .iter()
            .map(|file| (file.file.as_str(), file.line_percent))
            .collect();
        assert_eq!(found, [("src/c.rs", 10.0), ("src/b.rs", 40.0)]);
        assert_eq!(below[0].threshold, 70.0);

        assert!(
            CoverageCollector::new()
                .files_below_minimum(&json, root)
                .is_empty()
        );
        assert!(collector.files_below_minimum("not json", root).is_empty());
    }

    #[test]
    fn test_parse_json_output() {
        let collector = CoverageCollector::new();
        let json = r#"{"lines":{"percent":87.5}}"#;
        assert!((collector.parse_json_output(json).unwrap() - 87.5).abs() < f64::EPSILON);
    }

    #[test]
    fn test_parse_json_output_alternative_format() {
        let collector = CoverageCollector::new();
        let json = r#"{"totals":{"lines":{"percent":92.3}}}"#;
        assert!((collector.parse_json_output(json).unwrap() - 92.3).abs() < f64::EPSILON);
    }

    #[test]
    fn test_parse_json_output_empty() {
        let collector = CoverageCollector::new();
        assert!(collector.parse_json_output("{}").is_none());
    }

    #[test]
    fn test_parse_json_output_invalid() {
        let collector = CoverageCollector::new();
        assert!(collector.parse_json_output("not json").is_none());
    }
}
