use std::path::Path;
use std::time::UNIX_EPOCH;

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

use crate::error::{err, AppError, Result};
use crate::model::ZmodemFileInfo;

/// Bound each application-level file IO request to keep memory usage predictable.
pub const ZMODEM_FILE_CHUNK_SIZE: usize = 1024 * 1024;

pub async fn zmodem_file_info(path: String) -> Result<ZmodemFileInfo> {
    let metadata = tokio::fs::metadata(&path).await?;
    if !metadata.is_file() {
        return Err(AppError::new(format!("not a regular file: {path}")));
    }

    let name = Path::new(&path)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| AppError::new(format!("file has no usable name: {path}")))?
        .to_string();
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs());

    Ok(ZmodemFileInfo {
        name,
        size: metadata.len(),
        modified,
    })
}

pub async fn zmodem_read_chunk(path: String, offset: u64, length: u32) -> Result<String> {
    let length = length as usize;
    if length == 0 || length > ZMODEM_FILE_CHUNK_SIZE {
        return Err(AppError::new(format!(
            "ZMODEM read length must be between 1 and {ZMODEM_FILE_CHUNK_SIZE} bytes"
        )));
    }

    let mut file = tokio::fs::File::open(path).await?;
    file.seek(std::io::SeekFrom::Start(offset)).await?;
    let mut bytes = Vec::with_capacity(length);
    file.take(length as u64).read_to_end(&mut bytes).await?;
    Ok(B64.encode(bytes))
}

pub async fn zmodem_create_file(path: String) -> Result<()> {
    let file = tokio::fs::File::create(path).await?;
    file.sync_all().await?;
    Ok(())
}

pub async fn zmodem_write_chunk(path: String, offset: u64, data: String) -> Result<()> {
    // Reject on the encoded length first: decoding a huge string only to throw
    // it away would allocate exactly the memory this limit exists to prevent.
    const MAX_ENCODED: usize = ZMODEM_FILE_CHUNK_SIZE.div_ceil(3) * 4;
    if data.len() > MAX_ENCODED {
        return Err(AppError::new(format!(
            "ZMODEM write chunk exceeds {ZMODEM_FILE_CHUNK_SIZE} bytes"
        )));
    }
    let bytes = B64.decode(data).map_err(err)?;
    if bytes.len() > ZMODEM_FILE_CHUNK_SIZE {
        return Err(AppError::new(format!(
            "ZMODEM write chunk exceeds {ZMODEM_FILE_CHUNK_SIZE} bytes"
        )));
    }

    let mut file = tokio::fs::OpenOptions::new().write(true).open(path).await?;
    file.seek(std::io::SeekFrom::Start(offset)).await?;
    file.write_all(&bytes).await?;
    Ok(())
}

pub async fn zmodem_finish_file(path: String, size: u64) -> Result<()> {
    let file = tokio::fs::OpenOptions::new().write(true).open(path).await?;
    file.set_len(size).await?;
    file.sync_all().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn oversized_zmodem_chunk_is_refused_before_decoding() {
        let oversized = "A".repeat(ZMODEM_FILE_CHUNK_SIZE.div_ceil(3) * 4 + 1);
        let error = zmodem_write_chunk("unused".into(), 0, oversized)
            .await
            .expect_err("oversized chunk is refused");
        assert!(error.to_string().contains("exceeds"), "{error}");
    }
}
