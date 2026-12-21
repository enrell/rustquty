//! Deps collector — checks the dependencies each `Cargo.toml` declares: only allowed packages,
//! no forbidden ones, and none that the package's sources never reference.

use super::policy::policy_collector;
use super::{Collector, CollectorError, CollectorOutput};
use crate::analysis::{Analysis, Dependency, Package};
use crate::config::DepsConfig;
use crate::context::Context;
use crate::layers::crate_ident;
use crate::schema::{CollectorStatus, DepsResult, PolicyViolation};
use std::collections::BTreeSet;
use std::path::PathBuf;

pub struct DepsCollector {
    config: DepsConfig,
}

impl DepsCollector {
    pub fn new() -> Self {
        Self::with_config(DepsConfig::default())
    }

    pub fn with_config(config: DepsConfig) -> Self {
        Self { config }
    }

    fn analyze(&self, ctx: &Context, sources: &[PathBuf]) -> Result<DepsResult, CollectorError> {
        if !self.config.is_configured() {
            return Ok(DepsResult::default());
        }
        let analysis = Analysis::load(ctx, sources).map_err(CollectorError::ExecutionFailed)?;
        let allowed = self.config.allowed.as_deref().map(names);
        let forbidden = names(&self.config.forbidden);
        let ignored = names(&self.config.ignore_unused);

        let mut violations = BTreeSet::new();
        let mut dependencies = 0;
        for (index, package) in analysis.workspace.packages.iter().enumerate() {
            let used = self
                .config
                .deny_unused
                .then(|| referenced_crates(&analysis, index));
            for dep in &package.deps {
                dependencies += 1;
                let name = crate_ident(&dep.package);
                let key = crate_ident(&dep.key);
                let listed = |list: &BTreeSet<String>| list.contains(&name) || list.contains(&key);
                if listed(&forbidden) {
                    let message = format!("`{}` is forbidden by [deps].forbidden", dep.package);
                    violations.insert(violation(package, dep, "deps:forbidden", message));
                } else if allowed.as_ref().is_some_and(|allowed| !listed(allowed))
                    && !is_workspace_member(&analysis, dep)
                {
                    let message = format!(
                        "`{}` is not in [deps].allowed; add it there to accept the dependency",
                        dep.package
                    );
                    violations.insert(violation(package, dep, "deps:not-allowed", message));
                }
                if let Some(used) = &used
                    && !used.contains(&dep.ident)
                    && !listed(&ignored)
                {
                    let message = format!(
                        "`{}` is declared in [{}] but no source file of `{}` references `{}`",
                        dep.key,
                        dep.kind.table(),
                        package.name,
                        dep.ident
                    );
                    violations.insert(violation(package, dep, "deps:unused", message));
                }
            }
        }

        let status = if violations.is_empty() {
            CollectorStatus::Pass
        } else {
            CollectorStatus::Fail
        };
        Ok(DepsResult {
            status,
            manifests: analysis.workspace.packages.len() as u32,
            dependencies,
            violations: violations.into_iter().collect(),
        })
    }
}

/// A path dependency on a package of this workspace is the project's own code: it needs no
/// entry in the allow-list.
fn is_workspace_member(analysis: &Analysis, dep: &Dependency) -> bool {
    dep.path.as_ref().is_some_and(|dir| {
        analysis
            .workspace
            .packages
            .iter()
            .any(|package| &package.dir == dir)
    })
}

fn names(list: &[String]) -> BTreeSet<String> {
    list.iter().map(|name| crate_ident(name)).collect()
}

/// First segment of every path the package's files reference, tests included. A dependency
/// whose name is not among them is not used by the code.
fn referenced_crates(analysis: &Analysis, package: usize) -> BTreeSet<String> {
    analysis
        .files
        .iter()
        .filter(|(file, _)| analysis.workspace.owner(file) == Some(package))
        .flat_map(|(_, refs)| &refs.references)
        .filter_map(|reference| reference.segments.first().cloned())
        .collect()
}

fn violation(
    package: &Package,
    dep: &Dependency,
    rule_id: &str,
    message: String,
) -> PolicyViolation {
    PolicyViolation {
        file: package.manifest.to_string_lossy().into_owned(),
        line: dep.line,
        rule_id: rule_id.to_string(),
        subject: dep.package.clone(),
        layer: None,
        message,
    }
}

