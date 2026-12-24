use std::{
    env,
    fs::DirBuilder,
    io::{self, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde_json::Value;

pub(super) fn prepare() -> Result<()> {
    let home = PathBuf::from(env::var_os("HOME").context("Missing sandbox HOME")?);
    let auth = env::var("FACTORY_CODEX_AUTH_JSON").context("Missing sandbox Codex credential")?;
    install(&home, &auth)
}

fn install(home: &Path, auth: &str) -> Result<()> {
    ensure!(home.is_absolute(), "Sandbox HOME must be absolute");
    ensure!(
        auth.len() <= 128 * 1024
            && serde_json::from_str::<Value>(auth).is_ok_and(|v| v.is_object()),
        "Sandbox Codex credential must be a JSON object no larger than 128 KiB"
    );
    let dir = home.join(".codex");
    match DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => (),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => (),
        Err(err) => return Err(err.into()),
    }
    ensure!(dir.symlink_metadata()?.is_dir(), "Invalid Codex home");
    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
    file.write_all(auth.as_bytes())?;
    file.persist(dir.join("auth.json"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt};

    use super::*;

    #[test]
    fn installs_private_auth_and_rejects_malformed_input_or_symlink_home() -> Result<()> {
        let home = tempfile::tempdir()?;
        let fixture = r#"{"auth_mode":"fixture"}"#;
        assert!(install(home.path(), "not json").is_err());
        assert!(!home.path().join(".codex").exists());
        install(home.path(), fixture)?;
        let dir = home.path().join(".codex");
        let auth = dir.join("auth.json");
        assert_eq!(fs::read_to_string(&auth)?, fixture);
        assert_eq!(dir.metadata()?.permissions().mode() & 0o777, 0o700);
        assert_eq!(auth.metadata()?.permissions().mode() & 0o777, 0o600);
        fs::remove_dir_all(&dir)?;
        std::os::unix::fs::symlink(home.path(), &dir)?;
        assert!(install(home.path(), fixture).is_err());
        assert!(!home.path().join("auth.json").exists());
        Ok(())
    }
}
