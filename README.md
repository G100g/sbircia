# sbircia

Anteprima dei file per GNOME Nautilus, **plugin-first**, scritta in Rust (GTK4 + libadwaita).
Sostituisce Sushi: selezioni un file in Nautilus, premi la **barra spaziatrice** e si apre sbircia.

Ogni formato si aggiunge con un **plugin**: una cartella con un `plugin.toml` e un eseguibile
qualsiasi (shell, Python, Rust…). Il plugin converte il file in qualcosa che il core sa mostrare:
un'immagine o del testo.

## Requisiti (CachyOS / Arch)

```sh
sudo pacman -S --needed rust gtk4 libadwaita gtksourceview5 unzip poppler libarchive
```

`unzip` serve al plugin 3MF, `poppler` al plugin PDF, `libarchive` (bsdtar) al plugin archivi.

## Installazione

```sh
./install.sh             # compila e installa per l'utente corrente, senza root
./install.sh uninstall   # rimuove tutto: torna Sushi
```

Cosa fa `install.sh`:

- copia il binario in `~/.local/bin/sbircia`
- copia i plugin in `~/.local/share/sbircia/plugins/`
- crea `~/.local/share/dbus-1/services/org.gnome.NautilusPreviewer.service`.
  La cartella D-Bus dell'utente ha la precedenza su `/usr/share`: Sushi resta installato ma non viene più usato.
- chiude il previewer in esecuzione e Nautilus (`nautilus -q`)

Se Nautilus apre ancora Sushi, fai logout e login.

## Uso

| Tasto | Azione |
|---|---|
| Spazio / Esc | chiude l'anteprima |
| ← → ↑ ↓ | file precedente/successivo in Nautilus (segnale `SelectionEvent`) |

Comandi utili:

```sh
sbircia --list-plugins     # plugin trovati, con priorità e cartella
sbircia file.3mf           # apre un file direttamente, senza Nautilus (sviluppo)
SBIRCIA_PLUGIN_PATH=./plugins cargo run -- file.3mf   # prova i plugin del repo
```

Per vedere i log del servizio: `journalctl --user -f` (oppure fai partire `sbircia` a mano da
terminale dopo aver chiuso quello in esecuzione con `pkill -x sbircia`).

## Scrivere un plugin

```
~/.local/share/sbircia/plugins/
└── mioformato/
    ├── plugin.toml
    └── preview.sh
```

```toml
name = "mioformato"
mime = ["application/x-mioformato", "text/*"]   # esatti, tipi padre, o prefisso/*
extensions = ["mio"]                            # opzionale, utile se il MIME è sconosciuto
priority = 50                                   # più alto = provato prima (default 50)
exec = ["./preview.sh", "%i", "%s"]             # %i path, %u URI, %m MIME, %s dimensione (px)
timeout_ms = 5000                               # default 5000
```

**Protocollo:** il plugin scrive su stdout **una riga JSON** (intestazione), poi i dati.

| Intestazione | Dati dopo la riga |
|---|---|
| `{"kind":"image"}` | byte PNG, JPEG o TIFF |
| `{"kind":"text","lang":"json"}` | testo UTF-8; `lang` = id GtkSourceView, opzionale |
| `{"kind":"markdown"}` | testo Markdown (per ora mostrato con evidenziazione) |
| `{"kind":"error","message":"..."}` | niente; sbircia prova il plugin successivo |

Un codice di uscita diverso da 0, un timeout o un output non valido hanno lo stesso effetto: si
passa al plugin successivo, poi ai renderer integrati (immagini, testo), infine alla scheda con le
informazioni del file e l'elenco degli errori.

Esempio minimo (anteprima di un file `.gcode`: solo l'intestazione):

```sh
#!/bin/sh
printf '{"kind":"text","lang":"gcode"}\n'
head -n 80 "$1"
```

Un plugin con lo stesso `name` in `~/.local/share` sostituisce quello di sistema
(`/usr/share/sbircia/plugins`). Ordine di ricerca: `$SBIRCIA_PLUGIN_PATH`, poi
`$XDG_DATA_HOME`, poi `$XDG_DATA_DIRS`.

## Plugin inclusi

| Plugin | Formato | Come |
|---|---|---|
| `3mf` | 3MF di Bambu Studio, Orca, PrusaSlicer | estrae `Metadata/plate_1.png` |
| `pdf` | PDF | prima pagina con `pdftocairo` |
| `archive` | zip, tar.*, 7z, rar | elenco dei file con `bsdtar` |

## Architettura

```
Nautilus ──D-Bus──> dbus.rs  (org.gnome.NautilusPreviewer2: ShowFile, Close, Visible, SelectionEvent)
                       │
                   window.rs  (finestra adw, nascosta invece di distrutta; annulla il job precedente)
                       │
                   render.rs  resolve(): plugin per priorità → integrati → scheda info
                       │
                  plugins.rs  carica i manifest, avvia il processo (gio::Subprocess),
                              timeout, kill se l'utente cambia file, parse dell'output
```

L'interfaccia D-Bus segue `src/nautilus-previewer.c` di Nautilus:
`ShowFile(s uri, s window_handle, b close_if_already_visible, s activation_token)`.
Le versioni molto vecchie di Nautilus usano `ShowFile(ssb)` e non sono supportate.

## Limiti attuali e prossimi passi

- La finestra non è "figlia" della finestra di Nautilus (`window_handle` è ignorato).
- Nessuna sandbox per i plugin: girano con i tuoi permessi. Prossimo passo: `bwrap`, come i thumbnailer di GNOME.
- Nessuna cache dei risultati (chiave consigliata: percorso + mtime).
- Nuovi tipi di output: `markdown` renderizzato (WebKit), `table` (CSV, SQLite), `model3d` (glTF/GLB con un visualizzatore 3D), `multi` (più pagine, es. tutti i piatti di un 3MF).
- Segnali `NavigateTo` (Invio su una cartella), `Rename`, `Trash`: definiti da Nautilus, non ancora inviati.
- Il servizio resta attivo dopo il primo uso; si può aggiungere un'uscita dopo N minuti di inattività.
