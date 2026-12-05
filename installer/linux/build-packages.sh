#!/usr/bin/env bash
set -euo pipefail

package_dir="$(cd -- "$(dirname -- "$0")" && pwd)"
project="$(cd -- "$package_dir/../.." && pwd)"
bin="$(realpath -- "${1:?binary directory required}")"
output="${2:?output directory required}"
format="${3:-deb}"
mkdir -p -- "$output"
output="$(realpath -- "$output")"
agent="$bin/synapta-connect"
portable="$bin/synapta-connect-portable"
version="$("$agent" --version)"
version="${version#synapta-connect }"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
test "$("$portable" --version)" = "synapta-connect-portable $version"

case "$(uname -m)" in
    x86_64) deb=amd64; rpm=x86_64 ;;
    aarch64) deb=arm64; rpm=aarch64 ;;
    armv7l) deb=armhf; rpm=armv7hl ;;
    *) printf 'Unsupported Linux architecture: %s\n' "$(uname -m)" >&2; exit 2 ;;
esac
stage="$(mktemp -d)"
trap 'rm -rf -- "$stage"' EXIT

case "$format" in
    deb)
        test "$(dpkg --print-architecture)" = "$deb"
        mkdir -p "$stage/debian" "$stage/deb/DEBIAN"
        cat > "$stage/debian/control" <<'EOF'
Source: synapta-connect
Section: net
Priority: optional
Maintainer: Synapta

Package: synapta-connect
Architecture: any
Description: Synapta Connect agent
EOF
        dependencies="$(cd "$stage" && dpkg-shlibdeps -O -e"$agent" -e"$portable")"
        dependencies="${dependencies#shlibs:Depends=}"
        cat > "$stage/deb/DEBIAN/control" <<EOF
Package: synapta-connect
Version: $version
Architecture: $deb
Section: net
Priority: optional
Maintainer: Synapta
Depends: systemd${dependencies:+, $dependencies}
Description: Synapta Connect agent with a local management panel
EOF
        install -D -m 0755 "$agent" "$stage/deb/usr/bin/synapta-connect"
        install -D -m 0644 "$package_dir/synapta-connect.service" "$stage/deb/lib/systemd/system/synapta-connect.service"
        install -D -m 0644 "$package_dir/synapta-connect.conf" "$stage/deb/usr/lib/sysusers.d/synapta-connect.conf"
        install -D -m 0644 "$project/LICENSE" "$stage/deb/usr/share/doc/synapta-connect/copyright"
        install -D -m 0644 "$project/docs/THIRD_PARTY_NOTICES.txt" "$stage/deb/usr/share/doc/synapta-connect/THIRD_PARTY_NOTICES.txt"
        for script in postinst prerm postrm; do
            install -m 0755 "$package_dir/deb/$script" "$stage/deb/DEBIAN/$script"
        done
        dpkg-deb --root-owner-group --build "$stage/deb" "$output/synapta-connect_${version}_${deb}.deb"
        ;;
    rpm)
        for dir in BUILD BUILDROOT RPMS SOURCES SPECS SRPMS; do mkdir -p "$stage/$dir"; done
        install -m 0755 "$agent" "$stage/SOURCES/synapta-connect"
        install -m 0644 "$package_dir/synapta-connect.service" "$package_dir/synapta-connect.conf" "$project/LICENSE" "$project/docs/THIRD_PARTY_NOTICES.txt" "$stage/SOURCES"
        rpmbuild -bb --target "$rpm" --define "_topdir $stage" --define "synapta_version $version" "$package_dir/synapta-connect.spec"
        find "$stage/RPMS" -name 'synapta-connect-*.rpm' -type f -exec cp -- '{}' "$output/" +
        ;;
    *) printf 'Package format must be deb or rpm\n' >&2; exit 2 ;;
esac

portable_name="SynaptaConnectPortable-v$version-linux-$deb"
mkdir -p "$stage/$portable_name"
install -m 0755 "$portable" "$stage/$portable_name/synapta-connect-portable"
install -m 0644 "$package_dir/PORTABLE.md" "$project/LICENSE" "$project/docs/THIRD_PARTY_NOTICES.txt" "$stage/$portable_name"
tar -C "$stage" -czf "$output/$portable_name.tar.gz" "$portable_name"
(
    cd "$output"
    shopt -s nullglob
    sha256sum -- ./*.deb ./*.rpm ./*.tar.gz > SHA256SUMS
)
