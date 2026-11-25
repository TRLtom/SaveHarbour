//! Blob files: `SSB1`, a flags byte, then (zstd) content.

use super::Store;
use crate::error::{Error, IoExt, Result};
use crate::model::Hash;
use crate::seam::Site;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 4] = b"SSB1";
const FLAG_ZSTD: u8 = 0b01;
const ZSTD_LEVEL: i32 = 3;
const CHUNK: usize = 128 * 1024;

impl Store {
    /// Where a blob lives.
    pub fn blob_path(&self, hash: &Hash) -> PathBuf {
        let hex = hash.hex();
        self.root.join("blobs").join(&hex[..2]).join(format!("{hex}.zst"))
    }

    /// Store the content of `path`, opened read-only (S7). Returns hash and size.
    ///
    /// Fails with [`Error::Changed`] if the content differs between passes.
    pub fn put_file(&self, path: &Path) -> Result<(Hash, u64)> {
        let mut f = File::open(path).at(path)?;
        let (hash, size) = hash_reader(&mut f).at(path)?;
        self.put(&hash, size, || File::open(path).at(path), path)?;
        Ok((hash, size))
    }

    /// Store a byte slice.
    pub fn put_bytes(&self, bytes: &[u8]) -> Result<Hash> {
        let hash = Hash::of(bytes);
        self.put(&hash, bytes.len() as u64, || Ok(bytes), Path::new("<memory>"))?;
        Ok(hash)
    }

    fn put<R: Read>(
        &self,
        hash: &Hash,
        size: u64,
        open: impl FnOnce() -> Result<R>,
        what: &Path,
    ) -> Result<()> {
        let dest = self.blob_path(hash);
        if dest.exists() {
            if self.check_blob(hash, Some(size)).is_ok() {
                // Deduplicated. Mark it fresh so that GC's grace period restarts.
                return self.fsx.touch(Site::Blob, &dest, self.clock.now().into());
            }
            self.set_aside(&dest)?;
        }
        let mut src = open()?;
        self.fsx.write_atomic(Site::Blob, &dest, |w| {
            w.write_all(MAGIC).and_then(|()| w.write_all(&[FLAG_ZSTD])).at(&dest)?;
            let mut enc = zstd::Encoder::new(w, ZSTD_LEVEL).at(&dest)?;
            let mut hasher = blake3::Hasher::new();
            let mut buf = vec![0; CHUNK];
            loop {
                let n = read_some(&mut src, &mut buf).at(what)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
                enc.write_all(&buf[..n]).at(&dest)?;
            }
            enc.finish().at(&dest)?;
            match Hash::from(hasher.finalize()) == *hash {
                true => Ok(()),
                false => Err(Error::Changed(what.to_owned())),
            }
        })
    }

    /// Never overwrite (S8): set a damaged blob aside, so it can be written anew.
    fn set_aside(&self, dest: &Path) -> Result<()> {
        let aside = dest.with_extension(format!("corrupt-{}", crate::model::new_ulid()));
        self.fsx.rename(Site::Blob, dest, &aside)
    }

    /// Store a blob file that comes from elsewhere. `fetch` writes the file as it
    /// is stored; it becomes visible only once its content is verified (S9).
    pub fn import_blob(
        &self,
        hash: &Hash,
        size: u64,
        fetch: impl FnOnce(&mut dyn Write) -> Result<()>,
    ) -> Result<()> {
        let dest = self.blob_path(hash);
        if dest.exists() {
            if self.check_blob(hash, Some(size)).is_ok() {
                return self.fsx.touch(Site::Blob, &dest, self.clock.now().into());
            }
            self.set_aside(&dest)?;
        }
        self.fsx.write_atomic(Site::Blob, &dest, |out| {
            let mut v = Verifier { out, head: Vec::new(), body: None, size, bad: false };
            let fetched = fetch(&mut v);
            let intact = !v.bad && (fetched.is_err() || v.matches(hash));
            match intact {
                true => fetched,
                false => Err(Error::Integrity(format!("blob {hash}: download is corrupt"))),
            }
        })
    }

