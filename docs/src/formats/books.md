# E-books and comics

## E-books

![An e-book in sbircia](../images/ebook.png)

EPUB 2 and 3. The page shows the **cover**, title, authors, series with its number,
publisher, year and language, the subjects as tags and the description; below them the
**table of contents**, which you can fold, and the **beginning of the book** as plain text.
PgUp / PgDown scroll.

The **ⓘ info** button adds the ISBN, the contributors with their role (translator, editor,
illustrator…), dates, rights, the EPUB version and the number of chapters.

- The cover is found however the book declares it: as an EPUB 3 cover image, an EPUB 2
  `<meta name="cover">`, or the picture on a cover page.
- The table of contents comes from the navigation document (EPUB 3) or the NCX (EPUB 2); the
  series from EPUB 3 collections or from Calibre's metadata.
- The short pages at the start (cover, title page, copyright) are skipped, so the text shown is
  where the book begins.
- A book protected by DRM shows its metadata and says it is protected; its text cannot be read.

## Kindle books

MOBI, AZW and AZW3 (KF8), shown on the same page as an EPUB: cover, title, authors,
publisher, year, language, subjects, description, table of contents and the beginning of the
text. The info button adds the ISBN, contributors, date, rights and the format: MOBI, KF8, or
both in one file, as kindlegen makes them.

- DRM encrypts only the text: the metadata, the cover and the table of contents of a protected
  book are still shown.
- KFX and Topaz, Amazon's other formats, are not supported.
- Only the parts needed are read from the file: a long novel opens in a few milliseconds.

## Comics

![A comic in sbircia](../images/comic.png)

CBZ, CBR, CB7 and CBT: one page at a time, with the series and issue number in the subtitle.

| Action | How |
|---|---|
| next / previous page | PgDown / PgUp, the buttons, or a click on the right / left third of the page |
| first / last page | Home / End |
| jump to a page | the slider |

- Pages are the images in the archive in natural order (`p2` before `p10`), whatever their
  order inside it.
- `ComicInfo.xml` gives the subtitle and the info button: writer, artists, colourist,
  publisher, date, summary… A manga marked right-to-left is read from right to left.
- The first page is shown at once; the others are read a few at a time around the one you are
  on, so even a solid RAR or 7z archive turns pages quickly.
