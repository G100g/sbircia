//! MOBI, AZW and AZW3 (KF8): the Kindle formats before KFX, shown like an EPUB.
//!
//! A MOBI file is a Palm database: a table of records. Record 0 holds the headers and the
//! metadata (EXTH); then come the text, compressed in blocks of 4 KB (PalmDOC LZ77 or
//! HUFF/CDIC), the table of contents (an NCX index) and the images, stored as they are. Only
//! the records needed are read: headers, cover, index and the first blocks of text.
//!
//! A file made by kindlegen often holds a MOBI 6 book and a KF8 one; the MOBI 6 part comes
//! first and is the one read here. DRM encrypts the text only: metadata, cover and table of
//! contents are still shown.

use super::super::{LocalBoxFuture, Plugin};
use super::epub::{build_excerpt, Book, BookView, MAX_TOC};
use super::html_to_text;
use crate::meta::FileMeta;
use crate::registry::Manifest;
use crate::view::{Host, View};
use anyhow::{bail, Context};
use gtk::{gdk, gio, glib};
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::Path;

/// Uncompressed text read for the excerpt.
const TEXT_BUDGET: usize = 192 * 1024;
/// Uncompressed text read from a MOBI 6 table of contents page.
const TOC_PAGE_BUDGET: usize = 128 * 1024;
/// Documents (split at page breaks) passed to the excerpt.
const EXCERPT_DOCS: usize = 8;
/// The largest record read (covers are the largest ones).
const MAX_RECORD: u64 = 32 * 1024 * 1024;
const NONE: u32 = 0xFFFF_FFFF;

pub struct MobiPlugin;

impl Plugin for MobiPlugin {
    fn manifest(&self) -> Manifest {
        Manifest::new(
            "mobi",
            &["application/x-mobipocket-ebook", "application/vnd.amazon.mobi8-ebook", "application/vnd.amazon.ebook"],
            &["mobi", "azw", "azw3", "prc"],
            50,
        )
    }

    fn load(&self, meta: FileMeta, host: Host) -> LocalBoxFuture<anyhow::Result<Box<dyn View>>> {
        Box::pin(async move {
            let path = meta.path.clone();
            let book = gio::spawn_blocking(move || read_book(&path)).await.map_err(|_| anyhow::anyhow!("lettura andata in panico"))??;
            Ok(Box::new(BookView::new(meta, host, book)) as Box<dyn View>)
        })
    }
}

// ───────────────────────────── Palm database ─────────────────────────────

struct Pdb {
    file: File,
    /// Start of each record, then the end of the file.
    offsets: Vec<u64>,
}

impl Pdb {
    fn open(path: &Path) -> anyhow::Result<(Self, [u8; 78])> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        let mut head = [0u8; 78];
        file.read_exact_at(&mut head, 0).context("file troppo corto")?;
        if head.starts_with(b"TPZ") {
            bail!("formato Topaz non supportato");
        }
        if &head[60..68] != b"BOOKMOBI" {
            bail!("non è un libro MOBI");
        }
        let n = be16(&head, 76) as usize;
        let mut table = vec![0u8; n * 8];
        file.read_exact_at(&mut table, 78).context("tabella dei record troncata")?;
        let mut offsets: Vec<u64> = table.as_chunks::<8>().0.iter().map(|c| be32(c, 0) as u64).collect();
        offsets.push(len);
        if n == 0 || offsets.windows(2).any(|w| w[0] > w[1]) {
            bail!("tabella dei record non valida");
        }
        Ok((Self { file, offsets }, head))
    }

    fn count(&self) -> usize {
        self.offsets.len() - 1
    }

    fn record(&self, i: usize) -> anyhow::Result<Vec<u8>> {
        if i >= self.count() {
            bail!("record {i} inesistente");
        }
        let (start, end) = (self.offsets[i], self.offsets[i + 1]);
        if end - start > MAX_RECORD {
            bail!("record {i} troppo grande");
        }
        let mut buf = vec![0u8; (end - start) as usize];
        self.file.read_exact_at(&mut buf, start)?;
        Ok(buf)
    }
}