    /// Stream a blob's content into `out`, verifying hash (and size, if known).
    /// On error `out` may hold partial data, so callers write to staging (S9).
    pub fn read_blob(&self, hash: &Hash, size: Option<u64>, out: &mut dyn Write) -> Result<u64> {
        let path = self.blob_path(hash);
        let corrupt = |why: &str| Error::Integrity(format!("blob {hash}: {why}"));
        let mut f = match File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::NotFound => return Err(corrupt("missing")),
            Err(e) => return Err(e).at(&path),
        };
        let mut head = [0u8; 5];
        f.read_exact(&mut head).map_err(|_| corrupt("truncated header"))?;
        if &head[..4] != MAGIC {
            return Err(corrupt("bad magic"));
        }
        let mut body: Box<dyn Read> = match head[4] {
            0 => Box::new(f),
            FLAG_ZSTD => Box::new(zstd::Decoder::new(f).map_err(|_| corrupt("bad zstd data"))?),
            _ => return Err(corrupt("unsupported flags")),
        };
        let mut hasher = blake3::Hasher::new();
        let mut total = 0u64;
        let mut buf = vec![0; CHUNK];
        loop {
            // A real I/O error is reported as such, anything else is corruption.
            let n = match read_some(&mut body, &mut buf) {
                Ok(n) => n,
                Err(e) if e.raw_os_error().is_some() => return Err(e).at(&path),
                Err(e) => return Err(corrupt(&e.to_string())),
            };
            if n == 0 {
                break;
            }
            total += n as u64;
            if size.is_some_and(|s| total > s) {
                return Err(corrupt("larger than recorded"));
            }
            hasher.update(&buf[..n]);
            out.write_all(&buf[..n]).at(&path)?;
        }
        if Hash::from(hasher.finalize()) != *hash || size.is_some_and(|s| s != total) {
            return Err(corrupt("content does not match"));
        }
        Ok(total)
    }

    /// Verify a blob without keeping its content.
    pub fn check_blob(&self, hash: &Hash, size: Option<u64>) -> Result<u64> {
        self.read_blob(hash, size, &mut io::sink())
    }

    /// Every blob hash present, with its file metadata.
    pub(super) fn blobs(&self) -> Result<Vec<(Hash, fs::Metadata)>> {
        let mut out = Vec::new();
        for dir in super::list(&self.root.join("blobs"))? {
            for f in super::list(&dir)? {
                let name = super::file_name(&f);
                let Some(hash) = name.strip_suffix(".zst").and_then(|h| Hash::from_hex(h).ok())
                else {
                    continue;
                };
                if self.blob_path(&hash) == f {
                    let meta = fs::metadata(&f).at(&f)?;
                    out.push((hash, meta));
                }
            }
        }
        Ok(out)
    }
}

/// Passes a blob file through while decoding and hashing it.
struct Verifier<'a> {
    out: &'a mut dyn Write,
    head: Vec<u8>,
    body: Option<Body>,
    size: u64,
    bad: bool,
}

enum Body {
    Plain(Box<Digest>),
    Zstd(Box<zstd::stream::write::Decoder<'static, Digest>>),
}

struct Digest {
    hasher: blake3::Hasher,
    total: u64,
    limit: u64,
}

impl Write for Digest {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.total += buf.len() as u64;
        if self.total > self.limit {
            return Err(io::Error::other("larger than recorded"));
        }
        self.hasher.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Verifier<'_> {
    fn decode(&mut self, buf: &[u8]) -> io::Result<()> {
        let need = (MAGIC.len() + 1 - self.head.len()).min(buf.len());
        let (head, rest) = buf.split_at(need);
        self.head.extend_from_slice(head);
        if self.body.is_none() && self.head.len() == MAGIC.len() + 1 {
            let digest = Digest { hasher: blake3::Hasher::new(), total: 0, limit: self.size };
            self.body = Some(match (self.head.starts_with(MAGIC), self.head[MAGIC.len()]) {
                (true, 0) => Body::Plain(Box::new(digest)),
                (true, FLAG_ZSTD) => {
                    Body::Zstd(Box::new(zstd::stream::write::Decoder::new(digest)?))
                }
                _ => return Err(io::Error::other("not a blob")),
            });
        }
        match &mut self.body {
            Some(Body::Plain(d)) => d.write_all(rest),
            Some(Body::Zstd(d)) => d.write_all(rest),
            None => Ok(()),
        }
    }

    fn matches(&mut self, hash: &Hash) -> bool {
        let digest = match &mut self.body {
            Some(Body::Plain(d)) => &mut **d,
            Some(Body::Zstd(d)) => {
                if d.flush().is_err() {
                    return false;
                }
                d.get_mut()
            }
            None => return false,
        };
        digest.total == self.size && Hash::from(digest.hasher.finalize()) == *hash
    }
}

impl Write for Verifier<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Err(e) = self.decode(buf) {
            self.bad = true;
            return Err(e);
        }
        self.out.write_all(buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// BLAKE3 and length of a stream.
pub(crate) fn hash_reader(r: &mut dyn Read) -> io::Result<(Hash, u64)> {
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0; CHUNK];
    let mut total = 0;
    loop {
        match read_some(r, &mut buf)? {
            0 => return Ok((hasher.finalize().into(), total)),
            n => {
                hasher.update(&buf[..n]);
                total += n as u64;
            }
        }
    }
}

fn read_some(r: &mut dyn Read, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        match r.read(buf) {
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            r => return r,
        }
    }
}
