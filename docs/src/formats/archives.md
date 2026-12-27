# Archives

![An archive in sbircia](../images/archive.png)

zip, 7z, rar, tar (also compressed: `.tar.gz`, `.tar.xz`, `.tar.zst`…), iso, deb, cpio,
jar, apk: a tree of the content with size and date, sortable columns and search.

| Action | How |
|---|---|
| open a file with its default application | double click, or Enter on the row |
| open with… / extract… | the ⋮ button on the row, or right click |
| extract a folder | ⋮ → extract folder |
| extract everything | the extract button in the header bar: a folder named after the archive |
| search | Ctrl+F or `/`; Enter or ↓ moves to the results |
| move in the list | click a row, then ↑ ↓ move, → expands, ← collapses or goes to the parent folder; Esc gives the arrows back to Nautilus |

- Files you open are extracted to `~/.cache/sbircia/extract/`; copies older than a day are
  deleted.
- Extracting never overwrites anything: if the name exists, the copy is called `name (2)`.
- Entries with `..` or an absolute path inside the archive are skipped.
- Password-protected archives are not supported yet.

Documents that are zip files inside (ODT, DOCX, EPUB…) are not shown as archives: they have
their own previewer, or the system thumbnail.
