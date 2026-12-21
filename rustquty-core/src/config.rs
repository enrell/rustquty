//! Configuration file parsing (`rustquty.toml`).

use crate::context::CollectorName;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "kebab-case")]
pub struct Config {
    #[serde(default)]
    pub profile: ConfigProfile,
    #[serde(default)]
    pub collectors: ConfigCollectors,
    #[serde(default)]
    pub gate: ConfigGate,
    #[serde(default)]
    pub scan: ConfigScan,
    #[serde(default)]
    pub output: ConfigOutput,
    #[serde(default)]
    pub architecture: ArchitectureConfig,
    #[serde(default)]
    pub deps: DepsConfig,
}

/// Scope of native source analysis, relative to the project root.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "kebab-case")]
pub struct ConfigScan {
    pub respect_gitignore: bool,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
}

impl Default for ConfigScan {
    fn default() -> Self {
        Self {
            respect_gitignore: true,
            include: Vec::new(),
            exclude: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub struct ConfigProfile {
    #[serde(default = "default_profile_default")]
    pub default: String,
}

fn default_profile_default() -> String {
    "full".to_string()
}

impl Default for ConfigProfile {
    fn default() -> Self {
        Self {
            default: default_profile_default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "kebab-case")]
pub struct ConfigCollectors {
    #[serde(default)]
    pub fmt: Option<bool>,
    #[serde(default)]
    pub clippy: Option<bool>,
    #[serde(default)]
    pub tests: Option<bool>,
    #[serde(default)]
    pub coverage: Option<bool>,
    #[serde(default)]
    pub deny: Option<bool>,
    #[serde(default)]
    pub audit: Option<bool>,
    #[serde(default)]
    pub hack: Option<bool>,
    #[serde(default)]
    pub mutants: Option<bool>,
    #[serde(default)]
    pub duplicates: Option<bool>,
    #[serde(default)]
    pub loc: Option<bool>,
    #[serde(default)]
    pub size: Option<bool>,
    #[serde(default)]
    pub complexity: Option<bool>,
    #[serde(default)]
    pub architecture: Option<bool>,
    #[serde(default)]
    pub deps: Option<bool>,
}

impl ConfigCollectors {
    /// Return collectors explicitly set to `false` in `[collectors]`.
    pub fn disabled_collectors(&self) -> Vec<CollectorName> {
        let flags = [
            (self.fmt, CollectorName::Fmt),
            (self.clippy, CollectorName::Clippy),
            (self.tests, CollectorName::Tests),
            (self.coverage, CollectorName::Coverage),
            (self.deny, CollectorName::Deny),
            (self.audit, CollectorName::Audit),
            (self.hack, CollectorName::Hack),
            (self.mutants, CollectorName::Mutants),
            (self.duplicates, CollectorName::Duplicates),
            (self.loc, CollectorName::Loc),
            (self.size, CollectorName::Size),
            (self.complexity, CollectorName::Complexity),
            (self.architecture, CollectorName::Architecture),
            (self.deps, CollectorName::Deps),
        ];
        flags
            .into_iter()
            .filter_map(|(enabled, name)| (enabled == Some(false)).then_some(name))
            .collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "kebab-case")]
pub struct ConfigGate {
    /// Collectors that must run. A skipped one (missing tool, disabled) fails the gate.
    #[serde(default)]
    pub require: Vec<String>,
    #[serde(default)]
    pub coverage: Option<ConfigGateCoverage>,
    #[serde(default)]
    pub tests: Option<TestsConfig>,
    #[serde(default)]
    pub size: Option<SizeConfig>,
    #[serde(default)]
    pub complexity: Option<ComplexityConfig>,
    #[serde(default)]
    pub loc: Option<LocConfig>,
    #[serde(default)]
    pub defaults: Option<ConfigGateDefaults>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "kebab-case")]
pub struct ConfigGateCoverage {
    #[serde(default, alias = "min_line_percent")]
    pub min_line_percent: Option<f64>,
    /// Minimum line coverage every source file must reach on its own.
    #[serde(default, alias = "min_file_line_percent")]
    pub min_file_line_percent: Option<f64>,
}

/// Time budget for the test run, loaded from [gate.tests] in TOML.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct TestsConfig {
    /// Longest a single test may run, in seconds. Needs cargo-nextest for per-test timing.
    #[serde(default, alias = "max_test_seconds")]
    pub max_test_seconds: Option<u64>,
    /// Wall-clock limit for the whole test run, in seconds, not counting the build.
    #[serde(default, alias = "timeout_seconds")]
    pub timeout_seconds: Option<u64>,
}

/// Absolute thresholds based on industry standards (SonarQube, ESLint, DeepSource).
/// When present, these override the ratchet model for the specified metrics.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "kebab-case")]
pub struct ConfigGateDefaults {
    /// Maximum cyclomatic complexity per function (SonarQube default: 15, DeepSource: 10).
    #[serde(default)]
    pub max_cyclomatic_per_function: Option<u32>,
    /// Maximum nesting depth per function (ESLint default: 4, Detekt/ReSharper: 5).
    #[serde(default)]
    pub max_nesting_depth: Option<u32>,
    /// Maximum lines per function (SonarQube default: 80, ESLint: 50, Detekt: 60).
    #[serde(default)]
    pub max_lines_per_function: Option<u32>,
    /// Maximum lines per file (SonarQube default: 1000).
    #[serde(default)]
    pub max_lines_per_file: Option<u32>,
    /// Maximum code lines per file (non-comment, non-blank).
    #[serde(default)]
    pub max_code_lines_per_file: Option<u32>,
    /// Maximum parameters per function (SonarQube default: 7, Detekt: 6, ESLint: 3).
    #[serde(default)]
    pub max_parameters_per_function: Option<u32>,
    /// Minimum line coverage percent (SonarQube default: 80.0).
    #[serde(default)]
    pub min_coverage_percent: Option<f64>,
    /// Maximum duplicate lines (SonarQube default: 3% of new code).
    #[serde(default)]
    pub max_duplicate_lines: Option<u32>,
    /// Maximum clippy warnings.
    #[serde(default)]
    pub max_clippy_warnings: Option<u32>,
    /// Maximum line length in characters (ESLint default: 80, rustfmt default: 120).
    #[serde(default)]
    pub max_line_length: Option<usize>,
}

/// Configuration for the size gate, loaded from [gate.size] in TOML.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "kebab-case")]
pub struct SizeConfig {
    /// Maximum total lines per file.
    #[serde(default, alias = "max_lines_per_file")]
    pub max_lines_per_file: Option<u32>,
    /// Maximum code lines per file (non-comment, non-blank).
    #[serde(default, alias = "max_code_lines_per_file")]
    pub max_code_lines_per_file: Option<u32>,
    /// Maximum lines per function.
    #[serde(default, alias = "max_lines_per_function")]
    pub max_lines_per_function: Option<u32>,
    /// Maximum parameters per function.
    #[serde(default, alias = "max_parameters_per_function")]
    pub max_parameters_per_function: Option<u32>,
}

/// Configuration for the complexity gate, loaded from [gate.complexity] in TOML.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "kebab-case")]
pub struct ComplexityConfig {
    /// Maximum cyclomatic complexity per function.
    #[serde(default, alias = "max_cyclomatic_per_function")]
    pub max_cyclomatic_per_function: Option<u32>,
    /// Maximum nesting depth per function.
    #[serde(default, alias = "max_nesting_depth")]
    pub max_nesting_depth: Option<u32>,
    /// Maximum depth of loops nested inside one function (3 means at most O(n^3) by loops).
    #[serde(default, alias = "max_loop_nesting")]
    pub max_loop_nesting: Option<u32>,
    /// Report functions whose recursion branches on a shrinking counter (exponential growth).
    #[serde(default, alias = "deny_branching_recursion")]
    pub deny_branching_recursion: Option<bool>,
    /// Functions exempt from the branching recursion rule: `name` or `path/file.rs::name`.
    #[serde(default, alias = "allow_branching_recursion")]
    pub allow_branching_recursion: Vec<String>,
}

/// Configuration for the LOC collector.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "kebab-case")]
pub struct LocConfig {
    /// Maximum line length in characters.
    #[serde(default, alias = "max_line_length")]
    pub max_line_length: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "kebab-case")]
pub struct ConfigOutput {
    #[serde(default)]
    pub dir: Option<String>,
    /// Maximum detailed diagnostics per collector in human output. Zero is unlimited.
    #[serde(default)]
    pub max_diagnostics: Option<usize>,
}

/// Architecture rules, loaded from [architecture] in TOML.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default, rename_all = "kebab-case", deny_unknown_fields)]
pub struct ArchitectureConfig {
    /// Layers in match order: a file belongs to the first layer whose `paths` match it.
    pub layers: Vec<LayerConfig>,
    /// Path prefixes no file may reference, such as `std::process` or `openssl`.
    #[serde(alias = "forbidden_imports")]
    pub forbidden_imports: Vec<String>,
    /// Report source files that belong to no layer.
    #[serde(alias = "require_layer")]
    pub require_layer: bool,
    /// Also check test code: `#[cfg(test)]` items, `#[test]` functions, `tests/` and `benches/`.
    #[serde(alias = "include_tests")]
    pub include_tests: bool,
    /// Violations accepted for now. The gate fails above this number. Default: 0.
    #[serde(alias = "max_violations")]
    pub max_violations: u32,
}

impl ArchitectureConfig {
    pub fn is_configured(&self) -> bool {
        !self.layers.is_empty() || !self.forbidden_imports.is_empty()
    }
}

/// One architecture layer: a set of source files and what they may depend on.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct LayerConfig {
    pub name: String,
    /// Project-relative globs, with the same syntax as `[scan]`.
    pub paths: Vec<String>,
    /// Layers this one may depend on. Omitted: any layer. Empty: none.
    #[serde(default, alias = "may_use")]
    pub may_use: Option<Vec<String>>,
    /// External crates this layer may use. Omitted: any crate. Empty: none.
    #[serde(default, alias = "allowed_crates")]
    pub allowed_crates: Option<Vec<String>>,
    /// Path prefixes this layer may not reference, such as `std::fs` or `tokio::net`.
    #[serde(default, alias = "forbidden_imports")]
    pub forbidden_imports: Vec<String>,
}

