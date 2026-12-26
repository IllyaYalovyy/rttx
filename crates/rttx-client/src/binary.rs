//! The server executable this client came with.

use std::ffi::OsStr;
use std::fmt::Write;
use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// Name of the server executable.
const NAME: &str = "rttx-server";

/// Finds the server executable to run here and to install on other hosts.
///
/// In order: the file named by the `RTTX_SERVER` environment variable, an
/// executable next to this one, and the first one on the `PATH`.
#[must_use]
pub fn locate_server() -> Option<PathBuf> {
    locate(
        std::env::var_os("RTTX_SERVER").as_deref(),
        std::env::current_exe().ok().as_deref(),
        std::env::var_os("PATH").as_deref(),
    )
}

fn locate(named: Option<&OsStr>, this: Option<&Path>, path: Option<&OsStr>) -> Option<PathBuf> {
    let named = named.map(PathBuf::from);
    let sibling = this.and_then(Path::parent).map(|dir| dir.join(NAME));
    let on_path = path
        .into_iter()
        .flat_map(std::env::split_paths)
        .map(|dir| dir.join(NAME));
    named
        .into_iter()
        .chain(sibling)
        .chain(on_path)
        .find(|candidate| candidate.is_file())
}

/// A server executable and what identifies its contents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Binary {
    pub(crate) path: PathBuf,
    /// Names the directory the executable is installed in on other hosts, so
    /// that every version has its own.
    pub(crate) digest: String,
    pub(crate) size: usize,
}

impl Binary {
    /// Reads the executable and describes it.
    pub(crate) async fn read(path: &Path) -> io::Result<(Self, Vec<u8>)> {
        let contents = tokio::fs::read(path).await?;
        let digest = Sha256::digest(&contents);
        let digest = digest.iter().take(8).fold(String::new(), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        });
        let binary = Self {
            path: path.to_owned(),
            digest,
            size: contents.len(),
        };
        Ok((binary, contents))
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::*;

    #[test]
    fn the_named_executable_wins_then_a_sibling_then_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let make = |name: &str| {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "").unwrap();
            path
        };
        let named = make("named/custom-server");
        let sibling = make("bin/rttx-server");
        let on_path = make("second/rttx-server");
        let this = dir.path().join("bin/rttx");
        let path =
            std::env::join_paths([dir.path().join("first"), dir.path().join("second")]).unwrap();

        let all = locate(Some(named.as_os_str()), Some(&this), Some(&path));
        assert_eq!(all, Some(named));
        assert_eq!(locate(None, Some(&this), Some(&path)), Some(sibling));
        let elsewhere = dir.path().join("elsewhere/rttx");
        assert_eq!(locate(None, Some(&elsewhere), Some(&path)), Some(on_path));
        assert_eq!(locate(None, Some(&elsewhere), None), None);
    }

    #[test]
    fn a_named_executable_that_is_missing_is_passed_over() {
        let dir = tempfile::tempdir().unwrap();
        let sibling = dir.path().join("rttx-server");
        std::fs::write(&sibling, "").unwrap();
        let missing = dir.path().join("missing");
        let found = locate(
            Some(missing.as_os_str()),
            Some(&dir.path().join("rttx")),
            None,
        );
        assert_eq!(found, Some(sibling));
    }

    #[tokio::test]
    async fn the_digest_follows_the_contents() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rttx-server");
        std::fs::write(&path, "one").unwrap();
        let (first, contents) = Binary::read(&path).await.unwrap();
        assert_eq!(contents, b"one");
        assert_eq!(first.size, 3);
        assert_eq!(first.digest.len(), 16);

        std::fs::write(&path, "two").unwrap();
        let (second, _) = Binary::read(&path).await.unwrap();
        assert_ne!(first.digest, second.digest);
    }
}
