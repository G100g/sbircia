#!/bin/sh
# Extracts the translatable strings into po/sbircia.pot and merges them into every po/<lang>.po.
# Run from anywhere: ./po/update.sh
set -eu
cd "$(dirname "$0")/.."

# Files that use gettext but are missing from POTFILES.in.
listed=$(grep -v '^#' po/POTFILES.in | grep .)
for f in $(grep -rlE '\b(n?gettext(_[fn])?)\(' src --include='*.rs' | grep -v '^src/i18n.rs$' | sort); do
    echo "$listed" | grep -qx "$f" || echo "warning: $f uses gettext but is not in po/POTFILES.in" >&2
done

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
xgettext --language=Rust --from-code=UTF-8 \
    --files-from=po/POTFILES.in \
    --keyword=gettext --keyword=gettext_f \
    --keyword=ngettext:1,2 --keyword=ngettext_f:1,2 --keyword=ngettext_n:1,2 \
    --add-comments=Translators \
    --package-name=sbircia --package-version="$version" \
    --msgid-bugs-address=https://github.com/G100g/sbircia/issues \
    --sort-by-file --output=po/sbircia.pot

for lang in $(grep -v '^#' po/LINGUAS); do
    if [ -f "po/$lang.po" ]; then
        msgmerge --quiet --update --backup=none --previous "po/$lang.po" po/sbircia.pot
    else
        msginit --no-translator --locale="$lang" --input=po/sbircia.pot --output-file="po/$lang.po"
    fi
    printf '%s: ' "$lang"
    msgfmt --check --statistics --output-file=/dev/null "po/$lang.po"
done