fn be16(b: &[u8], at: usize) -> u16 {
    b.get(at..at + 2).map_or(0, |s| u16::from_be_bytes([s[0], s[1]]))
}

fn be32(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4).map_or(0, |s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

// ───────────────────────────── headers ─────────────────────────────

/// Record 0 of a MOBI 6 or KF8 part.
struct Header {
    compression: u16,
    text_records: usize,
    encrypted: bool,
    version: u32,
    utf8: bool,
    /// Record indices below are absolute (the KF8 part's ones already shifted).
    first_image: Option<usize>,
    huff: Option<(usize, usize)>,
    /// Which trailing entries the text records carry.
    extra_flags: u16,
    ncx: Option<usize>,
    title: Option<String>,
    exth: Vec<(u32, Vec<u8>)>,
}

impl Header {
    fn parse(r0: &[u8], base: usize) -> anyhow::Result<Self> {
        if r0.len() < 16 || r0.get(16..20) != Some(b"MOBI") {
            bail!("intestazione MOBI mancante");
        }
        let len = be32(r0, 20) as usize;
        let end = (16 + len).min(r0.len());
        // Fields past the declared header length are not there.
        let field = |at: usize| (at + 4 <= end).then(|| be32(r0, at));
        let index = |at: usize| field(at).filter(|&v| v != NONE && v != 0).map(|v| v as usize + base);
        let utf8 = field(0x1C) == Some(65001);
        let decode = |b: &[u8]| if utf8 { String::from_utf8_lossy(b).into_owned() } else { cp1252(b) };

        let title = match (field(0x54), field(0x58)) {
            (Some(at), Some(n)) => r0.get(at as usize..at as usize + n as usize).map(decode).filter(|t| !t.trim().is_empty()),
            _ => None,
        };
        let huff = match (index(0x70), field(0x74)) {
            (Some(at), Some(n)) if n > 0 => Some((at, n as usize)),
            _ => None,
        };
        let mut exth = Vec::new();
        if field(0x80).is_some_and(|f| f & 0x40 != 0) && r0.get(end..end + 4) == Some(b"EXTH") {
            let count = be32(r0, end + 8);
            let mut at = end + 12;
            for _ in 0..count.min(4096) {
                let (tag, size) = (be32(r0, at), be32(r0, at + 4) as usize);
                let Some(value) = r0.get(at + 8..at + size.max(8)) else { break };
                exth.push((tag, value.to_vec()));
                at += size.max(8);
            }
        }
        Ok(Self {
            compression: be16(r0, 0),
            text_records: be16(r0, 8) as usize,
            encrypted: be16(r0, 12) != 0,
            version: field(0x24).unwrap_or(0),
            utf8,
            // 0 is a valid first image record in theory, never in practice: it is record 0.
            first_image: index(0x6C),
            huff,
            extra_flags: if len >= 0xE4 { be16(r0, 0xF2) } else { 0 },
            ncx: index(0xF4),
            title,
            exth,
        })
    }

    fn text(&self, bytes: &[u8]) -> String {
        if self.utf8 {
            String::from_utf8_lossy(bytes).into_owned()
        } else {
            cp1252(bytes)
        }
    }

    fn exth_u32(&self, tag: u32) -> Option<u32> {
        self.exth.iter().find(|(t, v)| *t == tag && v.len() == 4).map(|(_, v)| be32(v, 0))
    }

    fn exth_strings(&self, tag: u32) -> impl Iterator<Item = String> + '_ {
        self.exth.iter().filter(move |(t, _)| *t == tag).map(|(_, v)| self.text(v).trim().to_string()).filter(|s| !s.is_empty())
    }

    fn exth_string(&self, tag: u32) -> Option<String> {
        self.exth_strings(tag).next()
    }
}

// ───────────────────────────── book ─────────────────────────────

