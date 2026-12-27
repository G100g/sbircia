# Troubleshooting

## Sushi opens instead of sbircia

Nautilus asks D-Bus for its previewer, and D-Bus may still be running Sushi. `install.sh`
asks it to reload and stops Sushi; if Sushi keeps opening, log out and back in.

Check that the registration is there:

```sh
cat ~/.local/share/dbus-1/services/org.gnome.NautilusPreviewer.service
```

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
./install.sh uninstall
```
