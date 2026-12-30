//! Conditional note appends use the same raw-byte tokens and whole-file
//! locks as Files. A read preview must never be hashed as a full note.
use std::path::Path;

use sha2::{Digest, Sha256};
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::{ObsidianError, Result, note_io};
use crate::append_lock;

pub(super) fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(super) fn validate(mode: &str, expected: &str) -> Result<()> {
    if mode != "append"
        || !expected.strip_prefix("sha256:").is_some_and(|s| {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
    {
        return Err(ObsidianError::Invalid(
            "expected_version requires append and a sha256: token with 64 lowercase hex digits"
                .into(),
        ));
    }
    Ok(())
}

pub(super) fn uncertain(source: std::io::Error) -> ObsidianError {
    ObsidianError::NoteIo {
        code: "WRITE_OUTCOME_UNKNOWN",
        source: std::io::Error::new(
            source.kind(),
            format!("{source}. Check the saved note before retrying."),
        ),
    }
}

// Read through the handle that will be used to append. Never chase an
// unbounded stream if another writer grows the file during the check.
async fn snapshot(file: &mut File, path: &Path) -> Result<(u64, Sha256)> {
    let before = file.metadata().await.map_err(note_io)?;
    if !before.is_file() {
        return Err(ObsidianError::Invalid(
            "expected a regular note file".into(),
        ));
    }
    let mut bytes = file.take(before.len().saturating_add(1));
    let mut state = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    let mut size = 0u64;
    loop {
        let n = bytes.read(&mut buffer).await.map_err(note_io)?;
        if n == 0 {
            break;
        }
        state.update(&buffer[..n]);
        size += n as u64;
    }
    let after = tokio::fs::metadata(path).await.map_err(note_io)?;
    if before.len() != size
        || size != after.len()
        || before.modified().map_err(note_io)? != after.modified().map_err(note_io)?
    {
        return Err(ObsidianError::VersionMismatch);
    }
    Ok((size, state))
}

pub(super) async fn append(
    file: File,
    path: &Path,
    content: &[u8],
    expected: &str,
) -> Result<(u64, u64, String)> {
    let handle = file.into_std().await;
    append_lock::try_lock(&handle).map_err(|e| {
        note_io(std::io::Error::new(
            e.kind(),
            format!("cannot lock note for append: {e}"),
        ))
    })?;
    let mut file = File::from_std(handle);
    let result = async {
        let (start, mut state) = snapshot(&mut file, path).await?;
        if expected != format!("sha256:{:x}", state.clone().finalize()) {
            return Err(ObsidianError::VersionMismatch);
        }
        file.write_all(content).await.map_err(uncertain)?;
        file.flush().await.map_err(uncertain)?;
        let size = file.metadata().await.map_err(uncertain)?.len();
        state.update(content);
        Ok((start, size, format!("sha256:{:x}", state.finalize())))
    }
    .await;
    // Unlock even when hashing or writing failed. A lost acknowledgement
    // after mutation must never invite a blind retry.
    let unlocked = append_lock::unlock(&file.into_std().await);
    if result.is_ok() {
        unlocked.map_err(uncertain)?;
    }
    result
}

// Reopen after unlocking. Windows byte-range locks can prevent a read
// through a different handle. Check the prefix as well as the suffix.
pub(super) async fn verify(path: &Path, size: u64, expected: &str) -> Result<Option<&'static str>> {
    let mut saved = File::open(path).await.map_err(note_io)?;
    let check = snapshot(&mut saved, path).await;
    // A competing conditional append may already hold the byte-range lock
    // while checking its own (stale) token. Only retry this read. Retain
    // the open handle and restart the digest even after a partial read.
    #[cfg(windows)]
    let check = {
        use tokio::io::AsyncSeekExt;
        use windows_sys::Win32::Foundation::ERROR_LOCK_VIOLATION;

        let mut result = check;
        for delay_ms in [2, 4, 8, 16, 32, 64] {
            if !matches!(&result, Err(ObsidianError::NoteIo { source, .. })
                if source.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32))
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            saved.rewind().await.map_err(note_io)?;
            result = snapshot(&mut saved, path).await;
        }
        result
    };
    let (actual, state) = check?;
    Ok(if size != actual {
        Some("size_changed_after_flush")
    } else if expected != format!("sha256:{:x}", state.finalize()) {
        Some("content_mismatch")
    } else {
        None
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn verification_requires_an_exact_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("append.md");
        let token = format!("sha256:{}", digest(b"old"));
        assert!(verify(&path, 3, &token).await.is_err());
        std::fs::write(&path, b"new").unwrap();
        assert_eq!(
            verify(&path, 3, &token).await.unwrap(),
            Some("content_mismatch")
        );
        assert_eq!(
            verify(&path, 4, &token).await.unwrap(),
            Some("size_changed_after_flush")
        );
        assert_eq!(std::fs::read(path).unwrap(), b"new");
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn verification_recovers_after_a_competing_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("append.md");
        let bytes = b"prefix and appended text";
        std::fs::write(&path, bytes).unwrap();
        let token = format!("sha256:{}", digest(bytes));
        let other = std::fs::OpenOptions::new()
            .read(true)
            .append(true)
            .open(&path)
            .unwrap();
        append_lock::try_lock(&other).unwrap();
        let (verified, ()) = tokio::join!(verify(&path, bytes.len() as u64, &token), async {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            append_lock::unlock(&other).unwrap();
        });
        assert_eq!(verified.unwrap(), None);
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }
}
