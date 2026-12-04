#!/bin/sh

set -e -u

if [ "$#" -ne 2 ]; then
  echo "Usage: $0 <file> <version>" 1>&2
  exit 1
fi

file="$1"
version="$2"
version="${version#v}"

if ! printf '%s\n' "$version" | grep -qE '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$'; then
  echo "Invalid version: $version" 1>&2
  exit 1
fi

if [ ! -f "$file" ] || [ -L "$file" ]; then
  echo "Not a regular file: $file" 1>&2
  exit 1
fi

count=$(grep -cE "^version='[^']*'$" "$file" || true)
if [ "$count" -ne 1 ]; then
  echo "Expected one version='...' line in $file, found $count" 1>&2
  exit 1
fi

tmp=$(mktemp "${file}.XXXXXX")
trap 'rm -f "$tmp"' EXIT
sed -E "s/^version='[^']*'$/version='${version}'/" "$file" > "$tmp"
chmod "$(stat -c '%a' "$file" 2>/dev/null || stat -f '%Lp' "$file")" "$tmp"
mv "$tmp" "$file"
echo "Set version='$version' in $file"