policy_collector!(DepsCollector, "deps");

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    fn run(config: DepsConfig, files: &[(&str, &str)]) -> DepsResult {
        let dir = crate::analysis::fixture(files);
        let ctx = Context::new(dir.path().to_path_buf());
        let output = DepsCollector::with_config(config).collect(&ctx).unwrap();
        let mut result: DepsResult = serde_json::from_str(&output.stdout).unwrap();
        result.status = output.status;
        result
    }

    const MANIFEST: &str = concat!(
        "[package]\nname = \"shop\"\n",
        "[dependencies]\n",
        "serde = \"1\"\n",
        "serde-json = \"1\"\n",
        "left-pad = \"1\"\n",
        "pg = { package = \"tokio-postgres\", version = \"0.7\" }\n",
        "[dev-dependencies]\n",
        "tempfile = \"3\"\n",
        "proptest = \"1\"\n",
        "[build-dependencies]\n",
        "cc = \"1\"\n",
    );

    fn project() -> Vec<(&'static str, &'static str)> {
        vec![
            ("Cargo.toml", MANIFEST),
            (
                "src/lib.rs",
                "use serde::Serialize;\nfn f() { serde_json::json!({}); let _: pg::Client; }\n",
            ),
            (
                "tests/api.rs",
                "#[test]\nfn t() { tempfile::tempdir().unwrap(); }\n",
            ),
            ("build.rs", "fn main() { cc::Build::new(); }\n"),
        ]
    }

    fn found(result: &DepsResult) -> Vec<(&str, u32, &str)> {
        result
            .violations
            .iter()
            .map(|v| (v.subject.as_str(), v.line, v.rule_id.as_str()))
            .collect()
    }

    #[test]
    fn unused_dependencies_are_reported_per_table_and_can_be_ignored() {
        let config = DepsConfig {
            deny_unused: true,
            ..DepsConfig::default()
        };
        let result = run(config.clone(), &project());
        assert_eq!(result.status, CollectorStatus::Fail);
        assert_eq!(result.manifests, 1);
        assert_eq!(result.dependencies, 7);
        assert_eq!(
            found(&result),
            [
                ("left-pad", 6, "deps:unused"),
                ("proptest", 10, "deps:unused")
            ]
        );
        assert_eq!(result.violations[0].file, "Cargo.toml");
        assert!(result.violations[1].message.contains("[dev-dependencies]"));

        let ignoring = DepsConfig {
            ignore_unused: strings(&["left_pad", "proptest"]),
            ..config
        };
        assert_eq!(run(ignoring, &project()).status, CollectorStatus::Pass);
    }

    #[test]
    fn allowed_and_forbidden_lists_match_package_names_through_renames() {
        let config = DepsConfig {
            allowed: Some(strings(&[
                "serde",
                "serde_json",
                "tempfile",
                "cc",
                "tokio-postgres",
            ])),
            forbidden: strings(&["tokio-postgres"]),
            ..DepsConfig::default()
        };
        let result = run(config, &project());
        assert_eq!(
            found(&result),
            [
                ("left-pad", 6, "deps:not-allowed"),
                ("tokio-postgres", 7, "deps:forbidden"),
                ("proptest", 10, "deps:not-allowed"),
            ]
        );
    }

    #[test]
    fn each_workspace_member_is_checked_against_its_own_sources() {
        let config = DepsConfig {
            deny_unused: true,
            ..DepsConfig::default()
        };
        let result = run(
            config,
            &[
                ("Cargo.toml", "[workspace]\nmembers = [\"a\", \"b\"]\n"),
                (
                    "a/Cargo.toml",
                    "[package]\nname = \"a\"\n[dependencies]\nserde = \"1\"\n",
                ),
                ("a/src/lib.rs", "pub fn a() {}\n"),
                (
                    "b/Cargo.toml",
                    "[package]\nname = \"b\"\n[dependencies]\nserde = \"1\"\na = { path = \"../a\" }\n",
                ),
                (
                    "b/src/lib.rs",
                    "use serde::Serialize;\npub fn b() { a::a(); }\n",
                ),
            ],
        );
        assert_eq!(result.manifests, 2);
        assert_eq!(found(&result), [("serde", 4, "deps:unused")]);
        assert_eq!(result.violations[0].file, "a/Cargo.toml");
    }

    #[test]
    fn workspace_members_need_no_entry_in_the_allow_list() {
        let config = DepsConfig {
            allowed: Some(strings(&["serde"])),
            ..DepsConfig::default()
        };
        let result = run(
            config,
            &[
                ("Cargo.toml", "[workspace]\nmembers = [\"a\", \"b\"]\n"),
                ("a/Cargo.toml", "[package]\nname = \"a\"\n"),
                ("a/src/lib.rs", "pub fn a() {}\n"),
                (
                    "b/Cargo.toml",
                    concat!(
                        "[package]\nname = \"b\"\n[dependencies]\n",
                        "a = { path = \"../a\" }\n",
                        "outside = { path = \"../../outside\" }\n",
                    ),
                ),
                ("b/src/lib.rs", "pub fn b() { a::a(); outside::run(); }\n"),
            ],
        );
        assert_eq!(found(&result), [("outside", 5, "deps:not-allowed")]);
    }

    #[test]
    fn unconfigured_collector_is_skipped() {
        let result = run(DepsConfig::default(), &project());
        assert_eq!(result.status, CollectorStatus::Skipped);
        assert_eq!(result.dependencies, 0);
    }
}
