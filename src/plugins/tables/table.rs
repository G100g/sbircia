//! A read-only table of text cells, compact enough for millions of them: every cell is a slice
//! of one shared string, so a cell costs 4 bytes plus its text.

/// Rows sampled to guess header, number columns and widths.
const SAMPLE_ROWS: usize = 500;

#[derive(Default)]
pub struct Table {
    /// Column titles: the header row, else the letters A, B, C…
    pub columns: Vec<String>,
    /// Whether the titles come from a header row (else they are letters).
    pub has_header: bool,
    /// Columns whose values are (nearly) all numbers: right-aligned.
    pub numeric: Vec<bool>,
    /// Suggested width of each column, in characters.
    pub widths: Vec<usize>,
    /// Number shown for the first row (spreadsheets: its row in the sheet).
    pub first_row_number: usize,
    /// Column letter of the first column (spreadsheets: where the data starts).
    pub first_column: usize,
    /// More rows than were read.
    pub truncated: bool,
    pool: String,
    /// End of each cell in `pool`.
    ends: Vec<u32>,
    /// First cell of each row in `ends`, then the end.
    rows: Vec<u32>,
    /// Cells shown dimmed: NULL, BLOB, errors (a bit per cell).
    special: Vec<u64>,
    /// Rows above the data (the header row).
    skip: usize,
}

impl Table {
    pub fn new() -> Self {
        Self { rows: vec![0], first_row_number: 1, ..Default::default() }
    }

    pub fn push(&mut self, cell: &str) {
        self.pool.push_str(cell);
        self.ends.push(self.pool.len() as u32);
    }

    /// A cell shown dimmed (a placeholder such as NULL, not a value).
    pub fn push_special(&mut self, cell: &str) {
        let i = self.ends.len();
        self.push(cell);
        if self.special.len() <= i / 64 {
            self.special.resize(i / 64 + 1, 0);
        }
        self.special[i / 64] |= 1 << (i % 64);
    }

    pub fn end_row(&mut self) {
        self.rows.push(self.ends.len() as u32);
    }

    /// Data rows (the header row is not one).
    pub fn rows(&self) -> usize {
        self.rows.len() - 1 - self.skip
    }

    /// The text of a cell; `None` past the end of a short row.
    pub fn cell(&self, row: usize, col: usize) -> Option<&str> {
        let row = row + self.skip;
        let (start, end) = (*self.rows.get(row)? as usize, *self.rows.get(row + 1)? as usize);
        let i = start + col;
        if i >= end {
            return None;
        }
        let from = if i == 0 { 0 } else { self.ends[i - 1] as usize };
        Some(&self.pool[from..self.ends[i] as usize])
    }

    pub fn is_special(&self, row: usize, col: usize) -> bool {
        let Some(&start) = self.rows.get(row + self.skip) else { return false };
        let i = start as usize + col;
        self.special.get(i / 64).is_some_and(|w| w & (1 << (i % 64)) != 0)
    }

    pub fn row_len(&self, row: usize) -> usize {
        let row = row + self.skip;
        match (self.rows.get(row), self.rows.get(row + 1)) {
            (Some(&a), Some(&b)) => (b - a) as usize,
            _ => 0,
        }
    }

    /// A row as tab-separated values (what a spreadsheet pastes as a row).
    pub fn row_text(&self, row: usize) -> String {
        (0..self.row_len(row)).map(|c| self.cell(row, c).unwrap_or_default().replace(['\t', '\n'], " ")).collect::<Vec<_>>().join("\t")
    }

    /// Done adding rows: picks the titles (header row or letters), number columns and widths.
    /// `header`: `Some` forces it (SQLite has real column names), `None` guesses.
    pub fn finish(&mut self, header: Option<Vec<String>>) {
        let width = (0..self.rows.len() - 1).map(|r| self.row_len(r)).max().unwrap_or(0);
        match header {
            Some(names) => {
                self.columns = names;
                self.has_header = true;
            }
            None if self.looks_like_header(width) => {
                self.columns = (0..width).map(|c| self.cell(0, c).unwrap_or_default().trim().to_string()).collect();
                self.skip = 1;
                self.has_header = true;
                self.first_row_number += 1;
            }
            None => self.columns = (0..width).map(|c| column_letter(self.first_column + c)).collect(),
        }
        self.columns.resize(width.max(self.columns.len()), String::new());

        let n = self.columns.len();
        let sample = self.rows().min(SAMPLE_ROWS);
        let (mut numbers, mut filled, mut widths) = (vec![0usize; n], vec![0usize; n], vec![0usize; n]);
        for r in 0..sample {
            for (c, w) in widths.iter_mut().enumerate().take(self.row_len(r)) {
                let v = self.cell(r, c).unwrap_or_default();
                *w = (*w).max(v.chars().take(80).count());
                if v.trim().is_empty() || self.is_special(r, c) {
                    continue;
                }
                filled[c] += 1;
                numbers[c] += is_number(v) as usize;
            }
        }
        self.numeric = (0..n).map(|c| filled[c] > 0 && numbers[c] * 10 >= filled[c] * 9).collect();
        self.widths = (0..n).map(|c| widths[c].max(self.columns[c].chars().count()).clamp(3, 48)).collect();
    }

