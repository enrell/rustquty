//! Static analysis shared by the architecture and dependency collectors: which modules and
//! crates each source file references.
//!
//! It reads the source with `syn` and follows the standard Cargo layout. It does not expand
//! macros or run the compiler, so `#[path]` attributes, generated code and names that reach a
//! module only through a re-export are not followed.

mod manifest;
mod refs;
mod workspace;

pub(crate) use manifest::{Dependency, Package};
pub(crate) use refs::{FileRefs, Reference};
pub(crate) use workspace::{Target, Workspace};

use crate::context::Context;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub(crate) struct Analysis {
    pub workspace: Workspace,
    pub files: BTreeMap<PathBuf, FileRefs>,
    pub unparsed: Vec<PathBuf>,
    test_files: BTreeSet<PathBuf>,
}

impl Analysis {
    /// Parse every source and place it in its package.
    pub(crate) fn load(ctx: &Context, sources: &[PathBuf]) -> Result<Self, String> {
        let workspace = Workspace::load(&ctx.workspace_root, sources)?;
        let mut files = BTreeMap::new();
        let mut unparsed = Vec::new();
        for source in sources {
            let path = ctx.workspace_root.join(source);
            let content = std::fs::read_to_string(&path)
                .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
            match refs::extract_references(&content) {
                Some(refs) => {
                    files.insert(source.clone(), refs);
                }
                None => unparsed.push(source.clone()),
            }
        }

        let mut test_files = BTreeSet::new();
        for (file, refs) in &files {
            for (inline_mods, name) in &refs.test_mods {
                test_files.extend(workspace.child_module_file(file, inline_mods, name));
            }
        }
        Ok(Self {
            workspace,
            files,
            unparsed,
            test_files,
        })
    }

    /// Whether the whole file is test code: a test target, or a `#[cfg(test)] mod name;` file
    /// and the modules below it.
    pub(crate) fn is_test_file(&self, file: &Path) -> bool {
        self.workspace.is_test_target(file)
            || self.test_files.iter().any(|test_file| {
                test_file == file
                    || test_file.file_name().is_some_and(|name| {
                        name == "mod.rs" && file.starts_with(test_file.with_file_name(""))
                    })
                    || file.starts_with(test_file.with_extension(""))
            })
    }
}

/// A temporary project holding `files`, given as `(relative path, content)`.
#[cfg(test)]
pub(crate) fn fixture(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("temporary directory");
    for (path, content) in files {
        let full = dir.path().join(path);
        std::fs::create_dir_all(full.parent().expect("file inside the project")).expect("mkdir");
        std::fs::write(full, content).expect("write fixture file");
    }
    dir
}
