//! SQLite: tables and views, the schema, the first rows of a table. Opened read-only and
//! immutable, so a preview never writes anything (no WAL, no journal, no lock).

use super::table::Table;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use std::path::Path;

/// Rows read from a table.
pub const MAX_ROWS: usize = 100_000;

pub struct Object {
    pub name: String,
    pub view: bool,
}

pub struct Database {
    pub objects: Vec<Object>,
    /// Every CREATE statement.
    pub schema: String,
}

fn open(path: &Path) -> rusqlite::Result<Connection> {
    // A URI: the path is percent-encoded so `?` and `#` in names stay part of it.
    let mut uri = String::from("file:");
    for b in path.as_os_str().as_encoded_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => uri.push(*b as char),
            _ => uri.push_str(&format!("%{b:02X}")),
        }
    }
    uri.push_str("?immutable=1");
    Connection::open_with_flags(uri, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX)
}

pub fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

pub fn read(path: &Path) -> anyhow::Result<Database> {
    let db = open(path)?;
    let mut stmt = db.prepare("SELECT type, name, sql FROM sqlite_schema WHERE sql IS NOT NULL ORDER BY CASE type WHEN 'table' THEN 0 WHEN 'view' THEN 1 ELSE 2 END, name")?;
    let mut objects = Vec::new();
    let mut schema = String::new();
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let (kind, name, sql): (String, String, String) = (row.get(0)?, row.get(1)?, row.get(2)?);
        if !schema.is_empty() {
            schema.push_str("\n\n");
        }
        schema.push_str(sql.trim());
        schema.push(';');
        if (kind == "table" || kind == "view") && !name.starts_with("sqlite_") {
            objects.push(Object { view: kind == "view", name });
        }
    }
    Ok(Database { objects, schema })
}

/// Rows in a table (a full scan: done after the list is shown).
pub fn count(path: &Path, name: &str) -> anyhow::Result<u64> {
    let db = open(path)?;
    Ok(db.query_row(&format!("SELECT count(*) FROM {}", quote(name)), [], |r| r.get::<_, i64>(0))? as u64)
}

pub fn rows(path: &Path, name: &str) -> anyhow::Result<Table> {
    let db = open(path)?;
    let mut stmt = db.prepare(&format!("SELECT * FROM {} LIMIT {}", quote(name), MAX_ROWS + 1))?;
    let columns: Vec<String> = stmt.column_names().map(str::to_string).collect();
    let n = columns.len();
    let mut table = Table::new();
    let mut rows = stmt.query([])?;
    let mut count = 0;
    while let Some(row) = rows.next()? {
        if count == MAX_ROWS {
            table.truncated = true;
            break;
        }
        for i in 0..n {
            match row.get_ref(i)? {
                ValueRef::Null => table.push_special("NULL"),
                ValueRef::Integer(v) => table.push(&v.to_string()),
                ValueRef::Real(v) => table.push(&v.to_string()),
                ValueRef::Text(t) => table.push(&String::from_utf8_lossy(t)),
                ValueRef::Blob(b) => table.push_special(&format!("BLOB · {}", glib_size(b.len()))),
            }
        }
        table.end_row();
        count += 1;
    }
    table.finish(Some(columns));
    Ok(table)
}

fn glib_size(n: usize) -> String {
    gtk::glib::format_size(n as u64).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_only_database() {
        let dir = std::env::temp_dir().join(format!("sbircia-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("prova #1?.db");
        {
            let db = Connection::open(&path).unwrap();
            db.execute_batch(
                "PRAGMA journal_mode=WAL;
                 CREATE TABLE persone (id INTEGER PRIMARY KEY, nome TEXT, foto BLOB);
                 INSERT INTO persone VALUES (1, 'Anna', x'0102'), (2, NULL, NULL);
                 CREATE VIEW nomi AS SELECT nome FROM persone;",
            )
            .unwrap();
        }
        let before: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        let db = read(&path).unwrap();
        assert_eq!(db.objects.iter().map(|o| (o.name.as_str(), o.view)).collect::<Vec<_>>(), [("persone", false), ("nomi", true)]);
        assert!(db.schema.contains("CREATE VIEW nomi"));
        assert_eq!(count(&path, "persone").unwrap(), 2);
        let t = rows(&path, "persone").unwrap();
        assert_eq!(t.columns, ["id", "nome", "foto"]);
        assert_eq!((t.cell(0, 1), t.cell(1, 1)), (Some("Anna"), Some("NULL")));
        assert!(t.is_special(1, 1) && t.is_special(0, 2) && !t.is_special(0, 1));
        let after: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(before, after, "reading must not create files");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