fn read_book(path: &Path) -> anyhow::Result<Book> {
    let (pdb, head) = Pdb::open(path)?;
    let header = Header::parse(&pdb.record(0)?, 0)?;
    // KF8 part of a combined file: EXTH 121 is its first record.
    let kf8 = header
        .exth_u32(121)
        .map(|b| b as usize)
        .filter(|&b| b > 0 && b < pdb.count())
        .and_then(|b| pdb.record(b).ok().and_then(|r| Header::parse(&r, b).ok()));

    let mut book = Book {
        format: match (header.version, &kf8) {
            (8.., _) => "KF8 (AZW3)".into(),
            (_, Some(_)) => "MOBI + KF8".into(),
            (v, None) if v > 0 => format!("MOBI {v}"),
            _ => "MOBI".into(),
        },
        drm: header.encrypted,
        ..Default::default()
    };
    read_metadata(&header, &mut book);
    if book.title.is_none() {
        let name = String::from_utf8_lossy(head[..32].split(|&b| b == 0).next().unwrap_or_default()).replace('_', " ");
        book.title = Some(name.trim().to_string()).filter(|n| !n.is_empty());
    }
    book.cover = cover(&pdb, &header);

    let toc = |h: &Header| h.ncx.and_then(|i| read_ncx(&pdb, i, h).ok()).unwrap_or_default();
    book.toc = toc(&header);
    if book.toc.is_empty() {
        if let Some(k) = &kf8 {
            book.toc = toc(k);
        }
    }

    if !header.encrypted {
        let mut text = Text::new(&pdb, &header)?;
        let start = text.read(1, TEXT_BUDGET)?;
        let html = header.text(&start);
        if book.toc.is_empty() {
            if let Some(pos) = guide_toc(&html) {
                book.toc = toc_page(&mut text, &header, pos).unwrap_or_default();
            }
        }
        book.excerpt = build_excerpt(split_docs(&html).take(EXCERPT_DOCS).map(str::to_string));
    }
    Ok(book)
}

fn read_metadata(h: &Header, book: &mut Book) {
    book.title = h.exth_string(503).or_else(|| h.title.clone());
    book.authors = h.exth_strings(100).collect();
    // 108 is "contributor", and Calibre puts itself there.
    book.contributors = h.exth_strings(108).filter(|c| !c.to_ascii_lowercase().starts_with("calibre")).collect();
    book.publisher = h.exth_string(101);
    book.description = h.exth_string(103).map(|d| html_to_text(&d, 4000)).filter(|d| !d.is_empty());
    book.identifier = h.exth_string(104).map(|i| format!("ISBN {i}"));
    book.subjects = h.exth_strings(105).collect();
    book.date = h.exth_string(106).map(|d| d.split('T').next().unwrap_or(&d).to_string());
    book.rights = h.exth_string(109);
    book.language = h.exth_string(524);
}

/// The cover record (EXTH 201), else the thumbnail (202), else the first image.
fn cover(pdb: &Pdb, h: &Header) -> Option<gdk::Texture> {
    let first = h.first_image?;
    let candidates = [h.exth_u32(201), h.exth_u32(202)].into_iter().flatten().filter(|&o| o != NONE).map(|o| first + o as usize).chain(std::iter::once(first));
    for i in candidates {
        let Ok(data) = pdb.record(i) else { continue };
        if !is_image(&data) {
            continue;
        }
        if let Ok(t) = gdk::Texture::from_bytes(&glib::Bytes::from_owned(data)) {
            return Some(t);
        }
    }
    None
}

fn is_image(d: &[u8]) -> bool {
    d.starts_with(&[0xFF, 0xD8]) || d.starts_with(b"\x89PNG") || d.starts_with(b"GIF8") || d.starts_with(b"BM")
}

/// The pages of the text: MOBI 6 breaks at `<mbp:pagebreak/>`, KF8 starts every file with
/// its own `<?xml`/`<html` skeleton.
fn split_docs(html: &str) -> impl Iterator<Item = &str> {
    let mut rest = html;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let skip = rest.chars().next().map_or(1, char::len_utf8);
        let next = ["<mbp:pagebreak", "<?xml"].iter().filter_map(|m| rest[skip..].find(m).map(|p| p + skip)).min().unwrap_or(rest.len());
        let (doc, tail) = rest.split_at(next);
        rest = tail;
        Some(doc)
    })
}

// ───────────────────────────── text ─────────────────────────────

