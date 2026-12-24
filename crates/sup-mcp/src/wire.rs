//! The private protocol between the bridge and the running Sup: one JSON
//! object per line over a named pipe, or a Unix domain socket on macOS. Both
//! ends come from the same executable, so a version mismatch only happens
//! around an update.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const VERSION: u32 = 1;
/// The longest line Sup accepts from a client.
pub const IN_MAX: u64 = 1 << 20;
/// The longest line the bridge accepts from Sup: a large file as base64.
pub const OUT_MAX: u64 = 32 << 20;

/// Client to Sup.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Up {
    /// The first line. Sup answers with [`Down::Welcome`] or
    /// [`Down::Refused`].
    Hello {
        version: u32,
        client: String,
        #[serde(default)]
        client_version: String,
    },
    Call {
        id: u64,
        name: String,
        #[serde(default)]
        arguments: Map<String, Value>,
    },
    Cancel {
        id: u64,
    },
}

/// One tool as MCP lists it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolInfo {
    pub name: String,
    pub title: String,
    pub description: String,
    pub input_schema: Value,
    pub read_only: bool,
    pub destructive: bool,
    pub idempotent: bool,
    pub open_world: bool,
}

/// Something in a result besides its JSON.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Part {
    /// Base64 data.
    Image {
        mime: String,
        data: String,
    },
    Audio {
        mime: String,
        data: String,
    },
    Blob {
        uri: String,
        mime: String,
        data: String,
    },
}

/// A finished call.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Answer {
    pub json: Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<Part>,
    #[serde(default)]
    pub error: bool,
}

/// Sup to client.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Down {
    Welcome {
        version: u32,
        app: String,
        tools: Vec<ToolInfo>,
    },
    Refused {
        reason: String,
    },
    /// The access level changed.
    Tools {
        tools: Vec<ToolInfo>,
    },
    Result {
        id: u64,
        answer: Answer,
    },
    /// Something changed in a chat. It says nothing about the content.
    Changed {
        chat: String,
    },
}

/// A line that did not parse or was too long.
#[derive(Debug)]
pub enum Broken {
    Closed,
    TooLong,
    Malformed(String),
}

/// Read one line of at most `max` bytes.
pub async fn read<T: for<'a> Deserialize<'a>>(
    from: &mut (impl AsyncBufRead + Unpin),
    max: u64,
) -> Result<T, Broken> {
    let mut line = vec![];
    let n = from
        .take(max + 1)
        .read_until(b'\n', &mut line)
        .await
        .map_err(|_| Broken::Closed)?;
    if n == 0 {
        return Err(Broken::Closed);
    }
    if line.last() != Some(&b'\n') {
        return Err(if n as u64 > max {
            Broken::TooLong
        } else {
            Broken::Closed
        });
    }
    serde_json::from_slice(&line).map_err(|e| Broken::Malformed(e.to_string()))
}

pub async fn write(
    to: &mut (impl AsyncWrite + Unpin),
    message: &impl Serialize,
) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    to.write_all(&line).await?;
    to.flush().await
}

/// FNV-1a, 64 bits.
fn hash(bytes: &[u8]) -> String {
    let hash = bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ *b as u64).wrapping_mul(0x100_0000_01b3)
    });
    format!("{hash:016x}")
}

/// A short stable name for a path.
fn short(path: &std::path::Path) -> String {
    let text = path.to_string_lossy().to_lowercase().replace('/', "\\");
    hash(text.trim_end_matches('\\').as_bytes())
}

/// The socket of the Sup that runs in `mode` with this data folder, for the
/// current user. Every spelling of the folder gives the same one.
#[cfg(target_os = "macos")]
pub fn pipe_name(mode: &str, data: &std::path::Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    use sup_platform::mac::socket;
    let data = socket::spelling(data);
    socket::address(&format!("{mode}-{}", hash(data.as_os_str().as_bytes())))
        .to_string_lossy()
        .into_owned()
}

/// The pipe of the Sup that runs in `mode` with this data folder, for the
/// current Windows user.
#[cfg(not(target_os = "macos"))]
pub fn pipe_name(mode: &str, data: &std::path::Path) -> String {
    let user = sup_platform::ipc::user_sid().unwrap_or_default();
    format!(r"\\.\pipe\sup-mcp.{mode}.{user}.{}", short(data))
}

/// The event that asks bridges of this executable to exit, so an update
/// can replace it.
pub fn exit_event() -> String {
    let exe = std::env::current_exe().unwrap_or_default();
    format!("Sup.Bridge.Exit.{}", short(&exe))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn windows_names_stay_as_they_are() {
        // Installed copies and their bridges must keep finding each other.
        let name = "3df469484fa1335a";
        for same in [r"C:\Users\Me\Sup", "c:/users/me/sup/", r"C:\USERS\me\Sup\\"] {
            assert_eq!(short(Path::new(same)), name, "{same}");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn both_ends_find_one_socket_for_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (data, link) = (dir.path().join("Sup Data"), dir.path().join("link"));
        std::os::unix::fs::symlink(&data, &link).unwrap();
        // The bridge may start before Sup has made the folder.
        let before = pipe_name("mock", &data);
        std::fs::create_dir(&data).unwrap();
        let name = pipe_name("mock", &data);
        assert_eq!(name, before);
        assert_eq!(pipe_name("mock", &link), name);
        assert_eq!(pipe_name("mock", &data.join("")), name);
        assert_ne!(pipe_name("live", &data), name);
        assert_ne!(pipe_name("mock", dir.path()), name);
        assert!(name.len() <= 103, "{name}");
    }
}
