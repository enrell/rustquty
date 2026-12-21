//! Resolves `rustquty.toml` into what the collectors and the gate use.

use crate::collectors::CollectorConfigs;
use rustquty_core::config::{ComplexityConfig, Config, ConfigGate, LocConfig, SizeConfig};
use rustquty_core::context::Profile;
use rustquty_core::gate::GateConfig;

pub struct EffectiveConfig {
    pub collectors: CollectorConfigs,
    pub gate: Option<GateConfig>,
}

/// Whether a scan profile runs the named collector.
pub fn profile_includes(profile: Profile, name: &str) -> bool {
    match profile {
        Profile::Fast => name == "fmt" || name == "clippy",
        Profile::Full => name != "mutants",
        Profile::Deep => true,
    }
}

/// Section values win over `[gate.defaults]`. `[gate].require` only binds the collectors the
/// profile runs, so a `fast` scan is not failed for skipping coverage.
pub fn resolve(config: &Config, profile: Profile) -> EffectiveConfig {
    let gate = &config.gate;
    let size = resolve_size(gate);
    let complexity = resolve_complexity(gate);
    let d = gate.defaults.as_ref();
    let loc = LocConfig {
        max_line_length: gate
            .loc
            .as_ref()
            .and_then(|x| x.max_line_length)
            .or_else(|| d.and_then(|x| x.max_line_length)),
    };
    let coverage = gate.coverage.clone().unwrap_or_default();

    let gate_cfg = GateConfig {
        max_cyclomatic_per_function: complexity.max_cyclomatic_per_function,
        max_nesting_depth: complexity.max_nesting_depth,
        max_lines_per_function: size.max_lines_per_function,
        max_lines_per_file: size.max_lines_per_file,
        max_code_lines_per_file: size.max_code_lines_per_file,
        max_parameters_per_function: size.max_parameters_per_function,
        min_coverage_percent: coverage
            .min_line_percent
            .or_else(|| d.and_then(|x| x.min_coverage_percent)),
        max_duplicate_lines: d.and_then(|x| x.max_duplicate_lines),
        max_clippy_warnings: d.and_then(|x| x.max_clippy_warnings),
        max_line_length: loc.max_line_length,
        max_loop_nesting: complexity.max_loop_nesting,
        deny_branching_recursion: complexity.deny_branching_recursion == Some(true),
        max_architecture_violations: config.architecture.max_violations,
        max_deps_violations: config.deps.max_violations,
        required_collectors: gate
            .require
            .iter()
            .filter(|name| profile_includes(profile, name))
            .cloned()
            .collect(),
    };

    EffectiveConfig {
        collectors: CollectorConfigs {
            size: (size != SizeConfig::default()).then_some(size),
            complexity: (complexity != ComplexityConfig::default()).then_some(complexity),
            loc: (loc != LocConfig::default()).then_some(loc),
            tests: gate.tests.clone().unwrap_or_default(),
            coverage,
            architecture: config.architecture.clone(),
            deps: config.deps.clone(),
        },
        gate: has_overrides(&gate_cfg).then_some(gate_cfg),
    }
}

fn resolve_size(gate: &ConfigGate) -> SizeConfig {
    let d = gate.defaults.as_ref();
    let s = gate.size.as_ref();
    SizeConfig {
        max_lines_per_file: s
            .and_then(|x| x.max_lines_per_file)
            .or_else(|| d.and_then(|x| x.max_lines_per_file)),
        max_code_lines_per_file: s
            .and_then(|x| x.max_code_lines_per_file)
            .or_else(|| d.and_then(|x| x.max_code_lines_per_file)),
        max_lines_per_function: s
            .and_then(|x| x.max_lines_per_function)
            .or_else(|| d.and_then(|x| x.max_lines_per_function)),
        max_parameters_per_function: s
            .and_then(|x| x.max_parameters_per_function)
            .or_else(|| d.and_then(|x| x.max_parameters_per_function)),
    }
}

