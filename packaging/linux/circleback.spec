# Binary RPM from an already built target/release/circleback.
# Built by packaging/linux/package.sh with rpmbuild --define "cb_version ..." --define "cb_root ...".
Name:           circleback
Version:        %{cb_version}
Release:        1
Summary:        Fast file manager with Miller columns
License:        Proprietary
URL:            https://github.com/nannolo45/circleback
Requires:       glib2
Recommends:     wl-clipboard
AutoReqProv:    yes

# Prebuilt and already stripped by cargo.
%global debug_package %{nil}
%global __strip /bin/true

%description
CircleBack is a fast, keyboard-friendly file manager with Miller columns,
split view, tabs, saved views, quick preview and search. It can replace
GNOME Files as the default file manager (Settings > General).

%install
install -Dm755 %{cb_root}/target/release/circleback %{buildroot}%{_bindir}/circleback
install -Dm644 %{cb_root}/packaging/linux/io.github.nannolo45.CircleBack.desktop %{buildroot}%{_datadir}/applications/io.github.nannolo45.CircleBack.desktop
install -Dm644 %{cb_root}/packaging/linux/io.github.nannolo45.CircleBack.Extract.desktop %{buildroot}%{_datadir}/applications/io.github.nannolo45.CircleBack.Extract.desktop
install -Dm644 %{cb_root}/packaging/linux/io.github.nannolo45.CircleBack.metainfo.xml %{buildroot}%{_datadir}/metainfo/io.github.nannolo45.CircleBack.metainfo.xml
install -Dm644 %{cb_root}/packaging/linux/io.github.nannolo45.CircleBack.search-provider.ini %{buildroot}%{_datadir}/gnome-shell/search-providers/io.github.nannolo45.CircleBack.search-provider.ini
install -Dm644 %{cb_root}/packaging/linux/io.github.nannolo45.CircleBack.SearchProvider.service %{buildroot}%{_datadir}/dbus-1/services/io.github.nannolo45.CircleBack.SearchProvider.service
install -Dm644 %{cb_root}/assets/icon/circleback.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/io.github.nannolo45.CircleBack.svg

%files
%{_bindir}/circleback
%{_datadir}/applications/io.github.nannolo45.CircleBack.desktop
%{_datadir}/applications/io.github.nannolo45.CircleBack.Extract.desktop
%{_datadir}/icons/hicolor/scalable/apps/io.github.nannolo45.CircleBack.svg
%{_datadir}/metainfo/io.github.nannolo45.CircleBack.metainfo.xml
%{_datadir}/gnome-shell/search-providers/io.github.nannolo45.CircleBack.search-provider.ini
%{_datadir}/dbus-1/services/io.github.nannolo45.CircleBack.SearchProvider.service
