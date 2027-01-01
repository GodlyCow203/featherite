//! Java support for Featherite: parsing, and later indexing and completion.

pub mod classfile;
pub mod classpath;
pub mod complete;
pub mod infer;
pub mod jar;
pub mod jimage;
pub mod model;
pub mod navigate;
pub mod source;
pub mod syntax;
pub mod types;
pub mod workspace;

pub use tree_sitter::Tree;
