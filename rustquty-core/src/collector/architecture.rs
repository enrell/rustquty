//! Architecture collector — checks which layer each source file belongs to and whether the
//! modules and crates it references are ones that layer may depend on.

use super::policy::policy_collector;
use super::{Collector, CollectorError, CollectorOutput};
use crate::analysis::{Analysis, Reference, Target};
use crate::config::ArchitectureConfig;
use crate::context::Context;
use crate::layers::{Layer, Rules, crate_ident};
use crate::schema::{
    ArchitectureResult, CollectorStatus, CrateUsage, LayerDependency, PolicyViolation,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Default)]
struct Findings {
    violations: BTreeSet<PolicyViolation>,
    layer_edges: BTreeMap<(String, String), (u32, bool)>,
    crate_edges: BTreeMap<(String, String), (u32, bool)>,
}

struct Checker<'a> {
    rules: &'a Rules,
    analysis: &'a Analysis,
    findings: Findings,
}

impl Checker<'_> {
    fn check_file(&mut self, file: &Path, include_tests: bool, require_layer: bool) -> bool {
        let Some(refs) = self.analysis.files.get(file) else {
            return true;
        };
        let test_file = self.analysis.is_test_file(file);
        let layer = self.rules.layer_of(file);
        if layer.is_none() && require_layer && (include_tests || !test_file) {
            let message = "file belongs to no architecture layer; add it to a layer's `paths`";
            let rule_id = "architecture:unassigned-file";
            self.violation(file, 1, rule_id, "", None, message.to_string());
        }
        for reference in &refs.references {
            if include_tests || !(test_file || reference.in_test) {
                let target = self
                    .analysis
                    .workspace
                    .resolve(file, reference, &refs.local_mods);
                self.check_reference(file, layer, reference, target.as_ref());
            }
        }
        layer.is_some()
    }

    fn check_reference(
        &mut self,
        file: &Path,
        layer: Option<&Layer>,
        reference: &Reference,
        target: Option<&Target>,
    ) {
        let written = reference.segments.join("::");
        let mut candidates = vec![reference.segments.clone()];
        if let Some(Target::External { package, .. }) = target {
            // A renamed dependency is matched by its real package name too.
            let mut real = reference.segments.clone();
            real[0] = crate_ident(package);
            candidates.push(real);
        }
        let scopes = [
            (None, self.rules.forbidden.as_slice()),
            (
                layer,
                layer.map_or(&[][..], |layer| layer.forbidden.as_slice()),
            ),
        ];
        for (scope, forbidden) in scopes {
            let hit = forbidden
                .iter()
                .find(|prefix| candidates.iter().any(|path| path.starts_with(prefix)));
            if let Some(prefix) = hit {
                let rule = prefix.join("::");
                let message = match scope {
                    Some(layer) => format!(
                        "`{written}` is forbidden in layer `{}` by `{rule}`",
                        layer.name
                    ),
                    None => format!("`{written}` is forbidden in this project by `{rule}`"),
                };
                let rule_id = "architecture:forbidden-import";
                self.violation(file, reference.line, rule_id, &written, layer, message);
                return;
            }
        }

        let Some(layer) = layer else {
            return;
        };
        match target {
            Some(Target::Internal(target)) => self.check_layer_edge(file, layer, reference, target),
            Some(Target::External { ident, package }) => {
                let allowed = layer.allowed_crates.as_ref().is_none_or(|crates| {
                    crates.contains(ident) || crates.contains(&crate_ident(package))
                });
                bump(
                    &mut self.findings.crate_edges,
                    &layer.name,
                    package,
                    allowed,
                );
                if !allowed {
                    let listed = list(layer.allowed_crates.as_deref().unwrap_or_default());
                    let message = format!(
                        "layer `{}` may not use crate `{package}` (`{written}`); allowed crates: {listed}",
                        layer.name
                    );
                    let rule_id = "architecture:crate-not-allowed";
                    self.violation(
                        file,
                        reference.line,
                        rule_id,
                        &written,
                        Some(layer),
                        message,
                    );
                }
            }
            Some(Target::Builtin) | None => {}
        }
    }

    fn check_layer_edge(
        &mut self,
        file: &Path,
        layer: &Layer,
        reference: &Reference,
        target: &Path,
    ) {
        let Some(target_layer) = self.rules.layer_of(target) else {
            return;
        };
        if target_layer.name == layer.name {
            return;
        }
        let allowed = layer
            .may_use
            .as_ref()
            .is_none_or(|layers| layers.contains(&target_layer.name));
        bump(
            &mut self.findings.layer_edges,
            &layer.name,
            &target_layer.name,
            allowed,
        );
        if !allowed {
            let written = reference.segments.join("::");
            let message = format!(
                "layer `{}` must not depend on layer `{}` (`{written}` is in {}); allowed layers: {}",
                layer.name,
                target_layer.name,
                target.display(),
                list(layer.may_use.as_deref().unwrap_or_default()),
            );
            let rule_id = "architecture:layer-dependency";
            self.violation(
                file,
                reference.line,
                rule_id,
                &written,
                Some(layer),
                message,
            );
        }
    }

    fn violation(
        &mut self,
        file: &Path,
        line: u32,
        rule_id: &str,
        subject: &str,
        layer: Option<&Layer>,
        message: String,
    ) {
        self.findings.violations.insert(PolicyViolation {
            file: file.to_string_lossy().into_owned(),
            line,
            rule_id: rule_id.to_string(),
            subject: subject.to_string(),
            layer: layer.map(|layer| layer.name.clone()),
            message,
        });
    }
}

