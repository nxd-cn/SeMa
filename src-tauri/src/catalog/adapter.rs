//! Dispatch between native Rust adapters and declarative catalog specs.

use std::collections::HashSet;
use std::path::Path;

use crate::artifacts::{extract_artifacts, session_seq_cursor, ArtifactsResult};
use crate::resume::{
    can_resume as native_can_resume, list_session_ids as native_list_session_ids,
    resume_args_for as native_resume_args_for, resume_args_for_id as native_resume_args_for_id,
    resolve_resume_selection as native_resolve_resume_selection, session_id_exists as native_id_exists,
    follow_rotated_session, pick_created_since, pick_newest_unbound, ResumeOpts, ResumeSelection,
    SessionEntry,
};

use super::sessions;
use super::spec::CliSpec;
use super::CatalogRuntime;

pub fn native_id<'a>(spec: &'a CliSpec) -> Option<&'a str> {
    spec.native.as_deref().filter(|id| !id.is_empty())
}

pub fn trust_args_for(catalog: &CatalogRuntime, cli_id: &str) -> Vec<String> {
    match catalog.spec(cli_id) {
        Some(spec) => spec.trust_args.clone(),
        None => crate::trust_args::trust_args_for(cli_id),
    }
}

pub fn launch_args_for(catalog: &CatalogRuntime, cli_id: &str, resume_args: &[String]) -> Vec<String> {
    let mut out = trust_args_for(catalog, cli_id);
    out.extend(resume_args.iter().cloned().filter(|s| !s.is_empty()));
    out
}

pub fn can_resume(catalog: &CatalogRuntime, cli_id: &str, cwd: &str, home: Option<&Path>) -> bool {
    let Some(spec) = catalog.spec(cli_id) else {
        return native_can_resume(cli_id, cwd, home);
    };
    if let Some(native) = native_id(spec) {
        return native_can_resume(native, cwd, home);
    }
    if !spec.capabilities.resume {
        return false;
    }
    match &spec.sessions {
        Some(_) => !list_session_ids(catalog, cli_id, cwd, home).is_empty(),
        // Custom commands with `--continue` have no on-disk store to inspect.
        None => !spec.resume.continue_args.is_empty(),
    }
}

pub fn list_session_ids(
    catalog: &CatalogRuntime,
    cli_id: &str,
    cwd: &str,
    home: Option<&Path>,
) -> Vec<SessionEntry> {
    let Some(spec) = catalog.spec(cli_id) else {
        return native_list_session_ids(cli_id, cwd, home);
    };
    if let Some(native) = native_id(spec) {
        return native_list_session_ids(native, cwd, home);
    }
    match &spec.sessions {
        Some(sessions_spec) => sessions::list_sessions(sessions_spec, cwd, home),
        None => Vec::new(),
    }
}

pub fn session_id_exists(
    catalog: &CatalogRuntime,
    cli_id: &str,
    cwd: &str,
    cli_session_id: &str,
    home: Option<&Path>,
) -> bool {
    let Some(spec) = catalog.spec(cli_id) else {
        return native_id_exists(cli_id, cwd, cli_session_id, home);
    };
    if let Some(native) = native_id(spec) {
        return native_id_exists(native, cwd, cli_session_id, home);
    }
    list_session_ids(catalog, cli_id, cwd, home)
        .iter()
        .any(|entry| entry.id == cli_session_id.trim())
}

pub fn resume_args_for(
    catalog: &CatalogRuntime,
    cli_id: &str,
    cwd: &str,
    home: Option<&Path>,
) -> Vec<String> {
    let Some(spec) = catalog.spec(cli_id) else {
        return native_resume_args_for(cli_id, cwd, home);
    };
    if let Some(native) = native_id(spec) {
        return native_resume_args_for(native, cwd, home);
    }
    if !spec.capabilities.resume {
        return Vec::new();
    }
    if spec.sessions.is_some() && list_session_ids(catalog, cli_id, cwd, home).is_empty() {
        return Vec::new();
    }
    spec.resume.continue_args.clone()
}

pub fn resume_args_for_id(
    catalog: &CatalogRuntime,
    cli_id: &str,
    id: Option<&str>,
) -> Vec<String> {
    let Some(spec) = catalog.spec(cli_id) else {
        return native_resume_args_for_id(cli_id, id);
    };
    if let Some(native) = native_id(spec) {
        return native_resume_args_for_id(native, id);
    }
    spec.resume.args_for_id(id.unwrap_or(""))
}

pub fn resume_args_unchecked(
    catalog: &CatalogRuntime,
    cli_id: &str,
    cwd: &str,
    home: Option<&Path>,
) -> Vec<String> {
    let Some(spec) = catalog.spec(cli_id) else {
        return crate::resume::resume_args_unchecked(cli_id, cwd, home);
    };
    if let Some(native) = native_id(spec) {
        return crate::resume::resume_args_unchecked(native, cwd, home);
    }
    spec.resume.continue_args.clone()
}

