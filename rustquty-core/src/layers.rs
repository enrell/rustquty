//! The `[architecture]` rules of `rustquty.toml`, compiled for matching.

use crate::config::{ArchitectureConfig, LayerConfig};
use crate::source::build_glob;
use globset::{GlobSet, GlobSetBuilder};
use std::path::Path;

/// The name a package has in source code: `tokio-postgres` is written `tokio_postgres`.
pub(crate) fn crate_ident(name: &str) -> String {
    name.replace('-', "_")
}

/// One `[[architecture.layers]]` entry, ready to match files and references.
pub(crate) struct Layer {
    pub name: String,
    pub paths: GlobSet,
    pub may_use: Option<Vec<String>>,
    /// Crate identifiers, as written in source (`tokio_postgres`).
    pub allowed_crates: Option<Vec<String>>,
    /// Forbidden path prefixes, one list of segments each.
    pub forbidden: Vec<Vec<String>>,
}

pub(crate) struct Rules {
    pub layers: Vec<Layer>,
    pub forbidden: Vec<Vec<String>>,
}

impl Rules {
    /// Fails on a mistake that would make a rule match nothing: a layer without a name or
    /// paths, a duplicate, an unknown `may-use` layer, a glob or import that does not parse.
    pub(crate) fn compile(config: &ArchitectureConfig) -> anyhow::Result<Self> {
        let names: Vec<&str> = config
            .layers
            .iter()
            .map(|layer| layer.name.as_str())
            .collect();
        let mut layers = Vec::new();
        for (index, layer) in config.layers.iter().enumerate() {
            if layer.name.is_empty() {
                anyhow::bail!("architecture.layers[{index}] has an empty name");
            }
            if names[..index].contains(&layer.name.as_str()) {
                anyhow::bail!("architecture layer {:?} is defined twice", layer.name);
            }
            for used in layer.may_use.iter().flatten() {
                if !names.contains(&used.as_str()) {
                    anyhow::bail!(
                        "architecture layer {:?}: may-use names unknown layer {used:?}",
                        layer.name
                    );
                }
            }
            layers.push(Layer {
                name: layer.name.clone(),
                paths: compile_paths(layer)?,
                may_use: layer.may_use.clone(),
                allowed_crates: layer
                    .allowed_crates
                    .as_ref()
                    .map(|crates| crates.iter().map(|name| crate_ident(name)).collect()),
                forbidden: prefixes(&layer.forbidden_imports)?,
            });
        }
        Ok(Self {
            layers,
            forbidden: prefixes(&config.forbidden_imports)?,
        })
    }

    /// The first layer whose paths match the file.
    pub(crate) fn layer_of(&self, file: &Path) -> Option<&Layer> {
        self.layers.iter().find(|layer| layer.paths.is_match(file))
    }
}

fn compile_paths(layer: &LayerConfig) -> anyhow::Result<GlobSet> {
    if layer.paths.is_empty() {
        anyhow::bail!("architecture layer {:?} has no paths", layer.name);
    }
    let mut builder = GlobSetBuilder::new();
    for pattern in &layer.paths {
        let glob = build_glob(pattern).map_err(|error| {
            anyhow::anyhow!(
                "architecture layer {:?}: invalid path glob {pattern:?}: {error}",
                layer.name
            )
        })?;
        builder.add(glob);
    }
    Ok(builder.build()?)
}

/// `std::fs` becomes `["std", "fs"]`. A leading `::` and `-` in crate names are accepted.
fn prefixes(imports: &[String]) -> anyhow::Result<Vec<Vec<String>>> {
    imports
        .iter()
        .map(|import| {
            let segments: Vec<String> = import
                .trim_start_matches("::")
                .split("::")
                .map(crate_ident)
                .collect();
            if segments.iter().any(String::is_empty) {
                anyhow::bail!("invalid architecture forbidden-imports entry {import:?}");
            }
            Ok(segments)
        })
        .collect()
}