/// Rules for the dependencies declared in `Cargo.toml`, loaded from [deps] in TOML.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default, rename_all = "kebab-case", deny_unknown_fields)]
pub struct DepsConfig {
    /// When set, every direct dependency must be one of these packages.
    pub allowed: Option<Vec<String>>,
    /// Packages that must not be declared as a direct dependency.
    pub forbidden: Vec<String>,
    /// Report dependencies that no source file of the package references.
    #[serde(alias = "deny_unused")]
    pub deny_unused: bool,
    /// Packages exempt from the unused rule, such as ones linked only for their features.
    #[serde(alias = "ignore_unused")]
    pub ignore_unused: Vec<String>,
    /// Violations accepted for now. The gate fails above this number. Default: 0.
    #[serde(alias = "max_violations")]
    pub max_violations: u32,
}

impl DepsConfig {
    pub fn is_configured(&self) -> bool {
        self.allowed.is_some() || !self.forbidden.is_empty() || self.deny_unused
    }
}

impl Config {
    /// Load `rustquty.toml` from the given directory.
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        Self::parse(&std::fs::read_to_string(path)?)
    }

    /// Parse and validate the text of a `rustquty.toml`.
    pub fn parse(contents: &str) -> anyhow::Result<Self> {
        let config: Config = toml::from_str(contents)?;
        crate::source::validate_scan_config(&config.scan)?;
        config.validate_policies()?;
        Ok(config)
    }

    /// Reject policy sections that would otherwise be ignored without a word.
    fn validate_policies(&self) -> anyhow::Result<()> {
        for name in &self.gate.require {
            if name.parse::<CollectorName>().is_err() {
                anyhow::bail!("invalid gate.require entry {name:?}: unknown collector");
            }
        }
        crate::layers::Rules::compile(&self.architecture).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE_CONFIG: &str = r#"
[profile]
default = "deep"

[collectors]
mutants = false
deny = false

[gate.coverage]
min-line-percent = 80.0

[gate.size]
max-lines-per-file = 500

[output]
dir = "quality"
"#;

    #[test]
    fn test_parse_config_kebab_case() {
        let config: Config = toml::from_str(EXAMPLE_CONFIG).unwrap();
        assert_eq!(config.profile.default, "deep");
        assert_eq!(
            config.collectors.disabled_collectors(),
            vec![CollectorName::Deny, CollectorName::Mutants]
        );
        assert_eq!(
            config.gate.coverage.as_ref().unwrap().min_line_percent,
            Some(80.0)
        );
        assert_eq!(
            config.gate.size.as_ref().unwrap().max_lines_per_file,
            Some(500)
        );
        assert_eq!(config.output.dir.as_deref(), Some("quality"));
    }

    #[test]
    fn test_parse_config_snake_case_aliases() {
        let toml = r#"
[gate.coverage]
min_line_percent = 75.5

[gate.size]
max_lines_per_file = 600
max_parameters_per_function = 5
"#;
        let config: Config = toml::from_str(toml).unwrap();
        assert_eq!(
            config.gate.coverage.as_ref().unwrap().min_line_percent,
            Some(75.5)
        );
        let size = config.gate.size.as_ref().unwrap();
        assert_eq!(size.max_lines_per_file, Some(600));
        assert_eq!(size.max_parameters_per_function, Some(5));
    }

    const POLICY_CONFIG: &str = r#"
[collectors]
deps = false

[gate]
require = ["tests", "coverage"]

[gate.coverage]
min-line-percent = 90.0
min-file-line-percent = 70.0

[gate.tests]
max-test-seconds = 30
timeout_seconds = 600

[gate.complexity]
max-loop-nesting = 3
deny-branching-recursion = true
allow-branching-recursion = ["src/tree.rs::walk"]

[architecture]
forbidden-imports = ["std::process"]
require-layer = true

[[architecture.layers]]
name = "domain"
paths = ["src/domain/**"]
may-use = []
allowed-crates = ["serde"]
forbidden_imports = ["std::fs"]

[[architecture.layers]]
name = "adapters"
paths = ["src/adapters/**"]

[deps]
allowed = ["serde", "tokio"]
forbidden = ["openssl"]
deny-unused = true
ignore-unused = ["openssl-sys"]
"#;

    #[test]
    fn test_parse_policy_sections() {
        let config = Config::parse(POLICY_CONFIG).unwrap();
        assert_eq!(config.gate.require, ["tests", "coverage"]);
        assert_eq!(
            config.collectors.disabled_collectors(),
            vec![CollectorName::Deps]
        );
        let coverage = config.gate.coverage.as_ref().unwrap();
        assert_eq!(coverage.min_file_line_percent, Some(70.0));
        let tests = config.gate.tests.as_ref().unwrap();
        assert_eq!(
            (tests.max_test_seconds, tests.timeout_seconds),
            (Some(30), Some(600))
        );
        let complexity = config.gate.complexity.as_ref().unwrap();
        assert_eq!(complexity.max_loop_nesting, Some(3));
        assert_eq!(complexity.deny_branching_recursion, Some(true));

        let architecture = &config.architecture;
        assert!(architecture.is_configured() && architecture.require_layer);
        assert_eq!(architecture.layers[0].may_use, Some(vec![]));
        assert_eq!(architecture.layers[0].forbidden_imports, ["std::fs"]);
        assert_eq!(architecture.layers[1].may_use, None);
        assert_eq!(architecture.layers[1].allowed_crates, None);

        assert!(config.deps.is_configured() && config.deps.deny_unused);
        assert_eq!(config.deps.allowed.as_deref().unwrap(), ["serde", "tokio"]);
        assert!(!Config::default().architecture.is_configured());
        assert!(!Config::default().deps.is_configured());
    }

    #[test]
    fn test_policy_typos_and_unknown_names_are_rejected() {
        let error = |toml: &str| format!("{:#}", Config::parse(toml).unwrap_err());
        assert!(error("[gate]\nrequire = [\"covrage\"]\n").contains("unknown collector"));
        assert!(error("[deps]\ndeny-unusued = true\n").contains("unknown field"));
        assert!(error("[gate.tests]\ntimeout-secs = 5\n").contains("unknown field"));
        assert!(error("[architecture]\nlayer = []\n").contains("unknown field"));
        assert!(
            error(
                "[[architecture.layers]]\nname = \"a\"\npaths = [\"src/**\"]\nmay-use = [\"b\"]\n"
            )
            .contains("unknown layer")
        );
        assert!(
            error("[[architecture.layers]]\nname = \"a\"\npath = [\"src/**\"]\n")
                .contains("unknown field")
        );
    }
}