pub fn resolve_resume_selection(
    catalog: &CatalogRuntime,
    cli_id: &str,
    cwd: &str,
    opts: &ResumeOpts,
    home: Option<&Path>,
) -> ResumeSelection {
    let Some(spec) = catalog.spec(cli_id) else {
        return native_resolve_resume_selection(cli_id, cwd, opts, home);
    };
    if let Some(native) = native_id(spec) {
        return native_resolve_resume_selection(native, cwd, opts, home);
    }
    if !opts.resume {
        return ResumeSelection {
            args: Vec::new(),
            resolved_id: None,
            used_bound: false,
        };
    }

    let mut exclude: HashSet<String> = HashSet::new();
    for id in opts.exclude_ids.iter().chain(opts.claimed_ids.iter()) {
        let trimmed = id.trim();
        if !trimmed.is_empty() {
            exclude.insert(trimmed.to_string());
        }
    }

    let bound = opts
        .cli_session_id
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    if !bound.is_empty()
        && !exclude.contains(&bound)
        && session_id_exists(catalog, cli_id, cwd, &bound, home)
    {
        let args = spec.resume.args_for_id(&bound);
        if !args.is_empty() {
            return ResumeSelection {
                args,
                resolved_id: Some(bound),
                used_bound: true,
            };
        }
    }

    let listed = list_session_ids(catalog, cli_id, cwd, home);
    if let Some(picked) = pick_newest_unbound(&listed, &exclude) {
        let args = spec.resume.args_for_id(&picked);
        if !args.is_empty() {
            return ResumeSelection {
                args,
                resolved_id: Some(picked),
                used_bound: false,
            };
        }
    }

    ResumeSelection {
        args: spec.resume.continue_args.clone(),
        resolved_id: None,
        used_bound: false,
    }
}

pub fn follow_rotated(
    catalog: &CatalogRuntime,
    cli_id: &str,
    cwd: &str,
    current_id: &str,
    exclude_ids: &[String],
    home: Option<&Path>,
) -> Option<String> {
    let entries = list_session_ids(catalog, cli_id, cwd, home);
    follow_rotated_session(&entries, current_id, exclude_ids)
}

pub fn pick_created(
    catalog: &CatalogRuntime,
    cli_id: &str,
    cwd: &str,
    known_before: &[String],
    exclude_ids: &[String],
    home: Option<&Path>,
) -> Option<String> {
    let entries = list_session_ids(catalog, cli_id, cwd, home);
    pick_created_since(&entries, known_before, exclude_ids)
}

pub fn artifacts(
    catalog: &CatalogRuntime,
    cli_id: &str,
    cwd: &str,
    cli_session_id: &str,
    home: Option<&Path>,
    since_seq: Option<u64>,
) -> ArtifactsResult {
    let Some(spec) = catalog.spec(cli_id) else {
        return extract_artifacts(cli_id, cwd, cli_session_id, home, since_seq);
    };
    if let Some(native) = native_id(spec) {
        return extract_artifacts(native, cwd, cli_session_id, home, since_seq);
    }
    let Some(sessions_spec) = &spec.sessions else {
        return ArtifactsResult::default();
    };
    if !spec.capabilities.artifacts {
        return ArtifactsResult::default();
    }
    sessions::artifacts_for_session(sessions_spec, cwd, home, cli_session_id, since_seq)
}

pub fn artifacts_seq(
    catalog: &CatalogRuntime,
    cli_id: &str,
    cwd: &str,
    cli_session_id: &str,
    home: Option<&Path>,
) -> u64 {
    let Some(spec) = catalog.spec(cli_id) else {
        return session_seq_cursor(cli_id, cwd, cli_session_id, home);
    };
    if let Some(native) = native_id(spec) {
        return session_seq_cursor(native, cwd, cli_session_id, home);
    }
    match &spec.sessions {
        Some(sessions_spec) => sessions::session_seq_cursor(sessions_spec, cwd, home, cli_session_id),
        None => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::CustomTool;

    #[test]
    fn spec_resume_args_replace_id() {
        let runtime = CatalogRuntime::new(
            None,
            vec![CustomTool {
                id: "x".into(),
                label: "X".into(),
                command: "x".into(),
                continue_args: vec!["--continue".into()],
                id_args: vec!["--resume".into(), "{id}".into()],
                ..Default::default()
            }],
            None,
            0,
            true,
        );
        assert_eq!(
            resume_args_for_id(&runtime, "x", Some("abc")),
            vec!["--resume".to_string(), "abc".to_string()]
        );
    }
}
