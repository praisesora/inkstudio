#!/usr/bin/env bash
# Checks the Linux bundles that `tauri build` made: one .deb, .rpm and .AppImage each, the
# `.desktop` entry inside every one (deep links need `Exec=... %U` and x-scheme-handler/inkstudio),
# the shared-mime-info file and the package dependencies from src-tauri/tauri.linux.conf.json.
#
# Usage: verify-linux-bundles.sh <bundle dir> [--expect-updater-sig]
# Needs: jq, dpkg-deb, rpm, rpm2cpio, cpio, bsdtar, desktop-file-validate.
set -euo pipefail

bundle_dir=$(realpath "${1:?usage: verify-linux-bundles.sh <bundle dir> [--expect-updater-sig]}")
expect_sig=false
[ "${2:-}" = "--expect-updater-sig" ] && expect_sig=true

repo_root=$(cd "$(dirname "$0")/../.." && pwd)
conf="$repo_root/src-tauri/tauri.linux.conf.json"
base_conf="$repo_root/src-tauri/tauri.conf.json"
mime_xml="$repo_root/src-tauri/linux/ink-studio-mime.xml"

product=$(jq -r .productName "$base_conf")
bin=ink-studio
desktop_rel="usr/share/applications/$product.desktop"
mime_rel="usr/share/mime/packages/ink-studio.xml"
want_exec="Exec=$bin %U"
want_mime="MimeType=$(jq -r '[.bundle.fileAssociations[].mimeType] | join(";")' "$conf");x-scheme-handler/inkstudio;"

failures=0
fail() { echo "::error title=linux bundle::$*"; failures=$((failures + 1)); }
pass() { echo "  ok: $*"; }

one_file() { # <dir> <glob>: prints the only match; with none or several prints them and fails
  local matches=()
  shopt -s nullglob
  matches=("$1"/$2)
  shopt -u nullglob
  if [ "${#matches[@]}" -ne 1 ]; then
    echo "${#matches[@]} match(es): ${matches[*]:-none}"
    return 1
  fi
  echo "${matches[0]}"
}

check_desktop() { # <label> <desktop file>
  local label=$1 file=$2
  if [ ! -f "$file" ]; then
    fail "$label: no .desktop file at ${file#"$work"/}"
    return
  fi
  echo "  --- $label: ${file#"$work"/}"
  sed 's/^/  | /' "$file"
  grep -qxF "$want_exec" "$file" && pass "$label: $want_exec" || fail "$label: missing line '$want_exec'"
  grep -qxF "$want_mime" "$file" && pass "$label: $want_mime" || fail "$label: missing line '$want_mime'"
  grep -qxF "Categories=Graphics;" "$file" && pass "$label: Categories=Graphics;" || fail "$label: missing Categories=Graphics;"
  grep -qxF "StartupWMClass=$bin" "$file" && pass "$label: StartupWMClass=$bin" || fail "$label: missing StartupWMClass=$bin"
  if desktop-file-validate "$file"; then pass "$label: desktop-file-validate"; else fail "$label: desktop-file-validate reported errors"; fi
}

check_tree() { # <label> <extracted root>: binary, desktop entry, MIME file, icon
  local label=$1 root=$2
  [ -x "$root/usr/bin/$bin" ] && pass "$label: usr/bin/$bin" || fail "$label: usr/bin/$bin missing"
  check_desktop "$label" "$root/$desktop_rel"
  if cmp -s "$mime_xml" "$root/$mime_rel"; then pass "$label: $mime_rel"; else fail "$label: $mime_rel missing or differs from src-tauri/linux/ink-studio-mime.xml"; fi
  compgen -G "$root/usr/share/icons/hicolor/*/apps/$bin.png" > /dev/null && pass "$label: hicolor icons" || fail "$label: no hicolor icons"
}

check_only_app_binary() { # <label> <extracted root>: usr/bin holds the app and nothing else
  local label=$1 root=$2 extra
  extra=$(find "$root/usr/bin" -mindepth 1 ! -name "$bin" -printf '%f ' 2>/dev/null)
  [ -z "$extra" ] && pass "$label: usr/bin holds only $bin" || fail "$label: unexpected files in usr/bin: $extra"
}

check_depends() { # <label> <jq path> <actual list, one per line>
  local label=$1 path=$2 actual=$3 dep
  while IFS= read -r dep; do
    grep -qxF "$dep" <<< "$actual" && pass "$label requires $dep" || fail "$label: dependency '$dep' missing (have: $(tr '\n' ' ' <<< "$actual"))"
  done < <(jq -r "$path[]" "$conf")
}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

