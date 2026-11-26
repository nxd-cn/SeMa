//! Signed remote catalog fetch, cache, and anti-rollback state.

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use super::sign;
use super::spec::{CatalogFile, CustomTool};
use super::validate::{validate_catalog, MAX_CATALOG_BYTES};
use super::CatalogRuntime;

const CATALOG_URL: &str =
    "https://github.com/nxd-cn/SeMa/releases/download/catalog/cli-catalog.json";
const CATALOG_SIG_URL: &str =
    "https://github.com/nxd-cn/SeMa/releases/download/catalog/cli-catalog.json.sig";

const CACHE_JSON: &str = "catalog.cache.json";
const CACHE_SIG: &str = "catalog.cache.sig";
const CACHE_STATE: &str = "catalog.state.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoteState {
    #[serde(default)]
    last_check_ms: Option<u64>,
    #[serde(default)]
    highest_version: u64,
}

#[derive(Debug, Clone, Default)]
pub struct LoadedCache {
    pub remote: Option<CatalogFile>,
    pub last_check_ms: Option<u64>,
    pub highest_version: u64,
}

fn app_data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn load_runtime(app: &AppHandle, custom: Vec<CustomTool>, enabled: bool) -> CatalogRuntime {
    let cache = load_cached(app);
    CatalogRuntime::new(
        cache.remote,
        custom,
        cache.last_check_ms,
        cache.highest_version,
        enabled,
    )
}

pub fn load_cached(app: &AppHandle) -> LoadedCache {
    let Ok(dir) = app_data_dir(app) else {
        return LoadedCache::default();
    };
    let state = read_state(&dir);
    let bytes = fs::read(dir.join(CACHE_JSON)).ok();
    let sig = fs::read_to_string(dir.join(CACHE_SIG)).ok();
    let remote = match (bytes, sig) {
        (Some(bytes), Some(sig)) => {
            if sign::verify(&bytes, &sig).is_err() {
                None
            } else {
                serde_json::from_slice::<CatalogFile>(&bytes)
                    .ok()
                    .filter(|file| validate_catalog(file, true).is_ok())
            }
        }
        _ => None,
    };
    LoadedCache {
        remote,
        last_check_ms: state.last_check_ms,
        highest_version: state.highest_version,
    }
}

fn read_state(dir: &std::path::Path) -> RemoteState {
    fs::read_to_string(dir.join(CACHE_STATE))
        .ok()
        .and_then(|raw| serde_json::from_str::<RemoteState>(&raw).ok())
        .unwrap_or_default()
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchedCatalog {
    pub file: CatalogFile,
    pub bytes: Vec<u8>,
    pub signature: String,
    pub checked_at_ms: u64,
}

/// Fetch + verify and return the exact signed bytes for caching.
pub fn fetch_and_prepare(highest_version: u64) -> Result<FetchedCatalog, String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(5))
        .user_agent(format!("SeMa/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| e.to_string())?;

    let response = client.get(CATALOG_URL).send().map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        return Err(format!("catalog download failed: {}", response.status()));
    }
    let bytes = response.bytes().map_err(|e| e.to_string())?;
    if bytes.len() > MAX_CATALOG_BYTES {
        return Err("catalog is too large".into());
    }

    let signature = client
        .get(CATALOG_SIG_URL)
        .send()
        .map_err(|e| e.to_string())?
        .text()
        .map_err(|e| e.to_string())?;
    if signature.len() > 4096 {
        return Err("catalog signature is too large".into());
    }

    sign::verify(&bytes, &signature)?;
    let file: CatalogFile = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    validate_catalog(&file, true)?;
    if file.version <= highest_version {
        return Err(format!(
            "catalog version {} is not newer than {}",
            file.version, highest_version
        ));
    }
    if let Some(min) = &file.min_app_version {
        let min = semver::Version::parse(min).map_err(|e| e.to_string())?;
        let app = semver::Version::parse(env!("CARGO_PKG_VERSION"))
            .map_err(|e| e.to_string())?;
        if app < min {
            return Err(format!(
                "catalog requires SeMa {min} or newer (current {app})"
            ));
        }
    }
    Ok(FetchedCatalog {
        file,
        bytes: bytes.to_vec(),
        signature,
        checked_at_ms: now_ms(),
    })
}

pub fn persist_fetched(app: &AppHandle, fetched: &FetchedCatalog, previous_highest: u64) -> Result<(), String> {
    let dir = app_data_dir(app)?;
    write_atomic(&dir.join(CACHE_JSON), &fetched.bytes)?;
    write_atomic(&dir.join(CACHE_SIG), fetched.signature.as_bytes())?;
    let state = RemoteState {
        last_check_ms: Some(fetched.checked_at_ms),
        highest_version: previous_highest.max(fetched.file.version),
    };
    let raw = serde_json::to_vec_pretty(&state).map_err(|e| e.to_string())?;
    write_atomic(&dir.join(CACHE_STATE), &raw)?;
    Ok(())
}

fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension(format!(
        "{}.tmp",
        path.extension().and_then(|s| s.to_str()).unwrap_or("json")
    ));
    fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_roundtrip_defaults() {
        let state = RemoteState::default();
        let raw = serde_json::to_string(&state).unwrap();
        let back: RemoteState = serde_json::from_str(&raw).unwrap();
        assert_eq!(back.highest_version, 0);
        assert!(back.last_check_ms.is_none());
    }
}
