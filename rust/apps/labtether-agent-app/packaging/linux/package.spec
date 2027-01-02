Name: labtether-agent-app
Version: @VERSION@
Release: 1
Summary: LabTether agent for this computer, with its app
License: Apache-2.0
URL: https://github.com/labtether/labtether
Requires: fontconfig, libxkbcommon, libxkbcommon-x11
Recommends: polkit
# The programs are finished. Do not change them here.
%global debug_package %{nil}
%global __strip /bin/true
%global _build_id_links none
# The programs in `setup` are for the agent, so the libraries they name are not needed by this.
AutoReqProv: no

%description
Connects this computer to a LabTether Hub. The app shows the state of the agent in the top bar
and sets the agent up the first time.

%install
cp -a @TREE@/. %{buildroot}/

%preun
@BEFORE_REMOVAL@

%files
%defattr(-, root, root)
/usr/bin/labtether-agent-app
/usr/lib/labtether-agent
/usr/share/applications/com.labtether.agent.app.desktop
/usr/share/icons/hicolor/scalable/apps/com.labtether.agent.app.svg
/usr/share/polkit-1/actions/com.labtether.agent.policy
%config(noreplace) /etc/xdg/autostart/com.labtether.agent.app.desktop