echo "== .deb"
if deb=$(one_file "$bundle_dir/deb" '*.deb'); then
  echo "  $(basename "$deb") ($(stat -c %s "$deb") bytes)"
  dpkg-deb -x "$deb" "$work/deb"
  check_tree deb "$work/deb"
  check_only_app_binary deb "$work/deb"
  check_depends deb .bundle.linux.deb.depends "$(dpkg-deb -f "$deb" Depends | tr ',' '\n' | sed 's/^ *//; s/ *$//; s/ *(.*)$//')"
  recommends=$(dpkg-deb -f "$deb" Recommends | tr ',' '\n' | sed 's/^ *//; s/ *$//')
  grep -qxF ffmpeg <<< "$recommends" && pass "deb recommends ffmpeg" || fail "deb: Recommends lacks ffmpeg (have: $recommends)"
else
  fail "expected exactly one .deb in $bundle_dir/deb, found $deb"
fi

echo "== .rpm"
if rpm_file=$(one_file "$bundle_dir/rpm" '*.rpm'); then
  echo "  $(basename "$rpm_file") ($(stat -c %s "$rpm_file") bytes)"
  rpm -qp --qf '  payload %{PAYLOADFORMAT}/%{PAYLOADCOMPRESSOR}, rpm format of %{RPMVERSION}\n' "$rpm_file" \
    || fail "rpm: 'rpm -qp' cannot read the package"
  # Unpacking is only for inspection (the real install test is dnf on Fedora): Ubuntu's rpm2cpio
  # is older than the rpm crate that wrote the package, so fall back to libarchive.
  mkdir -p "$work/rpm"
  if (cd "$work/rpm" && rpm2cpio "$rpm_file" > "$work/payload.cpio" 2> "$work/rpm2cpio.err" \
      && cpio -idm --quiet < "$work/payload.cpio" 2> "$work/cpio.err"); then
    pass "rpm: payload unpacked with rpm2cpio"
  else
    echo "  note: rpm2cpio | cpio failed ($(stat -c %s "$work/payload.cpio" 2>/dev/null || echo 0) cpio bytes):" \
      "$(cat "$work/rpm2cpio.err" "$work/cpio.err" 2>/dev/null | head -c 600)"
    rm -rf "$work/rpm" && mkdir -p "$work/rpm"
    if bsdtar -xf "$rpm_file" -C "$work/rpm"; then
      pass "rpm: payload unpacked with bsdtar"
    else
      fail "rpm: payload cannot be unpacked (rpm2cpio and bsdtar both failed)"
    fi
  fi
  check_tree rpm "$work/rpm"
  check_only_app_binary rpm "$work/rpm"
  check_depends rpm .bundle.linux.rpm.depends "$(rpm -qp --requires "$rpm_file" 2>/dev/null | sed 's/ *$//')"
else
  fail "expected exactly one .rpm in $bundle_dir/rpm, found $rpm_file"
fi

echo "== .AppImage"
if appimage=$(one_file "$bundle_dir/appimage" '*.AppImage'); then
  echo "  $(basename "$appimage") ($(stat -c %s "$appimage") bytes)"
  chmod +x "$appimage"
  # The runtime unpacks itself without FUSE.
  (cd "$work" && "$appimage" --appimage-extract > /dev/null)
  root="$work/squashfs-root"
  [ -x "$root/AppRun" ] && pass "appimage: AppRun" || fail "appimage: AppRun missing"
  [ -x "$root/usr/bin/$bin" ] && pass "appimage: usr/bin/$bin" || fail "appimage: usr/bin/$bin missing"
  # The AppImage reuses the deb data tree, so it gets the same template; linuxdeploy also puts a
  # copy at the AppDir root. inkstudio:// itself is registered at runtime by deep_link.rs.
  check_desktop appimage "$root/$desktop_rel"
  top_desktop=$(find "$root" -maxdepth 1 -name '*.desktop' | head -n1)
  [ -n "$top_desktop" ] && pass "appimage: top-level $(basename "$top_desktop")" || fail "appimage: no top-level .desktop"
  [ -e "$root/$mime_rel" ] && echo "  note: appimage carries $mime_rel" || echo "  note: appimage has no $mime_rel (packages only)"
  if $expect_sig; then
    [ -s "$appimage.sig" ] && pass "appimage: updater signature $(basename "$appimage").sig" || fail "appimage: updater signature $appimage.sig missing"
  fi
else
  fail "expected exactly one .AppImage in $bundle_dir/appimage, found $appimage"
fi

if [ "$failures" -ne 0 ]; then
  echo "$failures check(s) failed"
  exit 1
fi
echo "All Linux bundle checks passed"
