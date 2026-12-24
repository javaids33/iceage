//! The IceAge playground: IceAge's pull-request, guardrail, signing, lineage and audit-chain
//! rules over small in-memory tables, built to run in a browser tab as WebAssembly.
//!
//! It is a faithful model of IceAge's rules, not its storage stack: there are no Iceberg metadata
//! files, no Parquet, no LakeSail and no object storage, and SQL runs on GlueSQL. See
//! `README.md` for what is shared with the product and what is a stand-in.
//!
//! Isolation: a [`Playground`] holds all of one visitor's state. In the browser each tab creates
//! its own instance; nothing is shared between visitors. Exported state is a copy, so a share
//! link built from it forks a new playground for whoever opens it.

mod acme_history;
pub mod api;
pub mod challenges;
pub mod engine;
pub mod history;
pub mod model;
pub mod scenarios;
pub mod sql;
pub mod upstream;
#[cfg(target_arch = "wasm32")]
pub mod wasm;

pub use api::{ApiResponse, HONESTY_NOTICE, NOT_AVAILABLE};
pub use engine::Playground;
pub use model::State;

use iceage_core::{IceAgeError, Result};

/// Largest state document `import_state_json` accepts (share links and saved sessions).
pub const MAX_STATE_BYTES: usize = 8 * 1024 * 1024;

/// Parse an exported state document. The result is a new, independent copy: importing a share
/// link forks it.
pub fn import_state_json(text: &str) -> Result<State> {
    if text.len() > MAX_STATE_BYTES {
        return Err(IceAgeError::InvalidInput(format!(
            "state document is {} bytes; the limit is {MAX_STATE_BYTES}",
            text.len()
        )));
    }
    let state: State = serde_json::from_str(text)
        .map_err(|e| IceAgeError::InvalidInput(format!("not a playground state document: {e}")))?;
    if state.format != model::STATE_FORMAT {
        return Err(IceAgeError::InvalidInput(format!(
            "unsupported state format {:?} (expected {:?})",
            state.format,
            model::STATE_FORMAT
        )));
    }
    Ok(state)
}

/// Serialize the state for export (a copy; see [`import_state_json`]).
pub fn export_state_json(state: &State) -> Result<String> {
    Ok(serde_json::to_string(state)?)
}
