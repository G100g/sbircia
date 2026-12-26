//! Minimal safe wrapper around libarchive (always present on Arch: pacman depends on it).
//! One API for zip, 7z, rar, tar.{gz,bz2,xz,zst}, iso, cpio, …
//!
//! Paths coming from an archive are untrusted: `normalize` drops entries with `..` or an
//! absolute path, so extraction never writes outside the destination folder.

use anyhow::{bail, Context};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

#[repr(C)]
struct RawArchive {
    _p: [u8; 0],
}
#[repr(C)]
struct RawEntry {
    _p: [u8; 0],
}

#[link(name = "archive")]
extern "C" {
    fn archive_read_new() -> *mut RawArchive;
    fn archive_read_support_filter_all(a: *mut RawArchive) -> c_int;
    fn archive_read_support_format_all(a: *mut RawArchive) -> c_int;
    fn archive_read_open_filename(a: *mut RawArchive, name: *const c_char, block: usize) -> c_int;
    fn archive_read_next_header(a: *mut RawArchive, entry: *mut *mut RawEntry) -> c_int;
    fn archive_read_data(a: *mut RawArchive, buf: *mut c_void, size: usize) -> isize;
    fn archive_read_data_skip(a: *mut RawArchive) -> c_int;
    fn archive_read_free(a: *mut RawArchive) -> c_int;
    fn archive_error_string(a: *mut RawArchive) -> *const c_char;

    fn archive_entry_pathname(e: *mut RawEntry) -> *const c_char;
    fn archive_entry_pathname_utf8(e: *mut RawEntry) -> *const c_char;
    fn archive_entry_size(e: *mut RawEntry) -> i64;
    fn archive_entry_size_is_set(e: *mut RawEntry) -> c_int;
    fn archive_entry_mtime(e: *mut RawEntry) -> i64;
    fn archive_entry_filetype(e: *mut RawEntry) -> u32;
    fn archive_entry_is_encrypted(e: *mut RawEntry) -> c_int;
}

const ARCHIVE_OK: c_int = 0;
const ARCHIVE_EOF: c_int = 1;
const ARCHIVE_WARN: c_int = -20;

const AE_IFMT: u32 = 0o170000;
const AE_IFREG: u32 = 0o100000;
const AE_IFDIR: u32 = 0o040000;
const AE_IFLNK: u32 = 0o120000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    Link,
    Other,
}

#[derive(Debug, Clone)]
pub struct Entry {
    /// Normalized: "dir/sub/file.txt", no leading "./", no trailing "/".
    pub path: String,
    pub kind: Kind,
    pub size: Option<u64>,
    /// Unix time, 0 if unknown.
    pub mtime: i64,
    pub encrypted: bool,
}

struct Reader(*mut RawArchive);

impl Reader {
    fn open(path: &Path) -> anyhow::Result<Self> {
        let cpath = CString::new(path.as_os_str().as_bytes()).context("path contains NUL")?;
        // SAFETY: plain libarchive calls on a handle we own; freed in Drop.
        unsafe {
            let a = archive_read_new();
            if a.is_null() {
                bail!("libarchive: out of memory");
            }
            let reader = Reader(a);
            archive_read_support_filter_all(a);
            archive_read_support_format_all(a);
            if archive_read_open_filename(a, cpath.as_ptr(), 64 * 1024) != ARCHIVE_OK {
                bail!("{}", reader.error());
            }
            Ok(reader)
        }
    }

    fn error(&self) -> String {
        // SAFETY: the string belongs to the archive handle, copied right away.
        unsafe {
            let s = archive_error_string(self.0);
            if s.is_null() {
                "unknown libarchive error".into()
            } else {
                CStr::from_ptr(s).to_string_lossy().into_owned()
            }
        }
    }

    /// Next entry, None at the end.
    fn next(&mut self) -> anyhow::Result<Option<Entry>> {
        let mut raw: *mut RawEntry = std::ptr::null_mut();
        // SAFETY: `raw` is owned by the archive and only read before the next header.
        unsafe {
            match archive_read_next_header(self.0, &mut raw) {
                ARCHIVE_OK | ARCHIVE_WARN => {}
                ARCHIVE_EOF => return Ok(None),
                _ => bail!("{}", self.error()),
            }
            let mut name = archive_entry_pathname_utf8(raw);
            if name.is_null() {
                name = archive_entry_pathname(raw);
            }
            let path = if name.is_null() { String::new() } else { CStr::from_ptr(name).to_string_lossy().into_owned() };
            let kind = match archive_entry_filetype(raw) & AE_IFMT {
                AE_IFREG => Kind::File,
                AE_IFDIR => Kind::Dir,
                AE_IFLNK => Kind::Link,
                // Some zips have no type bits: a trailing slash means directory.
                0 if path.ends_with('/') => Kind::Dir,
                0 => Kind::File,
                _ => Kind::Other,
            };
            let size = (archive_entry_size_is_set(raw) != 0).then(|| archive_entry_size(raw).max(0) as u64);
            let entry = Entry {
                path,
                kind,
                size,
                mtime: archive_entry_mtime(raw),
                encrypted: archive_entry_is_encrypted(raw) != 0,
            };
            Ok(Some(entry))
        }
    }

