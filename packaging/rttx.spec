# RPM of rttx, for COPR and for local builds with `just rpm`.
#
# The build needs the network. The server is linked statically against musl,
# so that the one executable runs on every host it is copied to, and Fedora
# has no musl target for its own Rust; libcosmic is not packaged either. The
# toolchain the repository pins is therefore fetched with rustup and the
# crates with cargo. In COPR, enable "internet access during builds".

%global app_id io.github.IllyaYalovyy.rttx
# The executables are stripped by their build profiles.
%global debug_package %{nil}

Name:           rttx-iced
# The version of the workspace's Cargo.toml, with `~` before a pre-release.
Version:        2.0.0~alpha.3
Release:        1%{?dist}
Summary:        Tiling terminal whose panes keep running on their hosts

# rttx itself. The crates linked into it carry their own licences, all of
# them among those that deny.toml allows.
License:        GPL-3.0-or-later
URL:            https://github.com/IllyaYalovyy/rttx
Source0:        %{name}-%{version}.tar.gz

ExclusiveArch:  x86_64
Conflicts:      rttx

BuildRequires:  gcc
BuildRequires:  just
BuildRequires:  rustup
BuildRequires:  pkgconfig(xkbcommon)
BuildRequires:  desktop-file-utils
BuildRequires:  appstream

# Loaded at run time, so not found by the dependency generator.
Requires:       libwayland-client
Requires:       libwayland-cursor
Requires:       libwayland-egl
Recommends:     mesa-vulkan-drivers
Recommends:     cosmic-icon-theme

%description
rttx is an Iced/libcosmic tiling terminal for Linux. Every pane runs on a small
server on its host, this computer or one reached with ssh, and the server
keeps the pane's program, screen and scrollback when the window closes, the
connection drops or the server itself is updated. One tab can hold panes of
several hosts, and the server installs and updates itself on remote hosts.

%prep
%autosetup

%build
# A builder has no toolchain yet; a developer's machine has its own.
if ! command -v cargo >/dev/null; then
    export CARGO_HOME="$PWD/.cargo-home" RUSTUP_HOME="$PWD/.rustup-home"
    rustup-init -y --no-modify-path --profile minimal --default-toolchain none
    export PATH="$CARGO_HOME/bin:$PATH"
fi
just dist

%install
just destdir=%{buildroot} prefix=%{_prefix} install

%check
desktop-file-validate %{buildroot}%{_datadir}/applications/%{app_id}.desktop
appstreamcli validate --no-net %{buildroot}%{_datadir}/metainfo/%{app_id}.metainfo.xml

%files
%license LICENSE
%doc README.md CHANGELOG.md
%{_bindir}/rttx
%{_bindir}/rttx-server
%{_datadir}/applications/%{app_id}.desktop
%{_datadir}/metainfo/%{app_id}.metainfo.xml
%{_datadir}/icons/hicolor/scalable/apps/%{app_id}.svg

%changelog
* Sat Jan 02 2027 Illya Yalovyy - 2.0.0~alpha.3-1
- Follow COSMIC desktop colours by default and add ten terminal schemes.

* Thu Dec 31 2026 Illya Yalovyy - 2.0.0~alpha.2-1
- Publish the first Iced packages with updated zbus dependencies.

* Fri Dec 25 2026 Illya Yalovyy - 2.0.0~alpha.1-1
- Rewritten from the ground up: see CHANGELOG.md.