/// Decompresses text records in order.
struct Text<'a> {
    pdb: &'a Pdb,
    header: &'a Header,
    huff: Option<Huff>,
}

impl<'a> Text<'a> {
    fn new(pdb: &'a Pdb, header: &'a Header) -> anyhow::Result<Self> {
        let huff = match header.compression {
            1 | 2 => None,
            17480 => {
                let (at, n) = header.huff.context("tabelle HUFF/CDIC mancanti")?;
                let mut h = Huff::new(&pdb.record(at)?)?;
                for i in at + 1..at + n {
                    h.add_cdic(&pdb.record(i)?)?;
                }
                Some(h)
            }
            c => bail!("compressione {c} sconosciuta"),
        };
        Ok(Self { pdb, header, huff })
    }

    /// Text from record `first` (1-based) on, about `budget` bytes.
    fn read(&mut self, first: usize, budget: usize) -> anyhow::Result<Vec<u8>> {
        let mut out = Vec::with_capacity(budget + 8192);
        let last = self.header.text_records.min(self.pdb.count() - 1);
        for i in first..=last {
            if out.len() >= budget {
                break;
            }
            let rec = self.pdb.record(i)?;
            let data = &rec[..rec.len() - trailing_size(&rec, self.header.extra_flags)];
            match &mut self.huff {
                Some(h) => h.unpack(data, &mut out, 0)?,
                None if self.header.compression == 2 => palmdoc(data, &mut out),
                None => out.extend_from_slice(data),
            }
        }
        Ok(out)
    }
}

/// Bytes at the end of a text record that are not text: entries sized by a backward varint,
/// then the bytes of a multibyte character continued in the next record.
fn trailing_size(rec: &[u8], flags: u16) -> usize {
    let mut size = 0;
    let mut f = flags >> 1;
    while f != 0 {
        if f & 1 != 0 {
            let end = rec.len().saturating_sub(size);
            let (mut value, mut shift) = (0usize, 0);
            for &b in rec[..end].iter().rev().take(4) {
                value |= ((b & 0x7F) as usize) << shift;
                shift += 7;
                if b & 0x80 != 0 {
                    break;
                }
            }
            size += value;
        }
        f >>= 1;
    }
    if flags & 1 != 0 {
        if let Some(&b) = rec.len().checked_sub(size + 1).and_then(|i| rec.get(i)) {
            size += (b & 3) as usize + 1;
        }
    }
    size.min(rec.len())
}

/// PalmDOC: LZ77 with 2-byte back references, literal runs and space + char pairs.
fn palmdoc(data: &[u8], out: &mut Vec<u8>) {
    let mut i = 0;
    while i < data.len() {
        let c = data[i];
        i += 1;
        match c {
            1..=8 => {
                let end = (i + c as usize).min(data.len());
                out.extend_from_slice(&data[i..end]);
                i = end;
            }
            0 | 9..=0x7F => out.push(c),
            0xC0.. => out.extend_from_slice(&[b' ', c ^ 0x80]),
            _ => {
                let Some(&next) = data.get(i) else { break };
                i += 1;
                let pair = (c as usize) << 8 | next as usize;
                let distance = (pair >> 3) & 0x7FF;
                let length = (pair & 7) + 3;
                if distance == 0 || distance > out.len() {
                    continue;
                }
                // Overlapping copies repeat the bytes just written.
                for _ in 0..length {
                    out.push(out[out.len() - distance]);
                }
            }
        }
    }
}

/// HUFF/CDIC, the compression of kindlegen's larger books: Huffman codes for phrases of a
/// dictionary whose entries may themselves be compressed.
struct Huff {
    /// By the code's first byte: length, whether that length is final, largest code.
    dict1: Vec<(u32, bool, u64)>,
    min_code: [u64; 33],
    max_code: [u64; 33],
    /// Phrases, and whether they are already decompressed.
    phrases: Vec<(Vec<u8>, bool)>,
}

