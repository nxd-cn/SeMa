//! Resume / session discovery for AI CLIs (port of `resume-detect.js`).
//!
//! Wire from the crate root with `mod resume;` (or `pub mod resume;`).

mod api;
mod args;
mod claude;
mod codex;
mod cursor;
mod fsutil;
mod gemini;
mod kimi;
mod opencode;
mod paths;
mod pi;
mod types;

// —— primary public API (JS exports used by main.js) ——
pub use api::{
    can_resume, follow_rotated_session, list_session_ids, pick_created_since, pick_newest_unbound,
    resolve_resume_selection, resume_args_for, session_id_exists,
};
pub use args::{resume_args_for_id, resume_args_unchecked};
pub use types::{ResumeOpts, ResumeSelection, SessionEntry};

// —— helpers used by artifacts / catalog sessions ——
#[cfg(test)]
pub use claude::encode_claude_project_id;
pub use codex::codex_session_id_from_name;
pub use cursor::cursor_workspace_hashes;
#[cfg(test)]
pub use cursor::cursor_workspace_hash;
pub use gemini::gemini_project_hashes;
pub use kimi::find_kimi_session_dir;
#[cfg(test)]
pub use kimi::kimi_work_dir_key;
pub use paths::cwd_path_candidates;
pub use pi::encode_pi_session_dir;
