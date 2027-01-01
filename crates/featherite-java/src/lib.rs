//! Java support for Featherite: parsing, and later indexing and completion.

pub mod checks;
pub mod classfile;
pub mod classpath;
pub mod complete;
pub mod format;
pub mod infer;
pub mod jar;
pub mod jimage;
pub mod model;
mod names;
pub mod navigate;
pub mod outline;
pub mod rename;
pub mod signature;
pub mod source;
pub mod syntax;
pub mod types;
pub mod usages;
pub mod workspace;

pub use tree_sitter::Tree;