impl Huff {
    fn new(huff: &[u8]) -> anyhow::Result<Self> {
        if !huff.starts_with(b"HUFF\0\0\0\x18") || huff.len() < 24 {
            bail!("tabella HUFF non valida");
        }
        let (off1, off2) = (be32(huff, 8) as usize, be32(huff, 12) as usize);
        if huff.len() < off1 + 1024 || huff.len() < off2 + 256 {
            bail!("tabella HUFF troncata");
        }
        let mut dict1 = Vec::with_capacity(256);
        for i in 0..256 {
            let v = be32(huff, off1 + 4 * i);
            let len = v & 0x1F;
            if len == 0 {
                bail!("tabella HUFF non valida");
            }
            dict1.push((len, v & 0x80 != 0, (((v >> 8) as u64 + 1) << (32 - len)) - 1));
        }
        let (mut min_code, mut max_code) = ([0u64; 33], [0u64; 33]);
        max_code[0] = u32::MAX as u64;
        for len in 1..=32 {
            min_code[len] = (be32(huff, off2 + 8 * (len - 1)) as u64) << (32 - len);
            max_code[len] = ((be32(huff, off2 + 8 * (len - 1) + 4) as u64 + 1) << (32 - len)) - 1;
        }
        Ok(Self { dict1, min_code, max_code, phrases: Vec::new() })
    }

    fn add_cdic(&mut self, cdic: &[u8]) -> anyhow::Result<()> {
        if !cdic.starts_with(b"CDIC\0\0\0\x10") {
            bail!("dizionario CDIC non valido");
        }
        let (total, bits) = (be32(cdic, 8) as usize, be32(cdic, 12).min(31));
        let n = (1usize << bits).min(total.saturating_sub(self.phrases.len()));
        for i in 0..n {
            let off = be16(cdic, 16 + 2 * i) as usize;
            let len = be16(cdic, 16 + off);
            let data = cdic.get(18 + off..18 + off + (len & 0x7FFF) as usize).context("dizionario CDIC troncato")?;
            self.phrases.push((data.to_vec(), len & 0x8000 != 0));
        }
        Ok(())
    }

    fn unpack(&mut self, data: &[u8], out: &mut Vec<u8>, depth: u32) -> anyhow::Result<()> {
        if depth > 32 {
            bail!("dizionario HUFF ricorsivo");
        }
        let mut buf = data.to_vec();
        buf.extend_from_slice(&[0; 8]);
        let word = |pos: usize| buf.get(pos..pos + 8).map_or(0, |s| u64::from_be_bytes(s.try_into().unwrap()));
        let mut bits_left = data.len() as i64 * 8;
        let (mut pos, mut x, mut n) = (0, word(0), 32i32);
        loop {
            if n <= 0 {
                pos += 4;
                x = word(pos);
                n += 32;
            }
            let code = (x >> n) & 0xFFFF_FFFF;
            let (mut len, term, mut max) = self.dict1[(code >> 24) as usize];
            if !term {
                while len < 32 && code < self.min_code[len as usize] {
                    len += 1;
                }
                max = self.max_code[len as usize];
            }
            n -= len as i32;
            bits_left -= len as i64;
            if bits_left < 0 {
                return Ok(());
            }
            let r = (max.wrapping_sub(code) >> (32 - len)) as usize;
            let Some(entry) = self.phrases.get_mut(r) else { bail!("codice HUFF fuori dal dizionario") };
            if entry.1 {
                out.extend_from_slice(&entry.0);
            } else {
                // Decompressed once, then kept; marked done first so a loop ends.
                let raw = std::mem::replace(entry, (Vec::new(), true)).0;
                let mut phrase = Vec::new();
                self.unpack(&raw, &mut phrase, depth + 1)?;
                out.extend_from_slice(&phrase);
                self.phrases[r] = (phrase, true);
            }
        }
    }
}

const CP1252: [char; 32] = [
    '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8D}', 'Ž', '\u{8F}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9D}', 'ž',
    'Ÿ',
];

fn cp1252(b: &[u8]) -> String {
    b.iter().map(|&c| if (0x80..0xA0).contains(&c) { CP1252[(c - 0x80) as usize] } else { c as char }).collect()
}

// ───────────────────────────── table of contents ─────────────────────────────

