//! Registry of all collectors.

use rustquty_core::collector::{
    Collector, architecture::ArchitectureCollector, audit::AuditCollector, clippy::ClippyCollector,
    complexity::ComplexityCollector, coverage::CoverageCollector, deny::DenyCollector,
    deps::DepsCollector, duplicates::DuplicatesCollector, fmt::FmtCollector, hack::HackCollector,
    loc::LocCollector, mutants::MutantsCollector, size::SizeCollector, tests::TestCollector,
};
use rustquty_core::config::{
    ArchitectureConfig, ComplexityConfig, ConfigGateCoverage, DepsConfig, LocConfig, SizeConfig,
    TestsConfig,
};

/// Settings the collectors need at collection time, resolved from `rustquty.toml`.
#[derive(Debug, Clone, Default)]
pub struct CollectorConfigs {
    pub size: Option<SizeConfig>,
    pub complexity: Option<ComplexityConfig>,
    pub loc: Option<LocConfig>,
    pub tests: TestsConfig,
    pub coverage: ConfigGateCoverage,
    pub architecture: ArchitectureConfig,
    pub deps: DepsConfig,
}

pub fn all_collectors(configs: CollectorConfigs) -> Vec<Box<dyn Collector>> {
    vec![
        Box::new(FmtCollector::new()),
        Box::new(ClippyCollector::new()),
        Box::new(TestCollector::with_config(configs.tests)),
        Box::new(CoverageCollector::with_config(configs.coverage)),
        Box::new(DenyCollector::new()),
        Box::new(AuditCollector::new()),
        Box::new(HackCollector::new()),
        Box::new(MutantsCollector::new()),
        Box::new(DuplicatesCollector::new()),
        Box::new(match configs.loc {
            Some(cfg) => LocCollector::with_config(cfg),
            None => LocCollector::new(),
        }),
        Box::new(match configs.size {
            Some(cfg) => SizeCollector::with_config(cfg),
            None => SizeCollector::new(),
        }),
        Box::new(match configs.complexity {
            Some(cfg) => ComplexityCollector::with_config(cfg),
            None => ComplexityCollector::new(),
        }),
        Box::new(ArchitectureCollector::with_config(configs.architecture)),
        Box::new(DepsCollector::with_config(configs.deps)),
    ]
}
