#!/bin/sh
# Compares examples/text with `pdftotext` (run as a black box; CI only, Dockerfile stage
# text-parity) on every PDF of a directory, page by page:
#   - the same number of pages;
#   - the same set of tokens: lowercased runs of letters and digits of 3 or more, with the
#     ligatures U+FB00-FB06 expanded on both sides;
#   - the same answer to "does the page hold 100 or more characters that are not white space?".
# tests/text/skips.txt names the files not compared.
# usage: compare.sh <text binary> <directory of PDFs>
set -eu
bin=$1
dir=$2
skips=$(dirname "$0")/skips.txt
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# One line per page: its number, then the long-page verdict and the sorted tokens.
summary() {
    perl -CSD -0777 -e '
        my %lig = ("\x{fb00}" => "ff", "\x{fb01}" => "fi", "\x{fb02}" => "fl",
            "\x{fb03}" => "ffi", "\x{fb04}" => "ffl", "\x{fb05}" => "st", "\x{fb06}" => "st");
        my @pages = split /\f/, scalar(<>), -1;
        pop @pages;
        my $n = 0;
        for my $page (@pages) {
            $page =~ s/([\x{fb00}-\x{fb06}])/$lig{$1}/g;
            my $chars = () = $page =~ /\S/g;
            my %seen = map { lc($_) => 1 } $page =~ /[\p{L}\p{Nd}]{3,}/g;
            printf "%d %s %s\n", ++$n, $chars >= 100 ? "long" : "short", join(" ", sort keys %seen);
        }
    ' "$1"
}

compared=0
failed=0
for pdf in "$dir"/*.pdf; do
    name=$(basename "$pdf")
    if grep -q "^$name " "$skips"; then
        echo "skip $name"
        continue
    fi
    compared=$((compared + 1))
    pdftotext -enc UTF-8 "$pdf" "$tmp/want.txt"
    "$bin" "$pdf" >"$tmp/got.txt"
    summary "$tmp/want.txt" >"$tmp/want"
    summary "$tmp/got.txt" >"$tmp/got"
    if ! diff -u --label "pdftotext $name" --label "byblos $name" "$tmp/want" "$tmp/got"; then
        failed=$((failed + 1))
    fi
done
echo "compared $compared, differing $failed"
[ "$compared" -gt 0 ] && [ "$failed" -eq 0 ]
