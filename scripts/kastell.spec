# The RPM package, built by build-rpm.sh. It passes in app_version and
# app_files, the folder with everything that gets installed.

# The programs are packed exactly as they were built.
%global debug_package %{nil}
%global __os_install_post %{nil}
%global _build_id_links none
# Every supported distribution reads zstd; RPM's default differs per system.
%global _binary_payload w19T0.zstdio

Name:           kastell
Version:        %{app_version}
Release:        1
Summary:        Mail client for Stalwart and other JMAP servers
License:        GPL-3.0-only
URL:            https://github.com/MartinSchillinger/Kastell
Vendor:         Martin Schillinger

# Distributions name their packages differently, but all of them provide the
# libraries by file name. rpmbuild finds the linked ones by itself; these are
# loaded while Kastell runs.
Requires:       libvulkan.so.1()(64bit)
Requires:       libwayland-client.so.0()(64bit)
# Opens links and files.
Requires:       xdg-utils
# Owns the icon folders.
Requires:       hicolor-icon-theme
# Without a graphics driver for Vulkan, no window opens. Fedora and RHEL have
# all of Mesa's in one package. openSUSE installs the one for the graphics
# card by itself and only needs the one that works without a card. A name that
# a distribution does not know is ignored.
Recommends:     mesa-vulkan-drivers
Recommends:     libvulkan_lvp

%description
Kastell keeps mail, calendars and contacts in one place. It speaks JMAP with
Stalwart and other servers, and also IMAP, CalDAV, CardDAV and Microsoft Graph.

%install
cp -a %{app_files}/. %{buildroot}/

%files
%license /usr/share/licenses/kastell/LICENSE
/usr/bin/kastell
/usr/bin/kastell-mcp
/usr/share/applications/kastell.desktop
/usr/share/icons/hicolor/*/apps/kastell.png
