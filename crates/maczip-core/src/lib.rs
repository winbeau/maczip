//! MacZip 压缩/解压引擎。
pub mod archive;
pub mod crypto;
pub mod encoding;
pub mod error;
pub mod extract;
pub mod model;
pub mod source;
pub mod stream;
pub mod tar;
pub mod zip;

pub use archive::{archive_stem, collect_inputs, create, extract_archive, open};
pub use error::{Error, Result};
pub use extract::{extract_to_dir, Conflict, ExtractOptions, ExtractReport};
pub use model::*;