fn bump(edges: &mut BTreeMap<(String, String), (u32, bool)>, from: &str, to: &str, allowed: bool) {
    let edge = edges
        .entry((from.to_string(), to.to_string()))
        .or_insert((0, allowed));
    edge.0 += 1;
}

fn list(names: &[String]) -> String {
    if names.is_empty() {
        "none".to_string()
    } else {
        names.join(", ")
    }
}

pub struct ArchitectureCollector {
    config: ArchitectureConfig,
}

impl ArchitectureCollector {
    pub fn new() -> Self {
        Self::with_config(ArchitectureConfig::default())
    }

    pub fn with_config(config: ArchitectureConfig) -> Self {
        Self { config }
    }

    fn analyze(
        &self,
        ctx: &Context,
        sources: &[PathBuf],
    ) -> Result<ArchitectureResult, CollectorError> {
        if !self.config.is_configured() {
            return Ok(ArchitectureResult::default());
        }
        let rules = Rules::compile(&self.config)
            .map_err(|error| CollectorError::ExecutionFailed(format!("{error:#}")))?;
        let analysis = Analysis::load(ctx, sources).map_err(CollectorError::ExecutionFailed)?;
        let mut checker = Checker {
            rules: &rules,
            analysis: &analysis,
            findings: Findings::default(),
        };
        let mut unassigned = 0;
        for file in sources {
            let assigned =
                checker.check_file(file, self.config.include_tests, self.config.require_layer);
            unassigned += u32::from(!assigned);
        }

        let findings = checker.findings;
        let status = if findings.violations.is_empty() {
            CollectorStatus::Pass
        } else {
            CollectorStatus::Fail
        };
        Ok(ArchitectureResult {
            status,
            files: sources.len() as u32,
            unassigned_files: unassigned,
            unparsed_files: analysis
                .unparsed
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect(),
            layer_dependencies: findings
                .layer_edges
                .into_iter()
                .map(|((from, to), (references, allowed))| LayerDependency {
                    from,
                    to,
                    references,
                    allowed,
                })
                .collect(),
            crate_usage: findings
                .crate_edges
                .into_iter()
                .map(|((layer, krate), (references, allowed))| CrateUsage {
                    layer,
                    krate,
                    references,
                    allowed,
                })
                .collect(),
            violations: findings.violations.into_iter().collect(),
        })
    }
}

