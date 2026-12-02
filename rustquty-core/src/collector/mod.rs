//! Collector framework and trait definition.

pub mod audit;
pub mod clippy;
pub mod complexity;
pub mod coverage;
pub mod deny;
pub mod duplicates;
pub mod fmt;
pub mod hack;
pub mod loc;
pub mod mutants;
pub mod size;
pub mod tests;

use crate::config::ConfigScan;
use crate::context::Context;
use crate::schema::{
    AuditResult, ClippyLint, ClippyResult, CollectorStatus, ComplexityResult, CoverageResult,
    DenyResult, DuplicateBlock, DuplicateOccurrence, DuplicatesResult, FmtResult, HackResult,
    LocResult, LongLineDetail, MetricsSummary, MutantsResult, ProjectInfo, SizeResult, TestResult,
};
use crate::source::discover_rust_sources;
use rayon::prelude::*;
use std::path::{Path, PathBuf};

pub trait Collector: Send + Sync {
    fn name(&self) -> &'static str;
    fn is_available(&self) -> bool;
    fn collect(&self, ctx: &Context) -> Result<CollectorOutput, CollectorError>;

    /// Whether this collector needs the shared native source scope.
    fn requires_source_files(&self) -> bool {
        false
    }

    /// Collect metrics from source paths relative to `ctx.workspace_root`.
    fn collect_with_sources(
        &self,
        ctx: &Context,
        _sources: &[PathBuf],
    ) -> Result<CollectorOutput, CollectorError> {
        self.collect(ctx)
    }
}

#[derive(Debug, Clone)]
pub struct CollectorOutput {
    pub status: CollectorStatus,
    pub duration_ms: u64,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, thiserror::Error)]
pub enum CollectorError {
    #[error("collector not available: {0}")]
    NotAvailable(String),
    #[error("execution failed: {0}")]
    ExecutionFailed(String),
    #[error("parse error: {0}")]
    ParseError(String),
    #[error("I/O error: {0}")]
    IoError(String),
}

fn collect_native_source(
    collector: &impl Collector,
    ctx: &Context,
) -> Result<CollectorOutput, CollectorError> {
    let sources = analysis_sources(ctx, &ConfigScan::default()).map_err(discovery_error)?;
    collector.collect_with_sources(ctx, &sources)
}

fn discovery_error(error: anyhow::Error) -> CollectorError {
    CollectorError::IoError(format!("{error:#}"))
}

fn analysis_sources(ctx: &Context, scan: &ConfigScan) -> anyhow::Result<Vec<PathBuf>> {
    let sources = discover_rust_sources(ctx, scan)?;
    if sources.is_empty() {
        anyhow::bail!(
            "no Rust source files discovered in {}; check [scan] and ignore rules",
            ctx.workspace_root.display()
        );
    }
    Ok(sources)
}

fn read_rust_source(ctx: &Context, relative_path: &Path) -> Result<String, CollectorError> {
    let path = ctx.workspace_root.join(relative_path);
    std::fs::read_to_string(&path).map_err(|error| {
        CollectorError::IoError(format!("cannot read {}: {error}", path.display()))
    })
}

pub struct MockCollector {
    pub name_val: &'static str,
    pub available: bool,
    pub output: CollectorOutput,
}

impl Collector for MockCollector {
    fn name(&self) -> &'static str {
        self.name_val
    }

    fn is_available(&self) -> bool {
        self.available
    }

    fn collect(&self, _ctx: &Context) -> Result<CollectorOutput, CollectorError> {
        Ok(self.output.clone())
    }
}

/// Execute collectors and return raw results.
///
/// Uses the default scan scope. Discovery failures are reported on the native collectors.
pub fn execute_collectors<'a>(
    collectors: &'a [Box<dyn Collector>],
    ctx: &Context,
    parallel: bool,
) -> Vec<(&'a str, CollectorOutput)> {
    let enabled = enabled_collectors(collectors, ctx);
    let sources = shared_sources(&enabled, ctx, &ConfigScan::default());
    run_enabled_collectors(&enabled, ctx, parallel, sources.as_deref())
}

/// Execute enabled, available collectors with one shared source discovery pass.
/// Returns an error for incomplete native source analysis, including an empty source scope.
pub fn execute_collectors_with_scan<'a>(
    collectors: &'a [Box<dyn Collector>],
    ctx: &Context,
    parallel: bool,
    scan: &ConfigScan,
) -> anyhow::Result<Vec<(&'a str, CollectorOutput)>> {
    let enabled = enabled_collectors(collectors, ctx);
    let sources = shared_sources(&enabled, ctx, scan)?;
    let results = run_enabled_collectors(&enabled, ctx, parallel, Ok(&sources));
    for (collector, (name, output)) in enabled.iter().zip(&results) {
        if collector.requires_source_files() && output.status == CollectorStatus::Error {
            anyhow::bail!("{name} collector failed: {}", output.stderr);
        }
    }
    Ok(results)
}

