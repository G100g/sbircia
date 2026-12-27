//! Spreadsheets (xlsx, xlsm, xlsb, xls, ods) through calamine: values only, one sheet at a
//! time. An xlsx sheet is streamed, so a huge one stops at `MAX_ROWS` without loading it all.

use crate::i18n::gettext;
use std::sync::OnceLock;
use super::delimited::{MAX_COLUMNS, MAX_ROWS};
use super::table::Table;
use calamine::{Data, DataRef, ExcelDateTime, Reader, SheetType, SheetVisible, Sheets};
use std::path::Path;

pub struct SheetInfo {
    pub name: String,
    pub hidden: bool,
}

/// The worksheets of a workbook (charts and macros are not tables).
pub fn list(path: &Path) -> anyhow::Result<Vec<SheetInfo>> {
    let book = calamine::open_workbook_auto(path)?;
    let sheets: Vec<SheetInfo> = book
        .sheets_metadata()
        .iter()
        .filter(|s| matches!(s.typ, SheetType::WorkSheet))
        .map(|s| SheetInfo { name: s.name.clone(), hidden: !matches!(s.visible, SheetVisible::Visible) })
        .collect();
    if sheets.is_empty() {
        anyhow::bail!("no data sheets");
    }
    Ok(sheets)
}

pub fn read(path: &Path, name: &str) -> anyhow::Result<Table> {
    let mut book = calamine::open_workbook_auto(path)?;
    let mut table = Table::new();
    if let Sheets::Xlsx(xlsx) = &mut book {
        let mut cells = xlsx.worksheet_cells_reader(name)?;
        let first_col = cells.dimensions().start.1 as usize;
        let (mut row, mut col, mut first_row) = (None::<u32>, 0usize, 0u32);
        let mut rows = 0;
        while let Some(cell) = cells.next_cell()? {
            let (r, c) = cell.get_position();
            if cell.get_value() == &DataRef::Empty {
                continue;
            }
            match row {
                None => {
                    first_row = r;
                    row = Some(r);
                }
                Some(current) if r > current => {
                    // Close the row, and add the empty rows skipped in between.
                    for _ in current..r {
                        table.end_row();
                        rows += 1;
                    }
                    if rows >= MAX_ROWS {
                        table.truncated = true;
                        break;
                    }
                    row = Some(r);
                    col = 0;
                }
                _ => {}
            }
            let c = (c as usize).saturating_sub(first_col);
            if c >= MAX_COLUMNS || c < col {
                continue;
            }
            while col < c {
                table.push("");
                col += 1;
            }
            push_ref(&mut table, cell.get_value());
            col += 1;
        }
        if row.is_some() && !table.truncated {
            table.end_row();
        }
        table.first_row_number = first_row as usize + 1;
        table.first_column = first_col;
    } else {
        let range = book.worksheet_range(name)?;
        let (r0, c0) = range.start().unwrap_or((0, 0));
        for (i, cells) in range.rows().enumerate() {
            if i == MAX_ROWS {
                table.truncated = true;
                break;
            }
            // Trailing empty cells are not part of the row.
            let len = cells.iter().rposition(|d| *d != Data::Empty).map_or(0, |p| p + 1).min(MAX_COLUMNS);
            for d in &cells[..len] {
                push_data(&mut table, d);
            }
            table.end_row();
        }
        table.first_row_number = r0 as usize + 1;
        table.first_column = c0 as usize;
    }
    table.finish(None);
    Ok(table)
}

fn push_data(t: &mut Table, d: &Data) {
    match d {
        Data::Empty => t.push(""),
        Data::String(s) | Data::DateTimeIso(s) | Data::DurationIso(s) => t.push(s),
        Data::Int(i) => t.push(&i.to_string()),
        Data::Float(f) => t.push(&float(*f)),
        Data::Bool(b) => t.push(boolean(*b)),
        Data::DateTime(dt) => t.push(&date(dt)),
        Data::Error(e) => t.push_special(&e.to_string()),
    }
}

fn push_ref(t: &mut Table, d: &DataRef) {
    match d {
        DataRef::Empty => t.push(""),
        DataRef::SharedString(s) => t.push(s),
        DataRef::String(s) | DataRef::DateTimeIso(s) | DataRef::DurationIso(s) => t.push(s),
        DataRef::Int(i) => t.push(&i.to_string()),
        DataRef::Float(f) => t.push(&float(*f)),
        DataRef::Bool(b) => t.push(boolean(*b)),
        DataRef::DateTime(dt) => t.push(&date(dt)),
        DataRef::Error(e) => t.push_special(&e.to_string()),
    }
}

/// TRUE or FALSE as the spreadsheet apps of the user's language write them.
fn boolean(b: bool) -> &'static str {
    static WORDS: OnceLock<(String, String)> = OnceLock::new();
    // Translators: the boolean values in a spreadsheet cell, as spreadsheet apps write them.
    let (t, f) = WORDS.get_or_init(|| (gettext("TRUE"), gettext("FALSE")));
    if b { t } else { f }
}

/// Whole numbers without ".0"; others with at most 15 significant digits, like a spreadsheet
/// shows them (a computed 15170.039999999999 is 15170.04).
fn float(f: f64) -> String {
    if f.fract() == 0.0 && f.abs() < 1e15 {
        return format!("{}", f as i64);
    }
    let plain = format!("{f}");
    let digits = plain.chars().filter(|c| c.is_ascii_digit()).count();
    if digits <= 15 || !f.is_finite() || f.abs() >= 1e15 || f.abs() < 1e-5 {
        return plain;
    }
    let int_digits = f.abs().log10().floor() as i32 + 1;
    let decimals = (15 - int_digits).max(0) as usize;
    let rounded = format!("{f:.decimals$}");
    rounded.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// 2024-03-01, 2024-03-01 14:30, 14:30:05, or a duration in hours.
fn date(dt: &ExcelDateTime) -> String {
    if dt.is_duration() {
        let secs = (dt.as_f64() * 86400.0).round() as i64;
        return format!("{}:{:02}:{:02}", secs / 3600, secs % 3600 / 60, secs % 60);
    }
    let (y, mo, d, h, mi, s, _) = dt.to_ymd_hms_milli();
    let day = dt.as_f64().trunc() == dt.as_f64();
    match (dt.as_f64() < 1.0, day) {
        (true, _) => format!("{h:02}:{mi:02}:{s:02}"),
        (false, true) => format!("{y:04}-{mo:02}-{d:02}"),
        (false, false) if s == 0 => format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}"),
        _ => format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use calamine::ExcelDateTimeType;

    #[test]
    fn values() {
        assert_eq!(float(3.0), "3");
        assert_eq!(float(0.1 + 0.2), "0.3");
        assert_eq!(float(15170.039999999999), "15170.04");
        assert_eq!(float(1.0 / 3.0), "0.333333333333333");
        assert_eq!(float(2.5), "2.5");
        let dt = |v| ExcelDateTime::new(v, ExcelDateTimeType::DateTime, false);
        assert_eq!(date(&dt(45352.0)), "2024-03-01");
        assert_eq!(date(&dt(45352.5)), "2024-03-01 12:00");
        assert_eq!(date(&dt(0.75)), "18:00:00");
        assert_eq!(date(&ExcelDateTime::new(1.5, ExcelDateTimeType::TimeDelta, false)), "36:00:00");
    }
}
