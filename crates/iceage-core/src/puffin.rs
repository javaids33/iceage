use std::collections::BTreeMap;
#[cfg(feature = "native")]
use std::io::Read;

use serde::{Deserialize, Serialize};

use crate::error::{IceAgeError, Result};

pub const MAGIC: &[u8; 4] = b"PFA1";
pub const RUSTLAKE_TABLE_CODE_V1: &str = "rustlake-table-code-v1";
pub const MAX_DECOMPRESSED_BYTES: usize = 64 * 1024 * 1024; // 64 MiB decompression bomb cap
pub const MAX_BLOBS: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blob {
    pub blob_type: String,
    pub snapshot_id: i64,
    pub sequence_number: i64,
    pub payload: Vec<u8>,
    pub fields: Vec<i32>,
    pub codec: Option<String>,
    pub properties: BTreeMap<String, String>,
}

impl Blob {
    pub fn new_table_code(
        snapshot_id: i64,
        sequence_number: i64,
        payload: Vec<u8>,
        properties: BTreeMap<String, String>,
    ) -> Self {
        Self {
            blob_type: RUSTLAKE_TABLE_CODE_V1.to_string(),
            snapshot_id,
            sequence_number,
            payload,
            fields: Vec::new(),
            codec: Some("zstd".to_string()),
            properties,
        }
    }
}

/// A Puffin blob as stored in the file: the bytes are still compressed with `codec`. Lets a
/// writer carry another engine's blobs (for example an `lz4` theta sketch IceAge cannot decode)
/// into a new file byte-for-byte, with the same type, fields, snapshot, sequence number, codec
/// and properties.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawBlob {
    pub blob_type: String,
    pub snapshot_id: i64,
    pub sequence_number: i64,
    /// The stored (compressed) bytes, exactly as they sit in the file.
    pub stored: Vec<u8>,
    pub fields: Vec<i32>,
    pub codec: Option<String>,
    pub properties: BTreeMap<String, String>,
}