fn enabled_collectors<'a>(
    collectors: &'a [Box<dyn Collector>],
    ctx: &Context,
) -> Vec<&'a dyn Collector> {
    collectors
        .iter()
        .map(Box::as_ref)
        .filter(|collector| {
            let name = collector.name().to_ascii_lowercase();
            !ctx.disabled_collectors
                .iter()
                .any(|disabled| disabled.to_string() == name)
                && collector.is_available()
        })
        .collect()
}

fn shared_sources(
    collectors: &[&dyn Collector],
    ctx: &Context,
    scan: &ConfigScan,
) -> anyhow::Result<Vec<PathBuf>> {
    if collectors
        .iter()
        .any(|collector| collector.requires_source_files())
    {
        analysis_sources(ctx, scan)
    } else {
        Ok(Vec::new())
    }
}

fn run_enabled_collectors<'a>(
    collectors: &[&'a dyn Collector],
    ctx: &Context,
    parallel: bool,
    sources: Result<&[PathBuf], &anyhow::Error>,
) -> Vec<(&'a str, CollectorOutput)> {
    let run = |&collector: &&'a dyn Collector| {
        let result = if collector.requires_source_files() {
            match sources {
                Ok(sources) => collector.collect_with_sources(ctx, sources),
                Err(error) => Err(CollectorError::IoError(format!("{error:#}"))),
            }
        } else {
            collector.collect(ctx)
        };
        let output = result.unwrap_or_else(|error| CollectorOutput {
            status: CollectorStatus::Error,
            duration_ms: 0,
            stdout: String::new(),
            stderr: error.to_string(),
        });
        (collector.name(), output)
    };
    if parallel {
        collectors.par_iter().map(run).collect()
    } else {
        collectors.iter().map(run).collect()
    }
}

