# Markdown

![A Markdown file in sbircia](../images/markdown.png)

Markdown, as GitHub writes it, rendered as a page: headings, emphasis, links, lists and task
lists, quotes and GitHub alerts (`> [!NOTE]`, `> [!WARNING]`…), tables, footnotes,
definition lists. Front matter (YAML or TOML) is shown at the top as a code block.

- **Code blocks** are highlighted and have a copy button.
- **Local images** are shown, at the width an HTML `<img width=…>` asks for if there is one.
  **Remote images are not fetched**, a preview does not go online: their alt text is shown
  instead.
- The **subtitle** has the number of words and the reading time.

| Action | How |
|---|---|
| jump to a heading | the table of contents button in the header bar |
| follow a link | click it: links to a heading (`#installation`) jump there, the others open in their application |
| see the source | the text button in the header bar |
| scroll | PgUp / PgDown, Home / End |

The text is laid out in a column of comfortable reading width, whatever the size of the
window. A README opens in a few milliseconds; files above 8 MB are shown as plain text.

HTML inside Markdown: images (`<img>`) and line breaks (`<br>`) are understood, other tags are
dropped and their text is kept.
