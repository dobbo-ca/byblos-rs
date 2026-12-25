#!/bin/sh
# Temporary arm64 A/B of the perf branches. Never merged.
set -eu
root=$(pwd)
w=$(mktemp -d)
for v in main inline-at sauvola quantize jbig2; do
  ref=origin/perf-1101-$v-ae0a
  [ "$v" = main ] && ref=origin/main
  git worktree add --detach "$w/$v" "$ref" >/dev/null
  cp tmp-bench/prof.rs tmp-bench/mkpdf.rs "$w/$v/examples/"
  (cd "$w/$v" && CARGO_TARGET_DIR="$w/target-$v" cargo +1.101.0 build --locked --release --example prof --example bench --example mkpdf)
done
mkdir -p "$w/big" "$w/img" "$w/jb"
(cd "$w/big" && printf 'module gen\n\ngo 1.22\n' > "$w/go.mod" && cp "$root/tmp-bench/gen/main.go" "$w/" && (cd "$w" && go build -o genscan .) && "$w/genscan")
"$w/target-main/release/examples/mkpdf" "$w"/big/*.png
for f in tests/data/img2pdf/*.png tests/data/img2pdf/*.jpg tests/data/img2pdf/*.jp2; do cp "$f" "$w/img/fx-img2pdf-${f##*/}"; done
for f in tests/data/jbig2/*.jb2; do cp "$f" "$w/jb/fx-jbig2-${f##*/}"; done
b=$w/big
for r in 1 2 3; do
  for v in main inline-at sauvola quantize jbig2; do
    p=$w/target-$v/release/examples/prof
    case $v in main|inline-at|sauvola) "$p" sauvola 7 $b/gen-scan-gray.png $b/gen-scan-rgb.png $b/gen-scan-rgb.jpg | sed "s/^/R $v /" ;; esac
    case $v in main|inline-at) "$p" downsample 7 $b/gen-scan-gray.png $b/gen-scan-rgb.png $b/gen-scan-rgb.jpg | sed "s/^/R $v /" ;; esac
    case $v in main|quantize) "$p" quantize 3 $b/gen-scan-gray.png $b/gen-scan-rgb.png $b/gen-scan-rgb.jpg | sed "s/^/R $v /" ;; esac
    case $v in main|jbig2) "$p" jbig2-decode 9 $b/gen-scan-rgb.png.jb2 "$w/jb/fx-jbig2-text.jb2" "$w/jb/fx-jbig2-noise.jb2" | sed "s/^/R $v /" ;; esac
    e=$w/target-$v/release/examples/bench
    "$e" -threads 1 "$w/img" 2>/dev/null | grep -E '^(sauvola|downsample|quantize) ' | sed "s/^/B $v /"
    "$e" -threads 1 "$w/jb" 2>/dev/null | grep -E '^jbig2-decode ' | sed "s/^/B $v /"
  done
done > "$w/out.txt"
echo "### best of the runs: kind branch class input value (R: ms; B: ns per iteration)"
awk '{ if ($1 == "R") { k = $1 " " $2 " " $3 " " $4; v = $5 } else { k = $1 " " $2 " " $3 " -"; v = $4 }
       if (!(k in m) || v + 0 < m[k] + 0) m[k] = v } END { for (k in m) print k, m[k] }' "$w/out.txt" | sort -k3,3 -k4,4 -k2,2