fn resolve_complexity(gate: &ConfigGate) -> ComplexityConfig {
    let d = gate.defaults.as_ref();
    let c = gate.complexity.clone().unwrap_or_default();
    ComplexityConfig {
        max_cyclomatic_per_function: c
            .max_cyclomatic_per_function
            .or_else(|| d.and_then(|x| x.max_cyclomatic_per_function)),
        max_nesting_depth: c
            .max_nesting_depth
            .or_else(|| d.and_then(|x| x.max_nesting_depth)),
        ..c
    }
}

fn has_overrides(gate: &GateConfig) -> bool {
    gate.max_cyclomatic_per_function.is_some()
        || gate.max_nesting_depth.is_some()
        || gate.max_lines_per_function.is_some()
        || gate.max_lines_per_file.is_some()
        || gate.max_code_lines_per_file.is_some()
        || gate.max_parameters_per_function.is_some()
        || gate.min_coverage_percent.is_some()
        || gate.max_duplicate_lines.is_some()
        || gate.max_clippy_warnings.is_some()
        || gate.max_line_length.is_some()
        || gate.max_loop_nesting.is_some()
        || gate.deny_branching_recursion
        || gate.max_architecture_violations > 0
        || gate.max_deps_violations > 0
        || !gate.required_collectors.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(toml: &str) -> Config {
        Config::parse(toml).unwrap()
    }

    #[test]
    fn sections_override_defaults_and_feed_both_collectors_and_gate() {
        let effective = resolve(
            &config(concat!(
                "[gate.defaults]\nmax-nesting-depth = 5\nmin-coverage-percent = 80.0\n",
                "max-lines-per-file = 1000\n",
                "[gate.coverage]\nmin-line-percent = 90.0\nmin-file-line-percent = 70.0\n",
                "[gate.complexity]\nmax-nesting-depth = 3\nmax-loop-nesting = 2\n",
                "deny-branching-recursion = true\nallow-branching-recursion = [\"walk\"]\n",
                "[gate.tests]\nmax-test-seconds = 30\ntimeout-seconds = 600\n",
                "[architecture]\nmax-violations = 4\n",
                "[deps]\ndeny-unused = true\nmax_violations = 1\n",
            )),
            Profile::Full,
        );
        let gate = effective.gate.unwrap();
        assert_eq!(gate.min_coverage_percent, Some(90.0));
        assert_eq!(gate.max_nesting_depth, Some(3));
        assert_eq!(gate.max_lines_per_file, Some(1000));
        assert_eq!(gate.max_loop_nesting, Some(2));
        assert!(gate.deny_branching_recursion);
        assert_eq!(gate.max_architecture_violations, 4);
        assert_eq!(gate.max_deps_violations, 1);

        let collectors = effective.collectors;
        let complexity = collectors.complexity.unwrap();
        assert_eq!(complexity.max_nesting_depth, Some(3));
        assert_eq!(complexity.allow_branching_recursion, ["walk"]);
        assert_eq!(collectors.coverage.min_file_line_percent, Some(70.0));
        assert_eq!(collectors.tests.max_test_seconds, Some(30));
        assert_eq!(collectors.tests.timeout_seconds, Some(600));
        assert!(collectors.deps.deny_unused);
        assert!(collectors.loc.is_none());
    }

    #[test]
    fn required_collectors_follow_the_profile() {
        let cfg = config("[gate]\nrequire = [\"clippy\", \"coverage\", \"mutants\"]\n");
        let required = |profile| resolve(&cfg, profile).gate.unwrap().required_collectors;
        assert_eq!(required(Profile::Fast), ["clippy"]);
        assert_eq!(required(Profile::Full), ["clippy", "coverage"]);
        assert_eq!(required(Profile::Deep), ["clippy", "coverage", "mutants"]);
        assert!(resolve(&Config::default(), Profile::Full).gate.is_none());
    }
}