/// Assemble collector results into a MetricsSummary.
///
/// Parses the JSON stdout of each collector to populate detailed metrics.
pub fn assemble_results(
    results: &[(&str, CollectorOutput)],
    project_name: &str,
    rust_edition: &str,
    workspace_root: &str,
) -> MetricsSummary {
    let mut fmt_result = FmtResult {
        status: CollectorStatus::Skipped,
        details: Default::default(),
    };
    let mut clippy_result = ClippyResult {
        status: CollectorStatus::Skipped,
        warning_count: 0,
        details: vec![],
    };
    let mut test_result = TestResult {
        status: CollectorStatus::Skipped,
        passed: 0,
        failed: 0,
        ignored: 0,
        runner: None,
    };
    let mut coverage_result = CoverageResult {
        status: CollectorStatus::Skipped,
        line_percent: 0.0,
    };
    let mut deny_result = DenyResult {
        status: CollectorStatus::Skipped,
        banned_count: 0,
        license_violations: 0,
    };
    let mut audit_result = AuditResult {
        status: CollectorStatus::Skipped,
        vulnerability_count: 0,
        critical_count: 0,
    };
    let mut hack_result = HackResult {
        status: CollectorStatus::Skipped,
        feature_combinations_tested: 0,
    };
    let mut mutants_result = MutantsResult {
        status: CollectorStatus::Skipped,
        mutation_score: 0.0,
        caught: 0,
        missed: 0,
    };
    let mut duplicates_result = DuplicatesResult {
        status: CollectorStatus::Skipped,
        total_lines: 0,
        duplicate_lines: 0,
        files_with_duplicates: 0,
        duplicate_files: vec![],
        duplicate_blocks: vec![],
        duplicate_blocks_omitted: 0,
    };
    let mut loc_result = LocResult {
        status: CollectorStatus::Skipped,
        total_lines: 0,
        code_lines: 0,
        comment_lines: 0,
        blank_lines: 0,
        long_lines: 0,
        max_line_length_found: 0,
        max_line_length_allowed: 0,
        files: 0,
        files_with_long_lines: 0,
        long_line_files: vec![],
        long_line_details: vec![],
        long_line_details_omitted: 0,
    };
    let mut size_result = SizeResult {
        status: CollectorStatus::Skipped,
        files: 0,
        max_lines_per_file: 0,
        max_code_lines_per_file: 0,
        max_lines_per_function: 0,
        max_parameters_per_function: 0,
        violations: vec![],
    };
    let mut complexity_result = ComplexityResult {
        status: CollectorStatus::Skipped,
        functions: 0,
        max_cyclomatic_complexity: 0,
        max_nesting_depth: 0,
        complex_functions: 0,
        violations: vec![],
    };

    for (name, output) in results {
        let details = serde_json::from_str::<serde_json::Value>(&output.stdout).ok();
        match *name {
            "fmt" => fmt_result.status.clone_from(&output.status),
            "clippy" => {
                if let Some(ref d) = details {
                    clippy_result.warning_count = d["warningCount"].as_u64().unwrap_or(0) as u32;
                    if let Some(arr) = d["details"].as_array() {
                        clippy_result.details = arr
                            .iter()
                            .map(|v| ClippyLint {
                                code: v["code"].as_str().unwrap_or("").to_string(),
                                message: v["message"].as_str().unwrap_or("").to_string(),
                                file: v["file"].as_str().map(String::from),
                                line: v["line"].as_u64().map(|v| v as u32),
                            })
                            .collect();
                    }
                }
                clippy_result.status.clone_from(&output.status);
            }
            "tests" => {
                if let Some(ref d) = details {
                    test_result.passed = d["passed"].as_u64().unwrap_or(0) as u32;
                    test_result.failed = d["failed"].as_u64().unwrap_or(0) as u32;
                    test_result.ignored = d["ignored"].as_u64().unwrap_or(0) as u32;
                    test_result.runner = d["runner"].as_str().map(String::from);
                }
                test_result.status.clone_from(&output.status);
            }
            "coverage" => {
                if let Some(ref d) = details {
                    coverage_result.line_percent = d["linePercent"].as_f64().unwrap_or(0.0);
                }
                coverage_result.status.clone_from(&output.status);
            }
            "deny" => {
                if let Some(ref d) = details {
                    deny_result.banned_count = d["bannedCount"].as_u64().unwrap_or(0) as u32;
                    deny_result.license_violations =
                        d["licenseViolations"].as_u64().unwrap_or(0) as u32;
                }
                deny_result.status.clone_from(&output.status);
            }
            "audit" => {
                if let Some(ref d) = details {
                    audit_result.vulnerability_count =
                        d["vulnerabilityCount"].as_u64().unwrap_or(0) as u32;
                    audit_result.critical_count = d["criticalCount"].as_u64().unwrap_or(0) as u32;
                }
                audit_result.status.clone_from(&output.status);
            }
            "hack" => {
                if let Some(ref d) = details {
                    hack_result.feature_combinations_tested =
                        d["featureCombinationsTested"].as_u64().unwrap_or(0) as u32;
                }
                hack_result.status.clone_from(&output.status);
            }
            "mutants" => mutants_result.status.clone_from(&output.status),
            "duplicates" => {
                if let Some(ref d) = details {
                    duplicates_result.total_lines = d["totalLines"].as_u64().unwrap_or(0) as u32;
                    duplicates_result.duplicate_lines =
                        d["duplicateLines"].as_u64().unwrap_or(0) as u32;
                    duplicates_result.files_with_duplicates =
                        d["filesWithDuplicates"].as_u64().unwrap_or(0) as u32;
                    if let Some(arr) = d["duplicateFiles"].as_array() {
                        duplicates_result.duplicate_files = arr
                            .iter()
                            .filter_map(|v| v.as_str().map(String::from))
                            .collect();
                    }
                    if let Some(arr) = d["duplicateBlocks"].as_array() {
                        duplicates_result.duplicate_blocks = arr
                            .iter()
                            .map(|block| DuplicateBlock {
                                lines: block["lines"].as_u64().unwrap_or(0) as u32,
                                tokens: block["tokens"].as_u64().unwrap_or(0) as u32,
                                occurrences: block["occurrences"]
                                    .as_array()
                                    .map(|occurrences| {
                                        occurrences
                                            .iter()
                                            .map(|occ| DuplicateOccurrence {
                                                file: occ["file"]
                                                    .as_str()
                                                    .unwrap_or("")
                                                    .to_string(),
                                                start_line: occ["startLine"].as_u64().unwrap_or(0)
                                                    as u32,
                                                end_line: occ["endLine"].as_u64().unwrap_or(0)
                                                    as u32,
                                            })
                                            .collect()
                                    })
                                    .unwrap_or_default(),
                            })
                            .collect();
                    }
                    duplicates_result.duplicate_blocks_omitted =
                        d["duplicateBlocksOmitted"].as_u64().unwrap_or(0) as u32;
                }
                duplicates_result.status.clone_from(&output.status);
            }
            "loc" => {
                if let Some(ref d) = details {
                    loc_result.total_lines = d["totalLines"].as_u64().unwrap_or(0) as u32;
                    loc_result.code_lines = d["codeLines"].as_u64().unwrap_or(0) as u32;
                    loc_result.comment_lines = d["commentLines"].as_u64().unwrap_or(0) as u32;
                    loc_result.blank_lines = d["blankLines"].as_u64().unwrap_or(0) as u32;
                    loc_result.long_lines = d["longLines"].as_u64().unwrap_or(0) as u32;
                    loc_result.max_line_length_found =
                        d["maxLineLengthFound"].as_u64().unwrap_or(0) as usize;
                    loc_result.max_line_length_allowed =
                        d["maxLineLengthAllowed"].as_u64().unwrap_or(0) as usize;
                    loc_result.files = d["files"].as_u64().unwrap_or(0) as u32;
                    loc_result.files_with_long_lines =
                        d["filesWithLongLines"].as_u64().unwrap_or(0) as u32;
                    if let Some(arr) = d["longLineFiles"].as_array() {
                        loc_result.long_line_files = arr
                            .iter()
                            .filter_map(|v| v.as_str().map(String::from))
                            .collect();
                    }
                    if let Some(arr) = d["longLineDetails"].as_array() {
                        loc_result.long_line_details = arr
                            .iter()
                            .map(|detail| LongLineDetail {
                                file: detail["file"].as_str().unwrap_or("").to_string(),
                                line: detail["line"].as_u64().unwrap_or(0) as u32,
                                length: detail["length"].as_u64().unwrap_or(0) as usize,
                                threshold: detail["threshold"].as_u64().unwrap_or(0) as usize,
                            })
                            .collect();
                    }
                    loc_result.long_line_details_omitted =
                        d["longLineDetailsOmitted"].as_u64().unwrap_or(0) as u32;
                }
                loc_result.status.clone_from(&output.status);
            }
            "size" => {
                if let Some(ref d) = details {
                    size_result.files = d["files"].as_u64().unwrap_or(0) as u32;
                    size_result.max_lines_per_file =
                        d["maxLinesPerFile"].as_u64().unwrap_or(0) as u32;
                    size_result.max_code_lines_per_file =
                        d["maxCodeLinesPerFile"].as_u64().unwrap_or(0) as u32;
                    size_result.max_lines_per_function =
                        d["maxLinesPerFunction"].as_u64().unwrap_or(0) as u32;
                    size_result.max_parameters_per_function =
                        d["maxParametersPerFunction"].as_u64().unwrap_or(0) as u32;
                    if let Some(arr) = d["violations"].as_array() {
                        size_result.violations = arr
                            .iter()
                            .map(|v| crate::schema::SizeViolation {
                                rule_id: v["ruleId"].as_str().unwrap_or("").to_string(),
                                file: v["file"].as_str().unwrap_or("").to_string(),
                                line: v["line"].as_u64().unwrap_or(0) as u32,
                                function: v["function"].as_str().map(String::from),
                                message: v["message"].as_str().unwrap_or("").to_string(),
                                actual: v["actual"].as_u64().unwrap_or(0) as u32,
                                threshold: v["threshold"].as_u64().unwrap_or(0) as u32,
                                severity: v["severity"].as_str().unwrap_or("").to_string(),
                            })
                            .collect();
                    }
                }
                size_result.status.clone_from(&output.status);
            }
            "complexity" => {
                if let Some(ref d) = details {
                    complexity_result.functions = d["functions"].as_u64().unwrap_or(0) as u32;
                    complexity_result.max_cyclomatic_complexity =
                        d["maxCyclomaticComplexity"].as_u64().unwrap_or(0) as u32;
                    complexity_result.max_nesting_depth =
                        d["maxNestingDepth"].as_u64().unwrap_or(0) as u32;
                    complexity_result.complex_functions =
                        d["complexFunctions"].as_u64().unwrap_or(0) as u32;
                    if let Some(arr) = d["violations"].as_array() {
                        complexity_result.violations = arr
                            .iter()
                            .map(|v| crate::schema::ComplexityViolation {
                                rule_id: v["ruleId"].as_str().unwrap_or("").to_string(),
                                file: v["file"].as_str().unwrap_or("").to_string(),
                                line: v["line"].as_u64().unwrap_or(0) as u32,
                                function: v["function"].as_str().map(String::from),
                                message: v["message"].as_str().unwrap_or("").to_string(),
                                actual: v["actual"].as_u64().unwrap_or(0) as u32,
                                threshold: v["threshold"].as_u64().unwrap_or(0) as u32,
                                severity: v["severity"].as_str().unwrap_or("").to_string(),
                            })
                            .collect();
                    }
                }
                complexity_result.status.clone_from(&output.status);
            }
            _ => {}
        }
    }

    MetricsSummary {
        schema_version: "1".to_string(),
        generated_at: crate::util::chrono_now(),
        rustquty_version: env!("CARGO_PKG_VERSION").to_string(),
        project: ProjectInfo {
            name: project_name.to_string(),
            rust_edition: rust_edition.to_string(),
            workspace_root: workspace_root.to_string(),
        },
        collectors: crate::schema::CollectorsSummary {
            fmt: fmt_result,
            clippy: clippy_result,
            tests: test_result,
            coverage: coverage_result,
            deny: deny_result,
            audit: audit_result,
            hack: hack_result,
            mutants: mutants_result,
            duplicates: duplicates_result,
            loc: loc_result,
            size: size_result,
            complexity: complexity_result,
        },
    }
}

