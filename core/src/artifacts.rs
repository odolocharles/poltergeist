use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use crate::{Error, Result};

const MAGIC: &[u8; 8] = b"POLTZST1";
const HEADER_SIZE: usize = 8 + 8 + 32;
const DEFAULT_COMPRESSION_LEVEL: i32 = 3;
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactInfo {
    pub id: String,
    pub original_size: u64,
    pub compressed_size: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StorageUsage {
    pub artifact_count: u64,
    pub total_original_bytes: u64,
    pub total_compressed_bytes: u64,
}

/// Stores individually compressed, checksummed artifacts in a private directory.
pub struct ArtifactStore {
    root: PathBuf,
}

impl ArtifactStore {
    /// Create or open an artifact directory.
    pub fn new(root: impl AsRef<Path>) -> Result<Self> {
        fs::create_dir_all(root.as_ref())?;
        Ok(Self {
            root: root.as_ref().to_path_buf(),
        })
    }

    /// Store an artifact using the default Zstandard compression level.
    /// Existing artifact IDs are never overwritten.
    pub fn write(&self, id: &str, data: &[u8]) -> Result<ArtifactInfo> {
        self.write_with_level(id, data, DEFAULT_COMPRESSION_LEVEL)
    }

    /// Store an artifact with an explicit Zstandard compression level.
    /// Existing artifact IDs are never overwritten.
    pub fn write_with_level(&self, id: &str, data: &[u8], level: i32) -> Result<ArtifactInfo> {
        validate_id(id)?;

        let target = self.artifact_path(id);
        if target.exists() {
            return Err(Error::Storage(format!("artifact already exists: {id}")));
        }

        let compressed = zstd::stream::encode_all(data, level)?;
        let digest = Sha256::digest(data);
        let original_size = u64::try_from(data.len())
            .map_err(|_| Error::Storage("artifact is too large".into()))?;

        let mut envelope = Vec::with_capacity(HEADER_SIZE + compressed.len());
        envelope.extend_from_slice(MAGIC);
        envelope.extend_from_slice(&original_size.to_le_bytes());
        envelope.extend_from_slice(&digest);
        envelope.extend_from_slice(&compressed);

        let temp = self.temp_path(id);
        let write_result = write_new_file(&temp, &envelope);

        if let Err(error) = write_result {
            let _ = fs::remove_file(&temp);
            return Err(error);
        }

        // A hard link publishes the fully written file atomically and fails
        // rather than replacing an artifact created concurrently.
        let publish_result = fs::hard_link(&temp, &target);
        let _ = fs::remove_file(&temp);
        publish_result?;

        let compressed_size = fs::metadata(&target)?.len();

        Ok(ArtifactInfo {
            id: id.to_owned(),
            original_size,
            compressed_size,
        })
    }

    /// Read, decompress, and verify an artifact.
    pub fn read(&self, id: &str) -> Result<Vec<u8>> {
        validate_id(id)?;
        let path = self.artifact_path(id);
        let mut file = File::open(path)?;

        let mut header = [0_u8; HEADER_SIZE];
        file.read_exact(&mut header)?;

        if &header[..8] != MAGIC {
            return Err(Error::Storage("invalid artifact format".into()));
        }

        let expected_size = u64::from_le_bytes(
            header[8..16]
                .try_into()
                .map_err(|_| Error::Storage("invalid artifact length header".into()))?,
        );
        let expected_digest = &header[16..48];

        let mut compressed = Vec::new();
        file.read_to_end(&mut compressed)?;

        let data = zstd::stream::decode_all(compressed.as_slice())?;

        if u64::try_from(data.len()).ok() != Some(expected_size) {
            return Err(Error::Storage("artifact length verification failed".into()));
        }

        let actual_digest = Sha256::digest(&data);
        if actual_digest.as_slice() != expected_digest {
            return Err(Error::Storage(
                "artifact checksum verification failed".into(),
            ));
        }

        Ok(data)
    }

    /// Delete one artifact. Returns false if it does not exist.
    pub fn delete(&self, id: &str) -> Result<bool> {
        validate_id(id)?;
        let path = self.artifact_path(id);

        match fs::remove_file(path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// Calculate usage from valid artifact files in this directory.
    /// This reports physical file sizes without decompressing their contents.
    pub fn usage(&self) -> Result<StorageUsage> {
        let mut usage = StorageUsage::default();

        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let path = entry.path();

            if path.extension().and_then(|value| value.to_str()) != Some("pga") {
                continue;
            }

            if !entry.file_type()?.is_file() {
                continue;
            }

            let compressed_size = entry.metadata()?.len();
            let mut file = File::open(&path)?;
            let mut header = [0_u8; HEADER_SIZE];

            if file.read_exact(&mut header).is_err() || &header[..8] != MAGIC {
                continue;
            }

            let original_size = u64::from_le_bytes(
                header[8..16]
                    .try_into()
                    .map_err(|_| Error::Storage("invalid artifact length header".into()))?,
            );

            usage.artifact_count += 1;
            usage.total_original_bytes = usage.total_original_bytes.saturating_add(original_size);
            usage.total_compressed_bytes =
                usage.total_compressed_bytes.saturating_add(compressed_size);
        }

        Ok(usage)
    }

    /// List artifact IDs present in the artifact directory.
    /// Only regular .pga files with safe IDs are returned.
    pub fn list_ids(&self) -> Result<Vec<String>> {
        let mut ids = Vec::new();

        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }

            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) != Some("pga") {
                continue;
            }

            if let Some(id) = path.file_stem().and_then(|value| value.to_str()) {
                if validate_id(id).is_ok() {
                    ids.push(id.to_owned());
                }
            }
        }

        ids.sort();
        Ok(ids)
    }

    /// Return the physical size of an artifact file.
    pub fn file_size(&self, id: &str) -> Result<Option<u64>> {
        validate_id(id)?;
        let path = self.artifact_path(id);

        match fs::metadata(path) {
            Ok(metadata) if metadata.is_file() => Ok(Some(metadata.len())),
            Ok(_) => Ok(None),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn artifact_path(&self, id: &str) -> PathBuf {
        self.root.join(format!("{id}.pga"))
    }

    fn temp_path(&self, id: &str) -> PathBuf {
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        self.root
            .join(format!(".{id}.{}.{}.tmp", std::process::id(), counter))
    }
}

fn validate_id(id: &str) -> Result<()> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err(Error::Storage(
            "artifact ID must contain only letters, numbers, hyphens, or underscores".into(),
        ));
    }

    Ok(())
}

fn write_new_file(path: &Path, contents: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;

    file.write_all(contents)?;
    file.sync_all()?;
    Ok(())
}
