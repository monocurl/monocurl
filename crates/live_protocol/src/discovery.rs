//! how clients find running apps: every app writes `<live dir>/<pid>.json` while it listens

use std::{
    net::{Ipv4Addr, SocketAddr, TcpStream},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// set to `0` to keep the app from listening
pub const ENV_DISABLE: &str = "MONOCURL_LIVE";
/// listen on this port instead of an ephemeral one
pub const ENV_PORT: &str = "MONOCURL_LIVE_PORT";
/// look for discovery files here instead of the platform data directory
pub const ENV_DIR: &str = "MONOCURL_LIVE_DIR";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Instance {
    pub protocol_version: u32,
    pub pid: u32,
    pub port: u16,
    pub token: String,
    pub app_version: String,
    /// unix seconds
    pub started_at: u64,
}

impl Instance {
    pub fn addr(&self) -> SocketAddr {
        SocketAddr::from((Ipv4Addr::LOCALHOST, self.port))
    }
}

/// `<data local dir>/Monocurl/live`: `~/Library/Application Support/Monocurl/live` on macOS,
/// `~/.local/share/Monocurl/live` on Linux, `%LOCALAPPDATA%\Monocurl\live` on Windows
pub fn live_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(ENV_DIR) {
        return Some(PathBuf::from(dir));
    }
    dirs::data_local_dir().map(|dir| dir.join("Monocurl").join("live"))
}

pub fn instance_file(dir: &Path, pid: u32) -> PathBuf {
    dir.join(format!("{pid}.json"))
}

/// writes the discovery file, readable only by the current user where the platform allows it
pub fn publish(instance: &Instance) -> Result<PathBuf> {
    let dir = live_dir().context("no local data directory")?;
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let path = instance_file(&dir, instance.pid);
    let json = serde_json::to_string_pretty(instance)?;

    let tmp = path.with_extension("json.tmp");
    write_private(&tmp, json.as_bytes())?;
    std::fs::rename(&tmp, &path)?;
    Ok(path)
}

#[cfg(unix)]
fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    Ok(())
}

#[cfg(not(unix))]
fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    std::fs::write(path, bytes)?;
    Ok(())
}

/// every instance whose port accepts a connection, newest first. files left behind by apps
/// that are gone are deleted
pub fn running_instances() -> Vec<Instance> {
    let Some(dir) = live_dir() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };

    let mut instances: Vec<Instance> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .filter_map(|path| {
            let instance = std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| serde_json::from_str::<Instance>(&text).ok());
            match instance {
                Some(instance) if is_listening(&instance) => Some(instance),
                _ => {
                    let _ = std::fs::remove_file(&path);
                    None
                }
            }
        })
        .collect();
    instances.sort_by_key(|instance| std::cmp::Reverse(instance.started_at));
    instances
}

fn is_listening(instance: &Instance) -> bool {
    TcpStream::connect_timeout(&instance.addr(), Duration::from_millis(300)).is_ok()
}

/// a hex token that other users and web pages cannot guess
pub fn generate_token() -> String {
    use sha2::{Digest, Sha256};
    use std::hash::{BuildHasher, Hasher};

    let mut hasher = Sha256::new();
    for _ in 0..4 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
        );
        hasher.update(h.finish().to_le_bytes());
    }
    hasher.update(std::process::id().to_le_bytes());
    #[cfg(unix)]
    {
        use std::io::Read;
        let mut buf = [0u8; 32];
        if std::fs::File::open("/dev/urandom")
            .and_then(|mut file| file.read_exact(&mut buf))
            .is_ok()
        {
            hasher.update(buf);
        }
    }
    hasher
        .finalize()
        .iter()
        .take(16)
        .map(|b| format!("{b:02x}"))
        .collect()
}
