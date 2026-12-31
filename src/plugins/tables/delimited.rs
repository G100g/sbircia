//! CSV and TSV: encoding, delimiter and header guessed from the file.

use crate::i18n::gettext;
use super::table::Table;
use std::path::Path;

/// Rows read; the rest is counted as "more".
pub const MAX_ROWS: usize = 2_000_000;
/// Columns kept per row.
pub const MAX_COLUMNS: usize = 1000;
/// Bytes looked at to guess the delimiter.
const SNIFF_BYTES: usize = 64 * 1024;
const CANDIDATES: [u8; 5] = *b",;\t|:";

pub struct Csv {
    pub table: Table,
    pub delimiter: u8,
    pub encoding: &'static str,
}

pub fn read(path: &Path, tab_first: bool) -> anyhow::Result<Csv> {
    let bytes = std::fs::read(path)?;
    let (text, encoding) = crate::render::decode(bytes);
    let delimiter = sniff(&text, tab_first);

    let mut reader = csv::ReaderBuilder::new().delimiter(delimiter).has_headers(false).flexible(true).from_reader(text.as_bytes());
    let mut table = Table::new();
    let mut record = csv::ByteRecord::new();
    let mut rows = 0;
    loop {
        match reader.read_byte_record(&mut record) {
            Ok(true) => {}
            Ok(false) => break,
            // A broken quote mid-file: show what came before.
            Err(_) => break,
        }
        if rows == MAX_ROWS {
            table.truncated = true;
            break;
        }
        // The input is valid UTF-8 and csv splits on ASCII bytes: fields are too.
        for field in record.iter().take(MAX_COLUMNS) {
            table.push(std::str::from_utf8(field).unwrap_or_default());
        }
        table.end_row();
        rows += 1;
    }
    drop(reader);
    drop(text);
    table.finish(None);
    // Data rows are numbered from 1, header or not.
    table.first_row_number = 1;
    Ok(Csv { table, delimiter, encoding })
}

/// The candidate that splits the first lines into the same number (> 1) of fields most
/// consistently; ties go to more fields.
fn sniff(text: &str, tab_first: bool) -> u8 {
    let mut end = text.len().min(SNIFF_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let head = &text[..end];
    // Drop a last line cut in the middle.
    let head = if end < text.len() { head.rsplit_once('\n').map_or(head, |(h, _)| h) } else { head };
    let mut best = (if tab_first { b'\t' } else { b',' }, 0.0f64, 0usize);
    for &d in &CANDIDATES {
        let mut reader = csv::ReaderBuilder::new().delimiter(d).has_headers(false).flexible(true).from_reader(head.as_bytes());
        let counts: Vec<usize> = reader.byte_records().take(100).map_while(Result::ok).map(|r| r.len()).collect();
        if counts.is_empty() {
            continue;
        }
        let mut freq = std::collections::HashMap::new();
        for &c in &counts {
            *freq.entry(c).or_insert(0usize) += 1;
        }
        let (&fields, &hits) = freq.iter().max_by_key(|(f, h)| (**h, **f)).unwrap();
        if fields < 2 {
            continue;
        }
        let mut score = hits as f64 / counts.len() as f64;
        if d == b'\t' && tab_first {
            score += 0.05;
        }
        if d == b':' {
            // Times and URLs have colons: only when nothing else fits.
            score -= 0.2;
        }
        if score > best.1 + 1e-9 || (score > best.1 - 1e-9 && fields > best.2) {
            best = (d, score, fields);
        }
    }
    best.0
}

pub fn delimiter_name(d: u8) -> String {
    match d {
        b'\t' => gettext("tab"),
        b' ' => gettext("space"),
        c => format!("«{}»", c as char),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delimiters() {
        assert_eq!(sniff("a,b,c\n1,2,3\n4,5,6\n", false), b',');
        assert_eq!(sniff("nome;importo\nAnna;1,50\nLuca;2,75\n", false), b';');
        assert_eq!(sniff("a\tb\n1\t2\n", false), b'\t');
        assert_eq!(sniff("ora|evento\n10:30|inizio\n11:00|pausa\n", false), b'|');
        assert_eq!(sniff("\"a,b\";c\n\"x,y\";z\n", false), b';');
        assert_eq!(sniff("solo\nuna\ncolonna\n", true), b'\t');
    }

}