/// Forward varint of the index records: 7 bits a byte, the last one has the high bit set.
fn varint(d: &[u8], at: &mut usize) -> Option<usize> {
    let mut v = 0usize;
    for _ in 0..5 {
        let b = *d.get(*at)?;
        *at += 1;
        v = (v << 7) | (b & 0x7F) as usize;
        if b & 0x80 != 0 {
            return Some(v);
        }
    }
    None
}

/// Entries of the NCX index: label (tag 3, an offset in the CNCX records) and depth (tag 4).
fn read_ncx(pdb: &Pdb, at: usize, h: &Header) -> anyhow::Result<Vec<(usize, String)>> {
    let head = pdb.record(at)?;
    if !head.starts_with(b"INDX") {
        bail!("indice non valido");
    }
    let (len, count, cncx_count) = (be32(&head, 4) as usize, be32(&head, 24) as usize, be32(&head, 52) as usize);
    if head.get(len..len + 4) != Some(b"TAGX") || count > 1000 || cncx_count > 100 {
        bail!("indice non valido");
    }
    let (first_entry, control_bytes) = (be32(&head, len + 4) as usize, be32(&head, len + 8) as usize);
    // (tag, values per entry, mask, end of control byte)
    let tags: Vec<[u8; 4]> = (12..first_entry).step_by(4).filter_map(|i| head.get(len + i..len + i + 4)).map(|s| [s[0], s[1], s[2], s[3]]).collect();
    let cncx: Vec<Vec<u8>> = (0..cncx_count).map(|j| pdb.record(at + count + 1 + j)).collect::<anyhow::Result<_>>()?;

    let mut out = Vec::new();
    for i in at + 1..=at + count {
        let d = pdb.record(i)?;
        let (idxt, entries) = (be32(&d, 20) as usize, be32(&d, 24) as usize);
        let mut starts: Vec<usize> = (0..entries).map(|j| be16(&d, idxt + 4 + 2 * j) as usize).collect();
        starts.push(idxt);
        for w in starts.windows(2) {
            if out.len() >= MAX_TOC {
                return Ok(out);
            }
            let Some(map) = tag_map(&d, w[0], &tags, control_bytes) else { continue };
            let label = map.iter().find(|(t, _)| *t == 3).and_then(|(_, v)| v.first()).and_then(|&off| {
                let rec = cncx.get(off >> 16)?;
                let mut p = off & 0xFFFF;
                let n = varint(rec, &mut p)?;
                Some(h.text(rec.get(p..p + n)?))
            });
            let depth = map.iter().find(|(t, _)| *t == 4).and_then(|(_, v)| v.first().copied()).unwrap_or(0);
            if let Some(label) = label.map(|l| l.trim().to_string()).filter(|l| !l.is_empty()) {
                out.push((depth, label));
            }
        }
    }
    Ok(out)
}

/// The tag values of one index entry: an id string, control bytes saying which tags follow and
/// how many values each has, then the values as varints.
fn tag_map(d: &[u8], start: usize, tags: &[[u8; 4]], control_bytes: usize) -> Option<Vec<(u8, Vec<usize>)>> {
    let id_len = *d.get(start)? as usize;
    let control = start + 1 + id_len;
    let mut at = control + control_bytes;
    let mut byte = 0;
    // (tag, value count or byte count, values per entry)
    let mut present = Vec::new();
    for &[tag, per_entry, mask, end] in tags {
        if end & 1 != 0 {
            byte += 1;
            continue;
        }
        let value = d.get(control + byte)? & mask;
        if value == 0 {
            continue;
        }
        if value == mask && mask.count_ones() > 1 {
            present.push((tag, None, Some(varint(d, &mut at)?), per_entry));
        } else {
            present.push((tag, Some((value >> mask.trailing_zeros()) as usize), None, per_entry));
        }
    }
    let mut map = Vec::with_capacity(present.len());
    for (tag, count, bytes, per_entry) in present {
        let mut values = Vec::new();
        match (count, bytes) {
            (Some(count), _) => {
                for _ in 0..count * per_entry as usize {
                    values.push(varint(d, &mut at)?);
                }
            }
            (None, Some(bytes)) => {
                let end = at + bytes;
                while at < end {
                    values.push(varint(d, &mut at)?);
                }
            }
            _ => {}
        }
        map.push((tag, values));
    }
    Some(map)
}

