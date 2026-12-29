use crate::{ModelError, ModelResult};
use serde::{de::DeserializeOwned, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone)]
pub struct SaveReport {
    pub path: PathBuf,
    pub backup_path: Option<PathBuf>,
    pub bytes_written: usize,
}

pub fn load_json<T: DeserializeOwned>(path: impl AsRef<Path>) -> ModelResult<T> {
    let path = path.as_ref();
    let raw = fs::read_to_string(path).map_err(|source| ModelError::Io {
        path: path.display().to_string(),
        source,
    })?;
    serde_json::from_str(&raw).map_err(|source| ModelError::JsonRead {
        path: path.display().to_string(),
        source,
    })
}

/// Atomically writes JSON to a sibling temporary file in the same directory and renames.
pub fn save_json_atomic<T: Serialize>(
    path: impl AsRef<Path>,
    value: &T,
) -> ModelResult<SaveReport> {
    save_json_atomic_inner(path.as_ref(), value, true)
}

/// Atomically serialize and rename `value` into `path` without calling synchronous `fsync()`
/// on the calling thread (for interactive GUI saves that delegate `fsync()` to a background
/// durability worker).
pub fn save_json_atomic_no_fsync<T: Serialize>(
    path: impl AsRef<Path>,
    value: &T,
) -> ModelResult<SaveReport> {
    save_json_atomic_inner(path.as_ref(), value, false)
}

fn save_json_atomic_inner<T: Serialize>(
    path: &Path,
    value: &T,
    fsync_inline: bool,
) -> ModelResult<SaveReport> {
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    write_bytes_atomic_with_fsync(path, &bytes, fsync_inline)?;
    Ok(SaveReport {
        path: path.to_path_buf(),
        backup_path: None,
        bytes_written: bytes.len(),
    })
}

/// Backs up any existing target into a sibling `.versions/` directory before atomic overwrite.
pub fn save_json_versioned<T: Serialize>(
    path: impl AsRef<Path>,
    value: &T,
) -> ModelResult<SaveReport> {
    let path = path.as_ref();
    let backup_path = if path.exists() {
        Some(backup_existing(path)?)
    } else {
        None
    };
    let mut report = save_json_atomic(path, value)?;
    report.backup_path = backup_path;
    Ok(report)
}

pub(crate) fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> ModelResult<()> {
    write_bytes_atomic_with_fsync(path, bytes, true)
}

pub(crate) fn write_bytes_atomic_with_fsync(
    path: &Path,
    bytes: &[u8],
    fsync_inline: bool,
) -> ModelResult<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    if !parent.as_os_str().is_empty() {
        fs::create_dir_all(parent).map_err(|source| ModelError::Io {
            path: parent.display().to_string(),
            source,
        })?;
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("vcue_file");
    let pid = std::process::id();
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{name}.tmp.{pid}.{seq}"));

    let write_res = (|| -> std::io::Result<()> {
        let mut f = OpenOptions::new().create_new(true).write(true).open(&tmp)?;
        f.write_all(bytes)?;
        if fsync_inline {
            f.sync_all()?;
        }
        Ok(())
    })();

    if let Err(source) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(ModelError::Io {
            path: tmp.display().to_string(),
            source,
        });
    }

    fs::rename(&tmp, path).map_err(|source| {
        let _ = fs::remove_file(&tmp);
        ModelError::Io {
            path: path.display().to_string(),
            source,
        }
    })?;
    Ok(())
}

fn backup_existing(path: &Path) -> ModelResult<PathBuf> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let versions_dir = parent.join(".versions");
    fs::create_dir_all(&versions_dir).map_err(|source| ModelError::Io {
        path: versions_dir.display().to_string(),
        source,
    })?;

    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("json");
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let backup = versions_dir.join(format!("{stem}.v{ts}_{seq}.{ext}"));

    let existing = fs::read(path).map_err(|source| ModelError::Io {
        path: path.display().to_string(),
        source,
    })?;
    write_bytes_atomic(&backup, &existing)?;
    Ok(backup)
}

const SHA256_K: [u32; 64] = [
    0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5, 0x3956_c25b, 0x59f1_11f1, 0x923f_82a4,
    0xab1c_5ed5, 0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3, 0x72be_5d74, 0x80de_b1fe,
    0x9bdc_06a7, 0xc19b_f174, 0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc, 0x2de9_2c6f,
    0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da, 0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7,
    0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967, 0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc,
    0x5338_0d13, 0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85, 0xa2bf_e8a1, 0xa81a_664b,
    0xc24b_8b70, 0xc76c_51a3, 0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070, 0x19a4_c116,
    0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5, 0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
    0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208, 0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7,
    0xc671_78f2,
];

struct Sha256 {
    state: [u32; 8],
    buf: [u8; 64],
    buf_len: usize,
    total_bytes: u64,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            state: [
                0x6a09_e667, 0xbb67_ae85, 0x3c6e_f372, 0xa54f_f53a, 0x510e_527f, 0x9b05_688c,
                0x1f83_d9ab, 0x5be0_cd19,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_bytes: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_bytes = self.total_bytes.wrapping_add(data.len() as u64);
        if self.buf_len > 0 {
            let need = 64 - self.buf_len;
            let take = need.min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    fn finalize_hex(mut self) -> String {
        let bit_len = self.total_bytes.wrapping_mul(8);
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            self.buf[self.buf_len..64].fill(0);
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }
        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        self.compress(&block);

        let mut out = String::with_capacity(64);
        for word in self.state {
            for b in word.to_be_bytes() {
                const HEX: &[u8; 16] = b"0123456789abcdef";
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0x0f) as usize] as char);
            }
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        let delta = [a, b, c, d, e, f, g, h];
        for (dst, add) in self.state.iter_mut().zip(delta) {
            *dst = dst.wrapping_add(add);
        }
    }
}

/// Computes lowercase hex SHA-256 of an in-memory byte slice (pure Rust, Layer 0).
pub fn sha256_bytes(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize_hex()
}

/// Streams a file from disk and returns its lowercase hex SHA-256 digest (pure Rust, Layer 0).
pub fn sha256_file(path: &Path) -> Result<String, ModelError> {
    let dummy = AtomicBool::new(false);
    Ok(sha256_file_cancellable(path, &dummy)?.unwrap_or_default())
}

/// Cancellable streaming SHA-256 over 64 KiB chunks; returns `Ok(None)` as soon as `cancel` flips.
pub fn sha256_file_cancellable(
    path: &Path,
    cancel: &AtomicBool,
) -> Result<Option<String>, ModelError> {
    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }
    let mut file = File::open(path).map_err(|source| ModelError::Io {
        path: path.display().to_string(),
        source,
    })?;
    let mut hasher = Sha256::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let n = file.read(&mut chunk).map_err(|source| ModelError::Io {
            path: path.display().to_string(),
            source,
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&chunk[..n]);
    }
    Ok(Some(hasher.finalize_hex()))
}
