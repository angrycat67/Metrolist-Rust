use anyhow::{Context, Result};
use metro_core::Account;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{identify_app, open_music_in_browser, sign_in};

#[derive(Serialize, Deserialize)]
pub struct Session {
    pub account: Account,
    pub credentials: String,
}

pub fn data_dir() -> Result<PathBuf> {
    let folder = if let Some(dir) = std::env::var_os("METROLIST_RUST_PROFILE") {
        PathBuf::from(dir)
    } else {
        PathBuf::from(std::env::var_os("LOCALAPPDATA").context("Windows profile unavailable")?)
            .join("MetrolistRust")
    };
    fs::create_dir_all(&folder)?;
    Ok(folder)
}

pub fn restore(folder: &Path) -> Result<Option<Session>> {
    let path = folder.join("session.dpapi");
    if !path.try_exists()? {
        return Ok(None);
    }
    let payload = windows::protect(fs::read(path)?, false)?;
    Ok(Some(serde_json::from_slice(&payload)?))
}

pub fn remember(folder: &Path, session: &Session) -> Result<()> {
    let encrypted = windows::protect(serde_json::to_vec(session)?, true)?;
    let tmp = folder.join("session.dpapi.new");
    fs::write(&tmp, encrypted)?;
    fs::rename(tmp, folder.join("session.dpapi"))?;
    Ok(())
}

pub fn forget(folder: &Path) -> Result<()> {
    for name in ["session.dpapi.new", "session.dpapi"] {
        let path = folder.join(name);
        if path.try_exists()? {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_session_survives_restart_and_rejects_corruption() {
        let profile =
            std::env::temp_dir().join(format!("metro-session-test-{}", std::process::id()));
        fs::create_dir(&profile).unwrap();
        let account = Account {
            id: "synthetic".into(),
            channel: "demo".into(),
        };
        let session = Session {
            account,
            credentials: "synthetic-data".into(),
        };
        remember(&profile, &session).unwrap();
        assert_eq!(restore(&profile).unwrap().unwrap().account, session.account);
        let path = profile.join("session.dpapi");
        let mut bytes = fs::read(&path).unwrap();
        assert!(!bytes.windows(14).any(|w| w == b"synthetic-data"));
        bytes[0] ^= 1;
        fs::write(path, bytes).unwrap();
        assert!(restore(&profile).is_err());
        forget(&profile).unwrap();
        assert!(restore(&profile).unwrap().is_none());
        fs::remove_dir(profile).unwrap();
    }
}
