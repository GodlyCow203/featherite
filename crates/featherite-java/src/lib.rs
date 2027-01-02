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
mod semantic;
pub mod signature;
pub mod source;
pub mod spelling;
pub mod syntax;
pub mod templates;
pub mod types;
pub mod usages;
pub mod workspace;
mod names;

pub use tree_sitter::Tree;

/// Everything that the types in a file say about it.
pub fn analyze(code: &infer::Code) -> Vec<checks::Problem> {
    if !code.ws.has_class("java/lang/Object") {
        // Without a JDK no type is certain, but the ways through the code are.
        return attr::check(code).problems.into_iter().filter(|p| p.rule == checks::Rule::Flow).collect();
    }
    let found = attr::check(code);
    let mut all = found.problems;
    all.extend(semantic::check(code, &found.types));
    all.sort_by_key(|p| (p.range.start, p.range.end));
    all.dedup_by(|a, b| a.range == b.range);
    all
}
