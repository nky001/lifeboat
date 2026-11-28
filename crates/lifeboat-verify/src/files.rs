//! File manifests built from a streamed tar archive.
//!
//! The engine streams a volume as tar. It is hashed as it arrives, so a volume
//! of any size is verified in constant memory (plus one manifest entry per file).

use std::io::{self, Read};

use bytes::Bytes;
use futures_util::StreamExt;
use lifeboat_core::evidence::{FileEntry, FileManifest};
use lifeboat_core::runtime::ByteStream;
use tokio::sync::mpsc;

/// Upper bound on entries per mount, which bounds memory use.
pub const MAX_ENTRIES: usize = 1_000_000;

/// Chunks buffered between the network and the hasher.
const CHANNEL_DEPTH: usize = 16;

/// Why a manifest could not be built.
#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    /// The archive stream failed or is malformed.
    #[error("cannot read the volume archive: {0}")]
    Archive(String),
    /// The mount holds more files than can be tracked.
    #[error("more than {MAX_ENTRIES} entries; the mount is too large to verify file by file")]
    TooManyEntries,
}

/// A blocking reader over a bounded channel, giving backpressure to the stream.
struct ChannelReader {
    receiver: mpsc::Receiver<io::Result<Bytes>>,
    current: Bytes,
}

impl Read for ChannelReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        while self.current.is_empty() {
            match self.receiver.blocking_recv() {
                Some(chunk) => self.current = chunk?,
                None => return Ok(0),
            }
        }
        let n = buffer.len().min(self.current.len());
        buffer[..n].copy_from_slice(&self.current.split_to(n));
        Ok(n)
    }
}

/// Builds the manifest of the archive of one directory. The directory's own name,
/// which the engine prefixes to every entry, is removed.
pub async fn manifest_from_stream(mut stream: ByteStream) -> Result<FileManifest, ManifestError> {
    let (sender, receiver) = mpsc::channel(CHANNEL_DEPTH);
    let hasher = tokio::task::spawn_blocking(move || {
        manifest_from_reader(
            ChannelReader {
                receiver,
                current: Bytes::new(),
            },
            MAX_ENTRIES,
        )
    });
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(io::Error::other);
        let failed = chunk.is_err();
        // A closed channel means the hasher already stopped; its result says why.
        if sender.send(chunk).await.is_err() || failed {
            break;
        }
    }
    drop(sender);
    hasher
        .await
        .map_err(|e| ManifestError::Archive(format!("hashing task failed: {e}")))?
}

fn manifest_from_reader(reader: impl Read, limit: usize) -> Result<FileManifest, ManifestError> {
    let archive_error = |e: io::Error| ManifestError::Archive(e.to_string());
    let mut archive = tar::Archive::new(reader);
    let mut manifest = FileManifest::new();
    for entry in archive.entries().map_err(archive_error)? {
        let mut entry = entry.map_err(archive_error)?;
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            continue;
        }
        let path = String::from_utf8_lossy(&entry.path_bytes()).into_owned();
        let path = relative(&path);
        if path.is_empty() {
            continue;
        }
        if manifest.len() >= limit {
            return Err(ManifestError::TooManyEntries);
        }
        let header = entry.header();
        let mode = header.mode().map_err(archive_error)?;
        let uid = header.uid().map_err(archive_error)?;
        let gid = header.gid().map_err(archive_error)?;
        let link = entry
            .link_name_bytes()
            .map(|l| String::from_utf8_lossy(&l).into_owned());

        let (size, digest) = if kind.is_symlink() {
            // Never followed: the target is recorded as text.
            (0, format!("link:{}", link.unwrap_or_default()))
        } else if kind.is_hard_link() {
            let target = link.unwrap_or_default();
            match manifest.get(&relative(&target)) {
                Some(original) => {
                    let original: &FileEntry = original;
                    (original.size, original.digest.clone())
                }
                None => (0, format!("hardlink:{}", relative(&target))),
            }
        } else if kind.is_file() || kind.is_gnu_sparse() {
            let mut hasher = blake3::Hasher::new();
            let size = io::copy(&mut entry, &mut hasher).map_err(archive_error)?;
            (size, hasher.finalize().to_hex().to_string())
        } else {
            (0, format!("special:{}", kind.as_byte()))
        };
        manifest.insert(
            path,
            FileEntry {
                size,
                digest,
                mode,
                uid,
                gid,
            },
        );
    }
    Ok(manifest)
}

/// Drops the leading directory component and any `./`.
fn relative(path: &str) -> String {
    let path = path.trim_start_matches("./").trim_matches('/');
    path.split_once('/')
        .map_or_else(String::new, |(_, rest)| rest.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::stream;

    fn archive(files: &[(&str, &[u8])], symlink: Option<(&str, &str)>) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for (path, data) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o640);
            header.set_uid(1000);
            header.set_gid(1000);
            header.set_cksum();
            builder.append_data(&mut header, path, *data).unwrap();
        }
        if let Some((path, target)) = symlink {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            header.set_mode(0o777);
            header.set_uid(0);
            header.set_gid(0);
            builder.append_link(&mut header, path, target).unwrap();
        }
        builder.into_inner().unwrap()
    }

    #[tokio::test]
    async fn hashes_content_across_arbitrary_chunk_boundaries() {
        let data = archive(
            &[("data/a.txt", b"hello"), ("data/sub/b.bin", &[7u8; 5000])],
            Some(("data/link", "/etc/shadow")),
        );
        let chunks: Vec<_> = data
            .chunks(13)
            .map(|c| Ok(Bytes::copy_from_slice(c)))
            .collect();
        let manifest = manifest_from_stream(stream::iter(chunks).boxed())
            .await
            .unwrap();
        assert_eq!(
            manifest.keys().collect::<Vec<_>>(),
            ["a.txt", "link", "sub/b.bin"]
        );
        assert_eq!(
            manifest["a.txt"].digest,
            blake3::hash(b"hello").to_hex().to_string()
        );
        assert_eq!(manifest["a.txt"].uid, 1000);
        assert_eq!(manifest["sub/b.bin"].size, 5000);
        assert_eq!(manifest["link"].digest, "link:/etc/shadow");
    }

    #[test]
    fn entry_limit_bounds_memory() {
        let data = archive(&[("d/1", b"x"), ("d/2", b"x"), ("d/3", b"x")], None);
        assert!(matches!(
            manifest_from_reader(data.as_slice(), 2),
            Err(ManifestError::TooManyEntries)
        ));
    }

    #[tokio::test]
    async fn a_truncated_stream_is_an_error_not_a_short_manifest() {
        let mut data = archive(&[("d/big", &[1u8; 4096])], None);
        data.truncate(1000);
        let result = manifest_from_stream(stream::iter(vec![Ok(Bytes::from(data))]).boxed()).await;
        assert!(result.is_err());
    }
}
