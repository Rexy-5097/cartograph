#!/usr/bin/env bash
# Writes SHA256SUMS for the release archives under a directory, and checks it
# the way a user will (#213).
#
#   bash .github/scripts/release-checksums.sh artefacts
#
# The release page serves every archive flat, under its bare name. So each
# line of SHA256SUMS must name the file bare too, or `sha256sum -c SHA256SUMS`
# beside a downloaded archive finds nothing to check. `download-artifact@v4`
# puts each archive in a directory of its own (`cartograph-<target>/`), and
# hashing from the top wrote `./cartograph-<target>/cartograph-<target>.tar.gz`
# on every line: the published checksums could not verify the published files.
# Each archive is therefore hashed from inside its own directory, which gives a
# bare name whatever layout the download step produced.
#
# Run by the release workflow's publish job, and by CI over a simulated layout
# (release-checksums.test.js), so the two cannot drift.

set -euo pipefail

dir=${1:?usage: release-checksums.sh <artefacts-dir>}
cd "$dir"

# Every archive, wherever the download put it, in a fixed order.
mapfile -d '' archives < <(find . -type f \( -name '*.tar.gz' -o -name '*.zip' \) -print0 | LC_ALL=C sort -z)
if [ "${#archives[@]}" -eq 0 ]; then
  echo "release-checksums: no .tar.gz or .zip archives under $dir" >&2
  exit 1
fi

# The release page is flat, so two archives with one name would be one asset
# with two checksums. Refuse rather than publish a list that cannot be right.
duplicates=$(for a in "${archives[@]}"; do basename -- "$a"; done | LC_ALL=C sort | uniq -d)
if [ -n "$duplicates" ]; then
  echo "release-checksums: more than one archive named: $duplicates" >&2
  exit 1
fi

sums=$(for a in "${archives[@]}"; do
  ( cd "$(dirname -- "$a")" && sha256sum -- "$(basename -- "$a")" )
done | LC_ALL=C sort -k 2)
printf '%s\n' "$sums" > SHA256SUMS

# Check it as a user will: every asset and SHA256SUMS side by side in an empty
# directory, as downloaded from the release page. A list that fails here is
# never attached.
check=$(mktemp -d)
trap 'rm -rf "$check"' EXIT
for a in "${archives[@]}"; do
  cp -- "$a" "$check/"
done
cp SHA256SUMS "$check/"
( cd "$check" && sha256sum -c --strict SHA256SUMS )