/// Execute collectors and assemble results into a MetricsSummary.
///
/// Convenience function that calls [`execute_collectors`] then [`assemble_results`].
pub fn run_collectors(
    collectors: &[Box<dyn Collector>],
    ctx: &Context,
    parallel: bool,
) -> MetricsSummary {
    let results = execute_collectors(collectors, ctx, parallel);
    let project_name = ctx
        .workspace_root
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "unknown".to_string());
    assemble_results(
        &results,
        &project_name,
        "2021",
        &ctx.workspace_root.to_string_lossy(),
    )
}

#[cfg(test)]
mod collector_tests {
    use super::*;

    #[test]
    fn test_mock_collector() {
        let mock = MockCollector {
            name_val: "test",
            available: true,
            output: CollectorOutput {
                status: CollectorStatus::Pass,
                duration_ms: 10,
                stdout: String::new(),
                stderr: String::new(),
            },
        };
        assert_eq!(mock.name(), "test");
        assert!(mock.is_available());
    }

    #[test]
    fn test_assemble_results_preserves_loc_and_duplicate_detail_fields() {
        let duplicates = CollectorOutput {
            status: CollectorStatus::Fail,
            duration_ms: 1,
            stdout: serde_json::json!({
                "totalLines": 20,
                "duplicateLines": 12,
                "filesWithDuplicates": 2,
                "duplicateFiles": ["src/a.rs", "src/b.rs"],
                "duplicateBlocks": [{
                    "lines": 6,
                    "tokens": 100,
                    "occurrences": [
                        { "file": "src/a.rs", "startLine": 1, "endLine": 6 },
                        { "file": "src/b.rs", "startLine": 1, "endLine": 6 }
                    ]
                }],
                "duplicateBlocksOmitted": 3
            })
            .to_string(),
            stderr: String::new(),
        };
        let loc = CollectorOutput {
            status: CollectorStatus::Fail,
            duration_ms: 1,
            stdout: serde_json::json!({
                "totalLines": 20,
                "codeLines": 18,
                "commentLines": 1,
                "blankLines": 1,
                "longLines": 2,
                "maxLineLengthFound": 140,
                "maxLineLengthAllowed": 120,
                "files": 2,
                "filesWithLongLines": 1,
                "longLineFiles": ["src/a.rs"],
                "longLineDetails": [
                    { "file": "src/a.rs", "line": 10, "length": 140, "threshold": 120 }
                ],
                "longLineDetailsOmitted": 1
            })
            .to_string(),
            stderr: String::new(),
        };

        let summary = assemble_results(
            &[("duplicates", duplicates), ("loc", loc)],
            "project",
            "2024",
            "/tmp/project",
        );

        assert_eq!(summary.collectors.duplicates.duplicate_files.len(), 2);
        assert_eq!(summary.collectors.duplicates.duplicate_blocks.len(), 1);
        assert_eq!(summary.collectors.duplicates.duplicate_blocks_omitted, 3);
        assert_eq!(summary.collectors.loc.max_line_length_allowed, 120);
        assert_eq!(summary.collectors.loc.files_with_long_lines, 1);
        assert_eq!(summary.collectors.loc.long_line_files, vec!["src/a.rs"]);
        assert_eq!(summary.collectors.loc.long_line_details.len(), 1);
        assert_eq!(summary.collectors.loc.long_line_details_omitted, 1);
    }
}
