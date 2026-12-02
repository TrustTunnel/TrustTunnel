#!/bin/sh

set -eu

root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
file="$root/install.sh"

check_version() {
  expected="$1"
  actual=$(sed -nE "s/^version='([^']*)'$/\1/p" "$file")
  if [ "$actual" != "$expected" ]; then
    echo "Expected '$expected', got '$actual'" 1>&2
    exit 1
  fi
}

printf "version='1.3.1'\n" > "$file"
scripts/prepare_install_script.sh "$file" 1.4.0
check_version 1.4.0

printf "version=''\n" > "$file"
scripts/prepare_install_script.sh "$file" 1.4.0-beta.1
check_version 1.4.0-beta.1

printf "channel='release'\n" > "$file"
if scripts/prepare_install_script.sh "$file" 1.4.0; then
  echo "Expected failure for missing version line" 1>&2
  exit 1
fi

printf "version='1.0.0'\nversion='1.0.0'\n" > "$file"
if scripts/prepare_install_script.sh "$file" 1.4.0; then
  echo "Expected failure for duplicate version lines" 1>&2
  exit 1
fi

printf "version='1.0.0'\n" > "$file"
if scripts/prepare_install_script.sh "$file" ''; then
  echo "Expected failure for empty version" 1>&2
  exit 1
fi

printf "version='1.0.0'\n" > "$file"
if scripts/prepare_install_script.sh "$file" 'not-a-version'; then
  echo "Expected failure for invalid version" 1>&2
  exit 1
fi

echo "All install script preparation tests passed"
