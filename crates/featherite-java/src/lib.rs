//! Java support for Featherite: parsing, and later indexing and completion.

pub(crate) mod attr;
pub mod broken;
pub mod checks;
pub mod classfile;
pub mod classpath;
pub mod complete;
pub mod flow;
pub mod format;
pub mod infer;
pub mod jar;
pub mod javadoc;
pub mod jimage;
pub mod model;
pub mod navigate;
pub mod nulls;
pub mod outline;
pub mod rename;
pub mod semantic;
pub mod signature;
pub mod source;
pub mod spelling;
pub mod syntax;
mod templates;
pub mod types;
pub mod usages;
pub mod workspace;
mod names;

pub use tree_sitter::Tree;

/// Everything that the types in a file say about it.
pub fn analyze(code: &infer::Code) -> Vec<checks::Problem> {
    attr::check(code).problems
}
