//! Previews of untrusted files.
//!
//! Parsing happens in a helper process that runs inside the sandbox (`sandboxed`). The helper
//! entry point is `helper_json`; the host never parses file contents itself. Whatever the helper
//! sends back is treated as untrusted too: it is parsed strictly, then sanitised and size-capped
//! (`Preview::sanitized`) before anyone sees it.

mod generate;
mod host;
mod model;

pub use generate::{generate, helper_json};
pub use host::{preview_sandboxed, HELPER_ARG};
pub use model::{sanitize, ArchiveItem, Preview, PreviewError};
