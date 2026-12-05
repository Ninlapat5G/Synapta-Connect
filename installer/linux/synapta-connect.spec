Name: synapta-connect
Version: %{synapta_version}
Release: 1%{?dist}
Summary: Synapta Connect agent with a local management panel
License: LicenseRef-Synapta-Connect
Requires: systemd
Source0: synapta-connect
Source1: synapta-connect.service
Source2: synapta-connect.conf
Source3: LICENSE
Source4: THIRD_PARTY_NOTICES.txt
%global debug_package %{nil}

%description
Synapta Connect Agent for Linux.

%install
install -D -m 0755 %{SOURCE0} %{buildroot}%{_bindir}/synapta-connect
install -D -m 0644 %{SOURCE1} %{buildroot}/usr/lib/systemd/system/synapta-connect.service
install -D -m 0644 %{SOURCE2} %{buildroot}/usr/lib/sysusers.d/synapta-connect.conf
install -D -m 0644 %{SOURCE3} %{buildroot}%{_licensedir}/%{name}/LICENSE
install -D -m 0644 %{SOURCE4} %{buildroot}%{_licensedir}/%{name}/THIRD_PARTY_NOTICES.txt

%post
systemd-sysusers synapta-connect.conf
if [ -d /run/systemd/system ]; then
    systemctl daemon-reload
    if [ "$1" -eq 1 ]; then
        systemctl enable --now synapta-connect.service
    else
        systemctl try-restart synapta-connect.service
    fi
fi

%preun
if [ "$1" -eq 0 ] && [ -d /run/systemd/system ]; then
    systemctl disable --now synapta-connect.service
fi

%postun
if [ -d /run/systemd/system ]; then systemctl daemon-reload; fi

%files
%{_bindir}/synapta-connect
/usr/lib/systemd/system/synapta-connect.service
/usr/lib/sysusers.d/synapta-connect.conf
%license %{_licensedir}/%{name}/LICENSE
%license %{_licensedir}/%{name}/THIRD_PARTY_NOTICES.txt
