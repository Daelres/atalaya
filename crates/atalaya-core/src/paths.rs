//! Where Atalaya keeps its files. `ATALAYA_HOME` relocates everything, which
//! is also how tests stay isolated.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::{Error, Result};

#[derive(Debug, Clone)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
}

impl Paths {
    pub fn from_env() -> Result<Self> {
        if let Some(home) = std::env::var_os("ATALAYA_HOME") {
            return Ok(Self::under(PathBuf::from(home)));
        }
        #[cfg(windows)]
        {
            Ok(Paths {
                config_dir: env_dir("APPDATA")?.join("atalaya"),
                data_dir: env_dir("LOCALAPPDATA")?.join("atalaya"),
            })
        }
        #[cfg(not(windows))]
        {
            let home = env_dir("HOME")?;
            Ok(Paths {
                config_dir: xdg("XDG_CONFIG_HOME", &home, ".config").join("atalaya"),
                data_dir: xdg("XDG_DATA_HOME", &home, ".local/share").join("atalaya"),
            })
        }
    }

    pub fn under(root: PathBuf) -> Self {
        Paths {
            config_dir: root.join("config"),
            data_dir: root.join("data"),
        }
    }

    pub fn user_config(&self) -> PathBuf {
        self.config_dir.join("atalaya.toml")
    }
    pub fn database(&self) -> PathBuf {
        self.data_dir.join("state.db")
    }
    pub fn token(&self) -> PathBuf {
        self.data_dir.join("token")
    }
    pub fn run_dir(&self) -> PathBuf {
        self.data_dir.join("run")
    }
    pub fn socket(&self) -> PathBuf {
        self.run_dir().join("atalaya.sock")
    }
    pub fn lock_file(&self) -> PathBuf {
        self.run_dir().join("daemon.lock")
    }
    pub fn log_file(&self) -> PathBuf {
        self.data_dir.join("daemon.log")
    }
    pub fn default_worktrees(&self) -> PathBuf {
        self.data_dir.join("worktrees")
    }

    /// Creates the directories, readable by the current user only.
    pub fn ensure(&self) -> Result<()> {
        for dir in [&self.config_dir, &self.data_dir, &self.run_dir()] {
            private_dir(dir)?;
        }
        Ok(())
    }

    /// Returns the API secret, creating it on first use.
    pub fn load_or_create_token(&self) -> Result<Vec<u8>> {
        self.ensure()?;
        let path = self.token();
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(mut file) => {
                let secret = random_hex(32)?;
                file.write_all(secret.as_bytes())?;
                file.sync_all()?;
                Ok(secret.into_bytes())
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => self.load_token(),
            Err(e) => Err(e.into()),
        }
    }

    pub fn load_token(&self) -> Result<Vec<u8>> {
        let path = self.token();
        let meta = fs::symlink_metadata(&path)
            .map_err(|_| Error::Auth("no token: is the daemon set up?".into()))?;
        if !meta.is_file() {
            return Err(Error::Auth("token is not a regular file".into()));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o077 != 0 {
                return Err(Error::Auth(format!(
                    "{} is readable by others; delete it and restart the daemon",
                    path.display()
                )));
            }
        }
        let secret = fs::read_to_string(&path)?.trim().as_bytes().to_vec();
        if secret.len() < 32 {
            return Err(Error::Auth("token is too short".into()));
        }
        Ok(secret)
    }
}

fn env_dir(name: &str) -> Result<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| Error::invalid(format!("{name} is not set to an absolute path")))
}

#[cfg(not(windows))]
fn xdg(var: &str, home: &Path, fallback: &str) -> PathBuf {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(fallback))
}

pub fn private_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

pub fn random_hex(bytes: usize) -> Result<String> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).map_err(|e| Error::invalid(format!("no randomness: {e}")))?;
    Ok(hex(&buf))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::tests::TempDir;

    #[test]
    fn token_is_created_once_and_private() {
        let tmp = TempDir::new();
        let paths = Paths::under(tmp.path().to_path_buf());
        let first = paths.load_or_create_token().unwrap();
        assert_eq!(first, paths.load_or_create_token().unwrap());
        assert_eq!(first.len(), 64);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(paths.token()).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            fs::set_permissions(paths.token(), fs::Permissions::from_mode(0o644)).unwrap();
            assert!(paths.load_token().is_err());
        }
    }
}