/// MOBI 6 without an index: `<guide><reference type="toc" filepos=…>` names the contents page.
fn guide_toc(html: &str) -> Option<usize> {
    let head_end = html.find("<body").unwrap_or(html.len());
    let head = &html[..head_end];
    let mut from = 0;
    while let Some(p) = head[from..].find("<reference") {
        let start = from + p;
        let end = head[start..].find('>').map_or(head.len(), |e| start + e);
        let tag = &head[start..end];
        from = end;
        if tag.contains("type=\"toc\"") {
            return filepos(tag);
        }
    }
    None
}

fn filepos(tag: &str) -> Option<usize> {
    let p = tag.find("filepos=")? + "filepos=".len();
    tag[p..].trim_start_matches(['"', '\'']).split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

/// The links of the contents page at byte `pos` of the text, up to the next page break.
fn toc_page(text: &mut Text, h: &Header, pos: usize) -> anyhow::Result<Vec<(usize, String)>> {
    // Every text record holds 4096 bytes of text.
    let first = pos / 4096 + 1;
    let bytes = text.read(first, TOC_PAGE_BUDGET)?;
    let html = h.text(bytes.get(pos % 4096..).unwrap_or_default());
    let skip = html.chars().next().map_or(0, char::len_utf8);
    let page = &html[..html[skip..].find("<mbp:pagebreak").map_or(html.len(), |e| e + skip)];
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(p) = page[from..].find("<a ") {
        let start = from + p;
        let Some(close) = page[start..].find("</a>").map(|e| start + e) else { break };
        from = close;
        let Some(gt) = page[start..close].find('>').map(|e| start + e) else { continue };
        if filepos(&page[start..gt]).is_none() {
            continue;
        }
        let label = html_to_text(&page[gt + 1..close], 300);
        if !label.is_empty() && out.len() < MAX_TOC {
            out.push((0, label));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palmdoc_decoding() {
        let mut out = Vec::new();
        // "ab", a run of 3 literals, " c" as one byte, then 4 bytes copied from 2 back.
        palmdoc(&[b'a', b'b', 3, b'x', b'y', b'z', 0xE3, 0x80, (2 << 3) | 1], &mut out);
        assert_eq!(out, b"abxyz c c c");
    }

    #[test]
    fn trailing_entries() {
        // Text, a multibyte tail of 2 bytes (count in the low bits of its last one), then one
        // trailing entry of 3 bytes (its size in its last byte).
        let rec = [b't', b'e', b'x', b't', 0xA9, 0x01, 9, 9, 0x83];
        assert_eq!(trailing_size(&rec, 0b11), 5);
        assert_eq!(trailing_size(&rec, 0), 0);
    }

    #[test]
    fn text_helpers() {
        assert_eq!(cp1252(b"caff\xE8 \x93ok\x94"), "caffè “ok”");
        let html = r#"<html><head><guide><reference type="toc" title="Indice" filepos=0000226437 /></guide></head><body>"#;
        assert_eq!(guide_toc(html), Some(226437));
        let docs: Vec<_> = split_docs("<p>a</p><mbp:pagebreak/><p>b</p>").collect();
        assert_eq!(docs, ["<p>a</p>", "<mbp:pagebreak/><p>b</p>"]);
    }

    #[test]
    fn index_entry() {
        // Tags 1 (mask 1), 3 (mask 4), 4 (mask 8), end of control byte.
        let tags = [[1, 1, 1, 0], [3, 1, 4, 0], [4, 1, 8, 0], [0, 0, 0, 1]];
        // id "00", control byte 0b1101, values 300, 7, 1.
        let d = [2, b'0', b'0', 0b1101, 0x02, 0xAC, 0x87, 0x81];
        let map = tag_map(&d, 0, &tags, 1).unwrap();
        assert_eq!(map, [(1, vec![300]), (3, vec![7]), (4, vec![1])]);
    }
}
