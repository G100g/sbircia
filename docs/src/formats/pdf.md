# PDF

![A PDF in sbircia](../images/pdf.png)

Every page, one below the other, fit to the width of the window and rendered at your screen's
pixel density.

| Key | Action |
|---|---|
| PgDown / PgUp | next / previous page |
| Home / End | first / last page |
| Shift+↓ / Shift+↑ | scroll a little (the wheel and the touchpad scroll as usual) |

The header bar shows the current page, with the document's own page label when it has one
(`iv`, `A-3`).

## Info

The **ⓘ info** button has what you check before sending a PDF to print or to a client:

- title, author, creator application, creation and modification dates;
- **paper size**: its name, millimetres and points;
- PDF version, **PDF/A and PDF/X** conformance, web optimization;
- security restrictions, JavaScript, attachments, digital signatures;
- the **fonts**, and whether each one is embedded. Fonts that are not embedded come first and
  are highlighted: the document will look different on a computer without them.

## Password-protected documents

sbircia asks for the password in the window.

## Big documents

Pages are rendered in a worker thread when they come into view, and the ones far from the view
are dropped: a thousand-page document uses as much memory as a short one.

Zoom, text selection and search are not there yet: see the [roadmap](../roadmap.md).
