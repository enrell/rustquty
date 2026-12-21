//! Shared plumbing of the policy collectors (architecture and deps): native source collectors
//! that print their whole result, which is read back as one value.

use super::{CollectorError, CollectorOutput};
use crate::schema::CollectorStatus;
use serde_json::Value;

/// `Collector` for a policy collector: a native source collector that prints its whole result,
/// built by an `analyze(ctx, sources)` method.
macro_rules! policy_collector {
    ($collector:ty, $name:literal) => {
        impl Collector for $collector {
            fn name(&self) -> &'static str {
                $name
            }

            fn is_available(&self) -> bool {
                true
            }

            fn collect(&self, ctx: &Context) -> Result<CollectorOutput, CollectorError> {
                $crate::collector::collect_native_source(self, ctx)
            }

            fn requires_source_files(&self) -> bool {
                true
            }

            fn collect_with_sources(
                &self,
                ctx: &Context,
                sources: &[PathBuf],
            ) -> Result<CollectorOutput, CollectorError> {
                let start = std::time::Instant::now();
                let result = self.analyze(ctx, sources)?;
                $crate::collector::policy::output(result.status.clone(), &result, start)
            }
        }

        impl Default for $collector {
            fn default() -> Self {
                Self::new()
            }
        }
    };
}
pub(crate) use policy_collector;

/// Output of a policy collector: the whole result as JSON, read back by `assemble_results`.
pub(super) fn output(
    status: CollectorStatus,
    result: &impl serde::Serialize,
    start: std::time::Instant,
) -> Result<CollectorOutput, CollectorError> {
    let stdout = serde_json::to_string(result)
        .map_err(|error| CollectorError::ParseError(error.to_string()))?;
    Ok(CollectorOutput {
        status,
        duration_ms: start.elapsed().as_millis() as u64,
        stdout,
        stderr: String::new(),
    })
}

/// A policy collector prints its whole result, so it is read back as one value.
pub(super) fn apply<T: serde::de::DeserializeOwned>(
    res: &mut T,
    details: Option<&Value>,
    status_of: impl Fn(&mut T) -> &mut CollectorStatus,
    status: &CollectorStatus,
) {
    if let Some(parsed) = details.and_then(|d| serde_json::from_value::<T>(d.clone()).ok()) {
        *res = parsed;
    }
    status_of(res).clone_from(status);
}
