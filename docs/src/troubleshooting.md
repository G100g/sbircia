# Troubleshooting

## Sushi opens instead of sbircia

Nautilus asks D-Bus for its previewer. Check that sbircia is enabled for your user:

```sh
cat ~/.local/share/dbus-1/services/org.gnome.NautilusPreviewer.service
```

The file should end with `Exec=` and the path of `sbircia`. If it is missing, run
`sbircia --enable`: it writes the file, asks D-Bus to reload and stops Sushi if it is running.
If Sushi still opens, log out and back in.

## Files shows no previews at all after removing sbircia

The space bar does nothing, and neither sbircia nor Sushi opens. This happens when sbircia was
removed (with the package manager, or by deleting the program) without running
`sbircia --disable` first: the file `--enable` wrote is still there and tells D-Bus to start a
program that no longer exists. D-Bus does not fall back to Sushi on its own, and a package cannot
clean up the home folders of its users.

Delete the file, as every user who had enabled sbircia:

```sh
rm ~/.local/share/dbus-1/services/org.gnome.NautilusPreviewer.service
```

Sushi is used again from the next preview; if it is not, log out and back in. If you meant to
keep sbircia (for example it moved to another folder), run `sbircia --enable` again instead.

## A file opens in the wrong previewer, or not at all

```sh
sbircia --list            # which previewers exist, their formats and priority
sbircia path/to/file      # open the file directly and watch the terminal
```

When no previewer can show a file, the card at the end lists what each one answered.

## Logs

sbircia runs as a D-Bus service; its messages go to the user journal:

```sh
journalctl --user -f
```

To see them in a terminal instead, stop the running service and start sbircia by hand; Nautilus
will use it until it exits:

```sh
pkill -x sbircia
sbircia
```

## Going back to Sushi

```sh
sbircia --disable
```

Sushi is used again from the next preview; sbircia stays installed.
