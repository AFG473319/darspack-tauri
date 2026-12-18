//! Pure core logic: no UI, no network — fully unit-testable.
//!
//! Each module is a port of the same-named Python module in the original
//! DarsPack (`src/darspack/core/`), because the catalog format must stay
//! byte-compatible. Test names mirror the Python suite where they exist.

pub mod db;
pub mod dedup;
pub mod detect;
pub mod feedback;
pub mod library;
pub mod mcp_launch;
pub mod normalize;
pub mod package;
pub mod pdftext;
pub mod schoolyear;
pub mod search;
pub mod settings;
pub mod stats;
pub mod suggest;
pub mod sync;