    /// A first row of distinct, non-empty texts over rows that hold numbers or differ in kind.
    fn looks_like_header(&self, width: usize) -> bool {
        if self.rows.len() < 3 || width == 0 {
            return false;
        }
        let first: Vec<&str> = (0..self.row_len(0)).map(|c| self.cell(0, c).unwrap_or_default().trim()).collect();
        if first.len() < width.min(2) || first.iter().any(|v| v.is_empty() || is_number(v)) {
            return false;
        }
        let mut seen = std::collections::HashSet::new();
        if !first.iter().all(|v| seen.insert(*v)) {
            return false;
        }
        // A column with numbers below a text title is the strong sign; else the titles must be
        // shorter than the values, like titles usually are.
        let below = self.rows.len() - 2;
        let sample = below.min(50);
        let mut numbers_below = false;
        let (mut title_len, mut value_len) = (0, 0);
        for (c, title) in first.iter().enumerate() {
            title_len += title.chars().count();
            for r in 1..=sample {
                let v = self.cell(r, c).unwrap_or_default();
                numbers_below |= is_number(v);
                value_len += v.chars().count();
            }
        }
        numbers_below || title_len * sample < value_len
    }
}

/// "12", "-3.5", "1e6", "1,5" (decimal comma), "1.234,5", "12%".
pub fn is_number(v: &str) -> bool {
    let v = v.trim().trim_end_matches('%');
    if v.is_empty() || v.len() > 40 {
        return false;
    }
    if v.parse::<f64>().is_ok() {
        return !v.eq_ignore_ascii_case("nan") && !v.to_ascii_lowercase().contains("inf");
    }
    let plain: String = v.chars().filter(|c| *c != '.' && *c != '\'' && *c != ' ').collect();
    plain.matches(',').count() == 1 && plain.replace(',', ".").parse::<f64>().is_ok()
}

/// 0 → A, 25 → Z, 26 → AA.
pub fn column_letter(mut c: usize) -> String {
    let mut s = Vec::new();
    loop {
        s.push(b'A' + (c % 26) as u8);
        if c < 26 {
            break;
        }
        c = c / 26 - 1;
    }
    s.reverse();
    String::from_utf8(s).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(rows: &[&[&str]]) -> Table {
        let mut t = Table::new();
        for r in rows {
            for c in *r {
                t.push(c);
            }
            t.end_row();
        }
        t
    }

    #[test]
    fn cells_and_header() {
        let mut t = table(&[&["nome", "età"], &["Anna", "31"], &["Luca", "27", "extra"], &["Sara"]]);
        t.finish(None);
        assert!(t.has_header);
        assert_eq!(t.columns, ["nome", "età", ""]);
        assert_eq!(t.rows(), 3);
        assert_eq!(t.cell(1, 2), Some("extra"));
        assert_eq!(t.cell(2, 1), None);
        assert_eq!(t.numeric, [false, true, false]);
        assert_eq!(t.row_text(0), "Anna\t31");
        // The sheet row of the first data row (the header is row 1).
        assert_eq!(t.first_row_number, 2);
    }

    #[test]
    fn no_header() {
        let mut t = table(&[&["1", "2"], &["3", "4"], &["5", "6"]]);
        t.finish(None);
        assert!(!t.has_header);
        assert_eq!(t.columns, ["A", "B"]);
        assert_eq!(t.rows(), 3);
        // Same kind above and below, titles not shorter: data.
        let mut t = table(&[&["Roma Termini", "Milano Centrale"], &["Napoli", "Bari"], &["Pisa", "Lecce"]]);
        t.finish(None);
        assert!(!t.has_header);
    }

    #[test]
    fn special_cells_and_helpers() {
        let mut t = Table::new();
        t.push("1");
        t.push_special("NULL");
        t.end_row();
        t.finish(Some(vec!["id".into(), "v".into()]));
        assert!(t.is_special(0, 1) && !t.is_special(0, 0));
        assert_eq!((column_letter(0), column_letter(25), column_letter(26), column_letter(701), column_letter(702)), ("A".into(), "Z".into(), "AA".into(), "ZZ".into(), "AAA".into()));
        assert!(is_number("1,5") && is_number("-3.2e4") && is_number("1.234,56") && is_number("12%"));
        assert!(!is_number("abc") && !is_number("") && !is_number("1,2,3") && !is_number("NaN"));
    }
}
