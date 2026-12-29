Name:           sbircia
Version:        0.1.0
Release:        1%{?dist}
Summary:        File previewer for GNOME Files, a drop-in replacement for Sushi

License:        GPL-3.0-or-later
URL:            https://github.com/G100g/sbircia
# Built by packaging/make-dist.sh: the sources with the Rust crates vendored.
Source0:        %{url}/releases/download/v%{version}/%{name}-%{version}.tar.gz

ExclusiveArch:  %{rust_arches}

BuildRequires:  cargo >= 1.92
BuildRequires:  rust >= 1.92
BuildRequires:  gcc
BuildRequires:  gettext
BuildRequires:  pkgconfig(gtk4) >= 4.14
BuildRequires:  pkgconfig(libadwaita-1) >= 1.4
BuildRequires:  pkgconfig(gtksourceview-5)
BuildRequires:  pkgconfig(poppler-glib) >= 24.12
BuildRequires:  pkgconfig(gstreamer-1.0)
BuildRequires:  pkgconfig(gstreamer-app-1.0)
BuildRequires:  pkgconfig(libarchive)
BuildRequires:  pkgconfig(sqlite3)
# For %check: the archive tests create a tarball, the MIME tests read shared-mime-info.
BuildRequires:  bsdtar
BuildRequires:  shared-mime-info

Requires:       gstreamer1-plugins-good
Recommends:     nautilus
Suggests:       gstreamer1-plugins-bad-free
Suggests:       gstreamer1-plugin-libav
Suggests:       unzip

%description
A file previewer for GNOME Files (Nautilus), a drop-in replacement for Sushi.
Besides images, video, audio, PDF and text it previews e-books and comics,
Markdown, spreadsheets and SQLite databases, JSON/YAML/TOML trees, archives and
3D models. Run "sbircia --enable" to use it as the previewer for your user.

%prep
%autosetup -p1

%build
# The tarball's .cargo/config.toml points cargo at vendor/: no network needed.
cargo build --frozen --offline --release

%install
./install.sh --prefix %{_prefix} --destdir %{buildroot} --no-build
%find_lang %{name}

%check
cargo test --frozen --offline --release

%files -f %{name}.lang
%license LICENSE
%doc README.md
%{_bindir}/sbircia
%{_datadir}/sbircia/
%{_metainfodir}/io.github.g100g.Sbircia.metainfo.xml

%changelog
* Fri Jan 01 2027 Giorgio Aquino <G100g@users.noreply.github.com> - 0.1.0-1
- First release
