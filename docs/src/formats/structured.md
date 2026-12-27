# Structured data

![A JSON file in sbircia](../images/json.png)

JSON, YAML, TOML and XML as a tree you can fold, with every value in a coloured tag by type:
strings, numbers, booleans, null, dates; objects and arrays show their size. In XML,
elements are tags, attributes are `@name` rows, and an element with only text becomes a plain
value.

| Action | How |
|---|---|
| expand / collapse | click the arrow, Enter, → / ← |
| search keys and values | Ctrl+F or `/` (results show their path) |
| copy the value / the path | right click, Ctrl+C / Ctrl+Shift+C |
| see the text of the file | the text button in the header bar |

- Paths look like `a.b[3].c` (JSON, YAML, TOML) or `/catalog/book[2]/@id` (XML). Copying an
  object or an array gives it as indented JSON.
- A file with a syntax error opens in the text view, at the line of the error, with the message
  above it.
- A minified JSON file, all on one line, is shown indented in the text view.
- YAML: anchors and aliases, several documents in one file, YAML 1.2 types.

Big files are fine: a 48 MB JSON file with 3.4 million values opens in about a third of a
second, and search takes about 50 milliseconds. Files above 64 MB are shown as plain text.
