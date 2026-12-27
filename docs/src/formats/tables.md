# Tables

![A spreadsheet in sbircia](../images/spreadsheet.png)

CSV and TSV files, spreadsheets (xlsx, xlsm, xlsb, xls, ods) and SQLite databases, in a table
with row numbers and column titles. Numbers are right-aligned; the bar at the bottom says how
many rows and columns there are.

## Copying

| Action | How |
|---|---|
| select a cell | click it; arrows, Tab, PgUp / PgDown, Home / End move the selection; Esc clears it |
| copy the cell | double click, Ctrl+C, or right click → *Copy value* |
| copy the row | Ctrl+Shift+C, or right click → *Copy row*: the values separated by tabs, so a spreadsheet pastes them into separate cells |

## CSV and TSV

sbircia works out the **encoding** (UTF-8, UTF-16, or Windows-1252 for files from old Windows
programs), the **delimiter** (comma, semicolon, tab, pipe) and whether the first row is a
**header**, and says what it found in the bottom bar. The text button in the header bar shows
the file as text, in the same encoding.

Up to two million rows are shown; a million rows open in about a fifth of a second.

## Spreadsheets

One tab per sheet at the bottom, as in a spreadsheet application; hidden sheets are in
italics. When the tabs do not fit, arrows at their sides (or the mouse wheel) scroll them.

Each sheet shows its values as the file stores them: the results of formulas, dates as
`2024-03-01`, errors such as `#DIV/0!` dimmed. Without a header row the columns are lettered
A, B, C and the rows keep their numbers in the sheet.

## SQLite

![A SQLite database in sbircia](../images/sqlite.png)

The tables and views are listed on the side, with the number of rows of each table; the
selected one shows its first 100,000 rows, with NULL and binary values (BLOB) dimmed. The text
button shows the **schema**: the `CREATE` statements of the database.

The database is opened read-only and immutable: looking at it never writes a journal or a
lock next to it, and never disturbs an application that is using it.
