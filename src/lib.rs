//! provenfix finds broken links in Markdown, MDX and reStructuredText files
//! and proposes a rewrite only for those with a deterministic proof of the
//! right replacement. Everything else is reported and left untouched.
//!
//! The entry point is [`run`]. It never executes anything from the scanned
//! tree and takes no settings from it. It only searches the settings of site
//! generators for words that change the anchors of a page.
//!
//! ```no_run
//! # async fn demo() -> Result<(), provenfix::Error> {
//! let report = provenfix::run(".".as_ref(), provenfix::Options::default()).await?;
//! print!("{}", report.render());
//! # Ok(())
//! # }
//! ```

#![forbid(unsafe_code)]

pub mod anchors;
mod certain;
mod check;
pub mod extract;
mod files;
pub mod fix;
pub mod net;
pub mod prove;
pub mod quality;
mod report;

pub use check::{check_staged, check_staged_incoming, explain_staged, run};
pub use net::Options;
pub use report::{Finding, Report, Verdict, readable};

/// Anything that stops a run: unusable root, unreadable tree, failed write.
pub type Error = Box<dyn std::error::Error + Send + Sync>;