policy_collector!(ArchitectureCollector, "architecture");

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::LayerConfig;

    fn validate(config: &ArchitectureConfig) -> anyhow::Result<()> {
        Rules::compile(config).map(|_| ())
    }

    fn layer(name: &str, paths: &[&str]) -> LayerConfig {
        LayerConfig {
            name: name.to_string(),
            paths: paths.iter().map(|path| path.to_string()).collect(),
            ..LayerConfig::default()
        }
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    /// A hexagonal layout: domain in the middle, application around it, adapters outside.
    fn hexagonal() -> ArchitectureConfig {
        ArchitectureConfig {
            layers: vec![
                LayerConfig {
                    may_use: Some(vec![]),
                    allowed_crates: Some(strings(&["serde"])),
                    forbidden_imports: strings(&["std::fs"]),
                    ..layer("domain", &["src/domain/**"])
                },
                LayerConfig {
                    may_use: Some(strings(&["domain"])),
                    ..layer("application", &["src/application/**"])
                },
                layer("adapters", &["src/adapters/**"]),
            ],
            ..ArchitectureConfig::default()
        }
    }

    fn run(config: ArchitectureConfig, files: &[(&str, &str)]) -> ArchitectureResult {
        let dir = crate::analysis::fixture(files);
        let ctx = Context::new(dir.path().to_path_buf());
        let output = ArchitectureCollector::with_config(config)
            .collect(&ctx)
            .unwrap();
        let mut result: ArchitectureResult = serde_json::from_str(&output.stdout).unwrap();
        result.status = output.status;
        result
    }

    const MANIFEST: &str = concat!(
        "[package]\nname = \"shop\"\n[dependencies]\n",
        "serde = \"1\"\nsqlx = \"0.8\"\npg = { package = \"tokio-postgres\", version = \"0.7\" }\n",
    );

    fn rule_ids(result: &ArchitectureResult) -> Vec<(&str, u32, &str)> {
        result
            .violations
            .iter()
            .map(|v| (v.file.as_str(), v.line, v.rule_id.as_str()))
            .collect()
    }

    #[test]
    fn clean_hexagonal_layout_passes_and_reports_who_uses_what() {
        let result = run(
            hexagonal(),
            &[
                ("Cargo.toml", MANIFEST),
                (
                    "src/lib.rs",
                    "pub mod domain;\npub mod application;\npub mod adapters;\n",
                ),
                (
                    "src/domain/mod.rs",
                    "use serde::Serialize;\npub struct Order;\n",
                ),
                (
                    "src/application/mod.rs",
                    "use crate::domain::Order;\nuse crate::domain::Order as O;\n",
                ),
                (
                    "src/adapters/mod.rs",
                    "use crate::application;\nuse sqlx::Pool;\nuse std::fs;\n",
                ),
            ],
        );
        assert_eq!(result.status, CollectorStatus::Pass);
        assert!(result.violations.is_empty());
        assert_eq!(result.files, 4);
        assert_eq!(result.unassigned_files, 1);
        assert_eq!(
            result.layer_dependencies,
            [
                LayerDependency {
                    from: "adapters".into(),
                    to: "application".into(),
                    references: 1,
                    allowed: true
                },
                LayerDependency {
                    from: "application".into(),
                    to: "domain".into(),
                    references: 2,
                    allowed: true
                },
            ]
        );
        assert_eq!(result.crate_usage.len(), 2);
        assert!(result.crate_usage.iter().all(|usage| usage.allowed));
    }

    #[test]
    fn domain_reaching_outward_breaks_layer_crate_and_import_rules() {
        let result = run(
            hexagonal(),
            &[
                ("Cargo.toml", MANIFEST),
                (
                    "src/lib.rs",
                    "pub mod domain;\npub mod application;\npub mod adapters;\n",
                ),
                (
                    "src/domain/mod.rs",
                    concat!(
                        "use crate::adapters::db::Pool;\n",
                        "use pg::Client;\n",
                        "fn load() { let _ = std::fs::read(\"x\"); }\n",
                        "fn save() { println!(\"{:?}\", crate::application::run()); }\n",
                        "#[cfg(test)]\nmod tests { use crate::adapters::db::Pool; use sqlx::Pool as P; }\n",
                    ),
                ),
                (
                    "src/application/mod.rs",
                    "pub fn run() {}\nuse super::adapters::db;\n",
                ),
                ("src/adapters/mod.rs", "pub mod db;\n"),
                ("src/adapters/db.rs", "pub struct Pool;\n"),
            ],
        );
        assert_eq!(result.status, CollectorStatus::Fail);
        assert_eq!(
            rule_ids(&result),
            [
                ("src/application/mod.rs", 2, "architecture:layer-dependency"),
                ("src/domain/mod.rs", 1, "architecture:layer-dependency"),
                ("src/domain/mod.rs", 2, "architecture:crate-not-allowed"),
                ("src/domain/mod.rs", 3, "architecture:forbidden-import"),
                ("src/domain/mod.rs", 4, "architecture:layer-dependency"),
            ]
        );
        let crate_rule = &result.violations[2];
        assert_eq!(crate_rule.layer.as_deref(), Some("domain"));
        assert_eq!(crate_rule.subject, "pg::Client");
        assert!(crate_rule.message.contains("crate `tokio-postgres`"));
        assert!(crate_rule.message.contains("allowed crates: serde"));
        assert!(result.violations[1].message.contains("src/adapters/db.rs"));
        assert!(
            result.violations[1]
                .message
                .contains("allowed layers: none")
        );
        assert!(
            result
                .layer_dependencies
                .iter()
                .any(|edge| edge.from == "domain" && edge.to == "adapters" && !edge.allowed)
        );
    }

    #[test]
    fn include_tests_and_require_layer_widen_the_check() {
        let files = [
            ("Cargo.toml", MANIFEST),
            (
                "src/lib.rs",
                "pub mod domain;\npub mod adapters;\n#[cfg(test)]\nmod checks;\n",
            ),
            (
                "src/domain/mod.rs",
                "#[cfg(test)]\nmod tests { use crate::adapters::Pool; }\n",
            ),
            ("src/adapters/mod.rs", "pub struct Pool;\n"),
            ("src/checks.rs", ""),
            ("tests/api.rs", "use shop::adapters::Pool;\n"),
        ];
        let relaxed = run(
            ArchitectureConfig {
                require_layer: true,
                ..hexagonal()
            },
            &files,
        );
        assert_eq!(
            rule_ids(&relaxed),
            [("src/lib.rs", 1, "architecture:unassigned-file")]
        );
        assert_eq!(relaxed.unassigned_files, 3);

        let strict = run(
            ArchitectureConfig {
                require_layer: true,
                include_tests: true,
                ..hexagonal()
            },
            &files,
        );
        assert_eq!(
            rule_ids(&strict),
            [
                ("src/checks.rs", 1, "architecture:unassigned-file"),
                ("src/domain/mod.rs", 2, "architecture:layer-dependency"),
                ("src/lib.rs", 1, "architecture:unassigned-file"),
                ("tests/api.rs", 1, "architecture:unassigned-file"),
            ]
        );
    }

    #[test]
    fn project_wide_forbidden_imports_apply_outside_layers_and_across_crates() {
        let config = ArchitectureConfig {
            layers: vec![
                LayerConfig {
                    may_use: Some(vec![]),
                    ..layer("core", &["core/**"])
                },
                LayerConfig {
                    may_use: Some(strings(&["core"])),
                    ..layer("cli", &["cli/**"])
                },
            ],
            forbidden_imports: strings(&["std::process", "tokio-postgres"]),
            ..ArchitectureConfig::default()
        };
        let result = run(
            config,
            &[
                ("Cargo.toml", "[workspace]\nmembers = [\"core\", \"cli\"]\n"),
                (
                    "core/Cargo.toml",
                    "[package]\nname = \"shop-core\"\n[dependencies]\nshop-cli = { path = \"../cli\" }\n",
                ),
                (
                    "core/src/lib.rs",
                    "pub mod model;\nuse shop_cli::args::Args;\n",
                ),
                ("core/src/model.rs", "pub struct Order;\n"),
                (
                    "cli/Cargo.toml",
                    concat!(
                        "[package]\nname = \"shop-cli\"\n[dependencies]\n",
                        "shop-core = { path = \"../core\" }\n",
                        "pg = { package = \"tokio-postgres\", version = \"0.7\" }\n",
                    ),
                ),
                (
                    "cli/src/lib.rs",
                    "pub mod args;\nuse shop_core::model::Order;\n",
                ),
                ("cli/src/args.rs", "pub struct Args;\nuse pg::Client;\n"),
                ("xtask/run.rs", "use std::process::Command;\n"),
            ],
        );
        assert_eq!(
            rule_ids(&result),
            [
                ("cli/src/args.rs", 2, "architecture:forbidden-import"),
                ("core/src/lib.rs", 2, "architecture:layer-dependency"),
                ("xtask/run.rs", 1, "architecture:forbidden-import"),
            ]
        );
        assert!(result.violations[0].message.contains("by `tokio_postgres`"));
        assert_eq!(result.violations[2].layer, None);
    }

    #[test]
    fn unconfigured_collector_is_skipped_and_unparsed_files_are_listed() {
        let files = [
            ("src/lib.rs", "fn ok() {}\n"),
            ("src/broken.rs", "fn broken( {\n"),
        ];
        let skipped = run(ArchitectureConfig::default(), &files);
        assert_eq!(skipped.status, CollectorStatus::Skipped);
        assert_eq!(skipped.files, 0);

        let config = ArchitectureConfig {
            layers: vec![layer("all", &["src/**"])],
            ..ArchitectureConfig::default()
        };
        let result = run(config, &files);
        assert_eq!(result.status, CollectorStatus::Pass);
        assert_eq!(result.unparsed_files, ["src/broken.rs"]);
    }

    #[test]
    fn config_mistakes_are_rejected() {
        let invalid = |config: ArchitectureConfig| validate(&config).unwrap_err().to_string();
        let with_layers = |layers| ArchitectureConfig {
            layers,
            ..ArchitectureConfig::default()
        };
        assert!(invalid(with_layers(vec![layer("a", &[])])).contains("has no paths"));
        assert!(invalid(with_layers(vec![layer("", &["src/**"])])).contains("empty name"));
        assert!(
            invalid(with_layers(vec![
                layer("a", &["x/**"]),
                layer("a", &["y/**"])
            ]))
            .contains("defined twice")
        );
        assert!(invalid(with_layers(vec![layer("a", &["[bad"])])).contains("invalid path glob"));
        let unknown = LayerConfig {
            may_use: Some(strings(&["ghost"])),
            ..layer("a", &["src/**"])
        };
        assert!(invalid(with_layers(vec![unknown])).contains("unknown layer \"ghost\""));
        let bad_import = ArchitectureConfig {
            forbidden_imports: strings(&["std::"]),
            ..ArchitectureConfig::default()
        };
        assert!(invalid(bad_import).contains("forbidden-imports"));
        assert!(validate(&hexagonal()).is_ok());
    }
}