    fn skip(&mut self) {
        // SAFETY: valid handle.
        unsafe {
            archive_read_data_skip(self.0);
        }
    }

    /// Copy the data of the current entry to `out`.
    fn copy_data(&mut self, out: &mut impl Write) -> anyhow::Result<u64> {
        let mut buf = vec![0u8; 128 * 1024];
        let mut total = 0u64;
        loop {
            // SAFETY: buf is valid for buf.len() bytes.
            let n = unsafe { archive_read_data(self.0, buf.as_mut_ptr().cast(), buf.len()) };
            if n == 0 {
                return Ok(total);
            }
            if n < 0 {
                bail!("{}", self.error());
            }
            out.write_all(&buf[..n as usize])?;
            total += n as u64;
        }
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        // SAFETY: we own the handle.
        unsafe {
            archive_read_free(self.0);
        }
    }
}

/// "./a//b/" -> "a/b". None for paths that would escape the destination.
pub fn normalize(path: &str) -> Option<String> {
    if path.starts_with('/') {
        return None;
    }
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => return None,
            p => parts.push(p),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// All entries, at most `limit`. The bool is true if the archive has more.
pub fn list(archive: &Path, limit: usize) -> anyhow::Result<(Vec<Entry>, bool)> {
    let mut reader = Reader::open(archive)?;
    let mut entries = Vec::new();
    while let Some(mut entry) = reader.next()? {
        if entries.len() >= limit {
            return Ok((entries, true));
        }
        if let Some(path) = normalize(&entry.path) {
            entry.path = path;
            entries.push(entry);
        }
        reader.skip();
    }
    Ok((entries, false))
}

/// Read into memory every regular file whose normalized path satisfies `want`, in one
/// pass. Fails if their total size goes over `max_total` bytes (zip bombs).
pub fn read_files(
    archive: &Path,
    want: impl Fn(&str) -> bool,
    max_total: u64,
) -> anyhow::Result<std::collections::HashMap<String, Vec<u8>>> {
    let mut reader = Reader::open(archive)?;
    let mut files = std::collections::HashMap::new();
    let mut total = 0u64;
    while let Some(entry) = reader.next()? {
        let path = normalize(&entry.path).filter(|p| entry.kind == Kind::File && want(p));
        let Some(path) = path else {
            reader.skip();
            continue;
        };
        let mut data = Vec::with_capacity(entry.size.unwrap_or(0).min(64 << 20) as usize);
        total += reader.copy_data(&mut data).with_context(|| entry.path.clone())?;
        if total > max_total {
            bail!("the archive content is larger than {} MB", max_total >> 20);
        }
        files.insert(path, data);
    }
    Ok(files)
}

/// Files read from an archive, by normalized path.
pub type Files = std::collections::HashMap<String, Vec<u8>>;

/// List the entries (at most `limit`) and read, in the same pass, the regular files that
/// `want` picks. `want` sees the normalized paths in archive order, so it can stop asking
/// (the first image of a comic). Fails if the data read goes over `max_total` bytes.
pub fn scan(
    archive: &Path,
    mut want: impl FnMut(&str) -> bool,
    limit: usize,
    max_total: u64,
) -> anyhow::Result<(Vec<Entry>, Files)> {
    let mut reader = Reader::open(archive)?;
    let mut entries = Vec::new();
    let mut files = std::collections::HashMap::new();
    let mut total = 0u64;
    while let Some(mut entry) = reader.next()? {
        if entries.len() >= limit {
            break;
        }
        let Some(path) = normalize(&entry.path) else {
            reader.skip();
            continue;
        };
        entry.path = path;
        if entry.kind == Kind::File && !entry.encrypted && want(&entry.path) {
            let mut data = Vec::with_capacity(entry.size.unwrap_or(0).min(64 << 20) as usize);
            total += reader.copy_data(&mut data).with_context(|| entry.path.clone())?;
            if total > max_total {
                bail!("the archive content is larger than {} MB", max_total >> 20);
            }
            files.insert(entry.path.clone(), data);
        } else {
            reader.skip();
        }
        entries.push(entry);
    }
    Ok((entries, files))
}

/// Extract `target` (a file or a whole folder; "" = everything) so that `target` itself
/// becomes `dest`. Returns the number of entries written.
/// Symlinks and special files are skipped: we only need regular files and folders.
pub fn extract(archive: &Path, target: &str, dest: &Path) -> anyhow::Result<usize> {
    let mut reader = Reader::open(archive)?;
    let prefix = format!("{target}/");
    let mut written = 0;
    while let Some(entry) = reader.next()? {
        let Some(path) = normalize(&entry.path) else {
            reader.skip();
            continue;
        };
        let rel = if target.is_empty() {
            Some(path.as_str())
        } else if path == target {
            Some("")
        } else {
            path.strip_prefix(&prefix)
        };
        let Some(rel) = rel else {
            reader.skip();
            continue;
        };
        let out: PathBuf = if rel.is_empty() { dest.to_path_buf() } else { dest.join(rel) };
        match entry.kind {
            Kind::Dir => {
                std::fs::create_dir_all(&out).with_context(|| out.display().to_string())?;
                written += 1;
            }
            Kind::File => {
                if let Some(parent) = out.parent() {
                    std::fs::create_dir_all(parent).with_context(|| parent.display().to_string())?;
                }
                let mut file = std::fs::File::create(&out).with_context(|| out.display().to_string())?;
                if let Err(e) = reader.copy_data(&mut file) {
                    drop(file);
                    let _ = std::fs::remove_file(&out);
                    if entry.encrypted {
                        bail!("{} is encrypted (password-protected archives are not supported)", entry.path);
                    }
                    return Err(e.context(entry.path));
                }
                if entry.mtime > 0 {
                    let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(entry.mtime as u64);
                    let _ = file.set_modified(time);
                }
                written += 1;
                // A single file: no need to read the rest of the archive.
                if rel.is_empty() {
                    break;
                }
            }
            Kind::Link | Kind::Other => reader.skip(),
        }
    }
    if written == 0 {
        bail!("{target:?} not found in the archive");
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_rejects_escapes() {
        assert_eq!(normalize("./a//b/").as_deref(), Some("a/b"));
        assert_eq!(normalize("a/./b.txt").as_deref(), Some("a/b.txt"));
        assert_eq!(normalize("../etc/passwd"), None);
        assert_eq!(normalize("a/../../x"), None);
        assert_eq!(normalize("/etc/passwd"), None);
        assert_eq!(normalize("./"), None);
    }

    /// Build a tar with bsdtar (part of libarchive, like the library we test).
    fn sample(dir: &Path) -> PathBuf {
        let src = dir.join("src");
        std::fs::create_dir_all(src.join("docs/sub")).unwrap();
        std::fs::write(src.join("docs/sub/nota.txt"), "ciao").unwrap();
        std::fs::write(src.join("docs/leggimi.md"), "# x").unwrap();
        std::fs::write(src.join("top.bin"), vec![7u8; 300_000]).unwrap();
        let out = dir.join("sample.tar.zst");
        let ok = std::process::Command::new("bsdtar")
            .args(["--zstd", "-cf"])
            .arg(&out)
            .arg("-C")
            .arg(&src)
            .arg(".")
            .status()
            .unwrap()
            .success();
        assert!(ok);
        out
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("sbircia-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn list_and_extract() {
        let dir = tmp("extract");
        let archive = sample(&dir);

        let (entries, truncated) = list(&archive, 1000).unwrap();
        assert!(!truncated);
        let names: Vec<_> = entries.iter().map(|e| e.path.as_str()).collect();
        assert!(names.contains(&"docs/sub/nota.txt"), "{names:?}");
        let top = entries.iter().find(|e| e.path == "top.bin").unwrap();
        assert_eq!((top.kind, top.size), (Kind::File, Some(300_000)));
        assert_eq!(list(&archive, 2).unwrap().1, true);

        // One file: `dest` is the file itself.
        let one = dir.join("out/nota.txt");
        assert_eq!(extract(&archive, "docs/sub/nota.txt", &one).unwrap(), 1);
        assert_eq!(std::fs::read_to_string(&one).unwrap(), "ciao");

        // A folder: its content goes under `dest`.
        let docs = dir.join("out/docs-copy");
        extract(&archive, "docs", &docs).unwrap();
        assert_eq!(std::fs::read_to_string(docs.join("sub/nota.txt")).unwrap(), "ciao");
        assert!(docs.join("leggimi.md").is_file());

        // Everything.
        let all = dir.join("out/all");
        extract(&archive, "", &all).unwrap();
        assert_eq!(std::fs::metadata(all.join("top.bin")).unwrap().len(), 300_000);

        assert!(extract(&archive, "missing.txt", &dir.join("out/x")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
