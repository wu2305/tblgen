//! tblgen — offline `.tbl` <-> spec-format v1 converter.

pub mod author;
pub mod check;
pub mod decompile;
pub mod expr;
pub mod gen;
pub mod model;
pub mod new;
pub mod project;
pub mod schema;
pub mod script;

pub use check::{check, check_file, CheckReport};
pub use decompile::{decompile, decompile_with_diagnostics};
pub use gen::{generate, generate_with_diagnostics, validate_spec};
pub use model::Diag;