impl RawBlob {
    /// Compress `blob` with its own codec.
    pub fn from_blob(blob: &Blob) -> Result<Self> {
        Ok(Self {
            blob_type: blob.blob_type.clone(),
            snapshot_id: blob.snapshot_id,
            sequence_number: blob.sequence_number,
            stored: compress(blob.codec.as_deref(), &blob.payload)?,
            fields: blob.fields.clone(),
            codec: blob.codec.clone(),
            properties: blob.properties.clone(),
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct FooterBlobMeta {
    #[serde(rename = "type")]
    blob_type: String,
    fields: Vec<i32>,
    #[serde(rename = "snapshot-id")]
    snapshot_id: i64,
    #[serde(rename = "sequence-number")]
    sequence_number: i64,
    offset: usize,
    length: usize,
    #[serde(default)]
    properties: BTreeMap<String, String>,
    #[serde(rename = "compression-codec", skip_serializing_if = "Option::is_none")]
    compression_codec: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct FooterJson {
    blobs: Vec<FooterBlobMeta>,
    #[serde(default)]
    properties: BTreeMap<String, String>,
}

/// Iceberg `StatisticsFile` metadata entry for `metadata.json` / `set-statistics`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatisticsFileMetadata {
    #[serde(rename = "snapshot-id")]
    pub snapshot_id: i64,
    #[serde(rename = "statistics-path")]
    pub statistics_path: String,
    #[serde(rename = "file-size-in-bytes")]
    pub file_size_in_bytes: usize,
    #[serde(rename = "file-footer-size-in-bytes")]
    pub file_footer_size_in_bytes: usize,
    #[serde(rename = "blob-metadata")]
    pub blob_metadata: Vec<BlobMetadataEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobMetadataEntry {
    #[serde(rename = "type")]
    pub blob_type: String,
    #[serde(rename = "snapshot-id")]
    pub snapshot_id: i64,
    #[serde(rename = "sequence-number")]
    pub sequence_number: i64,
    pub fields: Vec<i32>,
    #[serde(default)]
    pub properties: BTreeMap<String, String>,
}

/// Build Iceberg `StatisticsFile` metadata omitting `rustlake-table-code-v1` from
/// `blob-metadata` for PyIceberg 0.12 compatibility (the Puffin `.stats` footer
/// itself still lists all blobs).
pub fn build_statistics_file_metadata(
    snapshot_id: i64,
    statistics_path: impl Into<String>,
    file_size_in_bytes: usize,
    file_footer_size_in_bytes: usize,
    blobs: &[Blob],
) -> StatisticsFileMetadata {
    let blob_metadata = blobs
        .iter()
        .filter(|b| b.blob_type != RUSTLAKE_TABLE_CODE_V1)
        .map(|b| BlobMetadataEntry {
            blob_type: b.blob_type.clone(),
            snapshot_id: b.snapshot_id,
            sequence_number: b.sequence_number,
            fields: b.fields.clone(),
            properties: b.properties.clone(),
        })
        .collect();
    StatisticsFileMetadata {
        snapshot_id,
        statistics_path: statistics_path.into(),
        file_size_in_bytes,
        file_footer_size_in_bytes,
        blob_metadata,
    }
}

/// Like [`build_statistics_file_metadata`], for blobs held in their stored form. The code blob is
/// still left out of `blob-metadata`.
pub fn build_statistics_file_metadata_raw(
    snapshot_id: i64,
    statistics_path: impl Into<String>,
    file_size_in_bytes: usize,
    file_footer_size_in_bytes: usize,
    blobs: &[RawBlob],
) -> StatisticsFileMetadata {
    let blob_metadata = blobs
        .iter()
        .filter(|b| b.blob_type != RUSTLAKE_TABLE_CODE_V1)
        .map(|b| BlobMetadataEntry {
            blob_type: b.blob_type.clone(),
            snapshot_id: b.snapshot_id,
            sequence_number: b.sequence_number,
            fields: b.fields.clone(),
            properties: b.properties.clone(),
        })
        .collect();
    StatisticsFileMetadata {
        snapshot_id,
        statistics_path: statistics_path.into(),
        file_size_in_bytes,
        file_footer_size_in_bytes,
        blob_metadata,
    }
}

/// Write Puffin v1 bytes, returning `(file_bytes, footer_size_in_bytes)`.
pub fn write(blobs: &[Blob], created_by: &str) -> Result<(Vec<u8>, usize)> {
    if blobs.len() > MAX_BLOBS {
        return Err(IceAgeError::Puffin(format!(
            "too many Puffin blobs ({} > {})",
            blobs.len(),
            MAX_BLOBS
        )));
    }
    let raw = blobs
        .iter()
        .map(RawBlob::from_blob)
        .collect::<Result<Vec<_>>>()?;
    write_raw(&raw, created_by)
}

/// Write Puffin v1 bytes from blobs that are already compressed, leaving their bytes and
/// `compression-codec` untouched. Returns `(file_bytes, footer_size_in_bytes)`.
pub fn write_raw(blobs: &[RawBlob], created_by: &str) -> Result<(Vec<u8>, usize)> {
    if blobs.len() > MAX_BLOBS {
        return Err(IceAgeError::Puffin(format!(
            "too many Puffin blobs ({} > {})",
            blobs.len(),
            MAX_BLOBS
        )));
    }
    let mut out = Vec::with_capacity(4096);
    out.extend_from_slice(MAGIC);

    let mut metas = Vec::with_capacity(blobs.len());
    for b in blobs {
        let offset = out.len();
        out.extend_from_slice(&b.stored);
        metas.push(FooterBlobMeta {
            blob_type: b.blob_type.clone(),
            fields: b.fields.clone(),
            snapshot_id: b.snapshot_id,
            sequence_number: b.sequence_number,
            offset,
            length: b.stored.len(),
            properties: b.properties.clone(),
            compression_codec: b.codec.clone(),
        });
    }

    let mut footer_props = BTreeMap::new();
    footer_props.insert("created-by".to_string(), created_by.to_string());
    let footer_doc = FooterJson {
        blobs: metas,
        properties: footer_props,
    };
    let payload = serde_json::to_vec(&footer_doc)?;
    let payload_len = i32::try_from(payload.len())
        .map_err(|_| IceAgeError::Puffin("Puffin footer exceeds i32 length".into()))?;

    let mut footer = Vec::with_capacity(payload.len() + 16);
    footer.extend_from_slice(MAGIC);
    footer.extend_from_slice(&payload);
    footer.extend_from_slice(&payload_len.to_le_bytes());
    footer.extend_from_slice(&0u32.to_le_bytes()); // flags = 0 (uncompressed footer)
    footer.extend_from_slice(MAGIC);

    let footer_len = footer.len();
    out.extend_from_slice(&footer);
    Ok((out, footer_len))
}

/// Parse and bounds-check the footer. Returns the blob entries and the end of the blob area.
fn parse_footer(data: &[u8]) -> Result<(Vec<FooterBlobMeta>, usize)> {
    if data.len() < 20 || &data[..4] != MAGIC || &data[data.len() - 4..] != MAGIC {
        return Err(IceAgeError::Puffin("not a Puffin file".into()));
    }
    let flags = u32::from_le_bytes(
        data[data.len() - 8..data.len() - 4]
            .try_into()
            .map_err(|_| IceAgeError::Puffin("corrupt flags".into()))?,
    );
    if flags & 1 != 0 {
        return Err(IceAgeError::Puffin(
            "LZ4-compressed Puffin footers are not supported".into(),
        ));
    }
    let footer_size = i32::from_le_bytes(
        data[data.len() - 12..data.len() - 8]
            .try_into()
            .map_err(|_| IceAgeError::Puffin("corrupt footer size".into()))?,
    );
    if footer_size < 0 {
        return Err(IceAgeError::Puffin(
            "corrupt Puffin footer: negative size".into(),
        ));
    }
    let footer_size_usize = footer_size as usize;
    let footer_end = data.len() - 12;
    if footer_size_usize + 8 > footer_end {
        return Err(IceAgeError::Puffin(
            "corrupt Puffin footer: out of bounds".into(),
        ));
    }
    let start = footer_end - footer_size_usize;
    if start < 8 || &data[start - 4..start] != MAGIC {
        return Err(IceAgeError::Puffin(
            "corrupt Puffin footer: missing footer magic".into(),
        ));
    }

    let footer_json: FooterJson = serde_json::from_slice(&data[start..footer_end])
        .map_err(|e| IceAgeError::Puffin(format!("invalid Puffin footer JSON: {e}")))?;

    if footer_json.blobs.len() > MAX_BLOBS {
        return Err(IceAgeError::Puffin(format!(
            "Puffin file exceeds maximum blob count ({} > {})",
            footer_json.blobs.len(),
            MAX_BLOBS
        )));
    }

    Ok((footer_json.blobs, start - 4))
}

/// Read a Puffin v1 file without decompressing: each blob keeps its stored bytes and codec, so
/// blobs in a codec IceAge cannot decode can still be copied. Same footer validation as [`read`].
pub fn read_raw(data: &[u8]) -> Result<Vec<RawBlob>> {
    let (metas, blob_area_end) = parse_footer(data)?;
    let mut blobs = Vec::with_capacity(metas.len());
    for m in metas {
        let raw = blob_slice(data, &m, blob_area_end)?;
        blobs.push(RawBlob {
            blob_type: m.blob_type,
            snapshot_id: m.snapshot_id,
            sequence_number: m.sequence_number,
            stored: raw.to_vec(),
            fields: m.fields,
            codec: m.compression_codec,
            properties: m.properties,
        });
    }
    Ok(blobs)
}

fn blob_slice<'a>(data: &'a [u8], m: &FooterBlobMeta, blob_area_end: usize) -> Result<&'a [u8]> {
    let end = m.offset.checked_add(m.length).ok_or_else(|| {
        IceAgeError::Puffin(format!(
            "corrupt Puffin blob range overflow: offset={}, length={}",
            m.offset, m.length
        ))
    })?;
    if m.offset < 4 || end > blob_area_end {
        return Err(IceAgeError::Puffin(format!(
            "corrupt Puffin blob range: offset={}, length={}, area_end={blob_area_end}",
            m.offset, m.length
        )));
    }
    Ok(&data[m.offset..end])
}

/// Read and validate a Puffin v1 file with strict bounds and decompression bomb caps.
pub fn read(data: &[u8]) -> Result<Vec<Blob>> {
    let (metas, blob_area_end) = parse_footer(data)?;
    let mut blobs = Vec::with_capacity(metas.len());
    let mut total_decompressed: usize = 0;
    for m in metas {
        let remaining_budget = MAX_DECOMPRESSED_BYTES.saturating_sub(total_decompressed);
        let raw = blob_slice(data, &m, blob_area_end)?;
        let payload = decompress(m.compression_codec.as_deref(), raw, remaining_budget)?;
        total_decompressed = total_decompressed
            .checked_add(payload.len())
            .ok_or_else(|| {
                IceAgeError::Puffin(format!(
                "Puffin file total decompressed bytes exceed {MAX_DECOMPRESSED_BYTES} byte limit"
            ))
            })?;
        if total_decompressed > MAX_DECOMPRESSED_BYTES {
            return Err(IceAgeError::Puffin(format!(
                "Puffin file total decompressed bytes exceed {MAX_DECOMPRESSED_BYTES} byte limit"
            )));
        }
        blobs.push(Blob {
            blob_type: m.blob_type,
            snapshot_id: m.snapshot_id,
            sequence_number: m.sequence_number,
            payload,
            fields: m.fields,
            codec: m.compression_codec,
            properties: m.properties,
        });
    }
    Ok(blobs)
}

#[cfg(not(feature = "native"))]
fn zstd_unavailable() -> IceAgeError {
    IceAgeError::Puffin("the zstd codec needs the `native` feature of iceage-core".into())
}

fn compress(codec: Option<&str>, data: &[u8]) -> Result<Vec<u8>> {
    match codec {
        None => Ok(data.to_vec()),
        #[cfg(not(feature = "native"))]
        Some("zstd") => Err(zstd_unavailable()),
        #[cfg(feature = "native")]
        Some("zstd") => {
            let mut encoder = zstd::stream::Encoder::new(Vec::new(), 3)
                .map_err(|e| IceAgeError::Puffin(format!("zstd init failed: {e}")))?;
            encoder
                .include_contentsize(true)
                .map_err(|e| IceAgeError::Puffin(format!("zstd header failed: {e}")))?;
            std::io::Write::write_all(&mut encoder, data)
                .map_err(|e| IceAgeError::Puffin(format!("zstd write failed: {e}")))?;
            encoder
                .finish()
                .map_err(|e| IceAgeError::Puffin(format!("zstd finish failed: {e}")))
        }
        Some(other) => Err(IceAgeError::Puffin(format!("unsupported codec {other:?}"))),
    }
}

fn decompress(codec: Option<&str>, data: &[u8], max_bytes: usize) -> Result<Vec<u8>> {
    match codec {
        None => {
            if data.len() > max_bytes {
                return Err(IceAgeError::Puffin(format!(
                    "Puffin blob exceeds {MAX_DECOMPRESSED_BYTES} byte limit"
                )));
            }
            Ok(data.to_vec())
        }
        #[cfg(not(feature = "native"))]
        Some("zstd") => Err(zstd_unavailable()),
        #[cfg(feature = "native")]
        Some("zstd") => {
            let decoder = zstd::stream::Decoder::new(data)
                .map_err(|e| IceAgeError::Puffin(format!("zstd decode init failed: {e}")))?;
            let mut out = Vec::new();
            let mut limited = decoder.take((max_bytes + 1) as u64);
            limited
                .read_to_end(&mut out)
                .map_err(|e| IceAgeError::Puffin(format!("zstd decode failed: {e}")))?;
            if out.len() > max_bytes {
                return Err(IceAgeError::Puffin(format!(
                    "Puffin blob exceeds {MAX_DECOMPRESSED_BYTES} byte limit"
                )));
            }
            Ok(out)
        }
        Some(other) => Err(IceAgeError::Puffin(format!("unsupported codec {other:?}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "native")] // zstd codec
    #[test]
    fn puffin_round_trip_and_pyiceberg_metadata() {
        let mut props = BTreeMap::new();
        props.insert("sha256".into(), "abc".repeat(21) + "a");
        props.insert("version".into(), "1.0.0".into());
        props.insert("kind".into(), "wasm".into());

        let code_blob = Blob::new_table_code(42, 3, b"tar-payload".to_vec(), props);
        let stats_blob = Blob {
            blob_type: "apache-datasketches-theta-v1".into(),
            snapshot_id: 42,
            sequence_number: 3,
            payload: b"sketch".to_vec(),
            fields: vec![1],
            codec: None,
            properties: BTreeMap::new(),
        };

        let (bytes, footer_size) =
            write(&[stats_blob.clone(), code_blob.clone()], "iceage 0.1").unwrap();
        assert!(footer_size > 20);
        let decoded = read(&bytes).unwrap();
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[0], stats_blob);
        assert_eq!(decoded[1], code_blob);

        let only_code_meta = build_statistics_file_metadata(
            42,
            "s3://warehouse/ns/t/metadata/42.stats",
            bytes.len(),
            footer_size,
            &[code_blob],
        );
        assert!(only_code_meta.blob_metadata.is_empty());

        let mixed_meta = build_statistics_file_metadata(
            42,
            "s3://warehouse/ns/t/metadata/42.stats",
            bytes.len(),
            footer_size,
            &decoded,
        );
        assert_eq!(mixed_meta.blob_metadata.len(), 1);
        assert_eq!(
            mixed_meta.blob_metadata[0].blob_type,
            "apache-datasketches-theta-v1"
        );
    }

    #[cfg(feature = "native")] // zstd codec
    #[test]
    fn puffin_rejects_bad_magic_lz4_and_corrupt_offsets() {
        assert!(read(b"short").is_err());
        let (mut bytes, _) = write(&[], "iceage 0.1").unwrap();
        // Flip LZ4 flag bit 0
        let len = bytes.len();
        bytes[len - 8] |= 1;
        assert!(read(&bytes).unwrap_err().to_string().contains("LZ4"));

        // Corrupt blob offset beyond area
        let blob = Blob::new_table_code(1, 1, b"hello".to_vec(), BTreeMap::new());
        let (raw, _) = write(&[blob], "iceage 0.1").unwrap();
        let tampered = String::from_utf8_lossy(&raw);
        assert!(tampered.contains("rustlake-table-code-v1"));

        let mut bad_footer = Vec::from(&b"PFA1"[..]);
        let bad_json = br#"{"blobs":[{"type":"rustlake-table-code-v1","fields":[],"snapshot-id":1,"sequence-number":1,"offset":4,"length":99999,"properties":{}}],"properties":{}}"#;
        bad_footer.extend_from_slice(b"PFA1");
        bad_footer.extend_from_slice(bad_json);
        bad_footer.extend_from_slice(&(bad_json.len() as i32).to_le_bytes());
        bad_footer.extend_from_slice(&0u32.to_le_bytes());
        bad_footer.extend_from_slice(b"PFA1");
        assert!(read(&bad_footer)
            .unwrap_err()
            .to_string()
            .contains("corrupt Puffin blob range"));
    }

    #[cfg(feature = "native")] // zstd codec
    #[test]
    fn puffin_blocks_decompression_bomb() {
        // 65 MiB of zeros compresses tiny in zstd, must fail MAX_DECOMPRESSED_BYTES check.
        let bomb_payload = vec![0u8; MAX_DECOMPRESSED_BYTES + 1024];
        let blob = Blob::new_table_code(7, 1, bomb_payload, BTreeMap::new());
        let (bytes, _) = write(&[blob], "iceage 0.1").unwrap();
        let err = read(&bytes).unwrap_err().to_string();
        assert!(err.contains("exceeds"), "unexpected error: {err}");
    }

    #[cfg(feature = "native")] // zstd codec
    #[test]
    fn puffin_blocks_multi_blob_amplification_bomb() {
        // 4 x 32 MiB = 128 MiB cumulative (> 64 MiB MAX_DECOMPRESSED_BYTES)
        let part = vec![0u8; 32 * 1024 * 1024];
        let blobs: Vec<Blob> = (0..4)
            .map(|i| Blob::new_table_code(i + 1, i + 1, part.clone(), BTreeMap::new()))
            .collect();
        let (bytes, _) = write(&blobs, "iceage 0.1").unwrap();
        let err = read(&bytes).unwrap_err().to_string();
        assert!(
            err.contains("exceeds") || err.contains("exceed"),
            "expected cumulative decompression limit error, got: {err}"
        );
    }

    #[test]
    fn puffin_caps_blob_count() {
        let blobs: Vec<Blob> = (0..=MAX_BLOBS)
            .map(|i| Blob {
                blob_type: "custom".into(),
                snapshot_id: i as i64,
                sequence_number: 1,
                payload: vec![1],
                fields: vec![],
                codec: None,
                properties: BTreeMap::new(),
            })
            .collect();
        assert!(write(&blobs, "iceage 0.1").is_err());
    }
}
