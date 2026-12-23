#!/usr/bin/env bash
# merge-pdf.sh — merge/repair PDFs via native qpdf (Termux)
# Near-zero RAM, no browser needed.
set -euo pipefail

if [ "$#" -lt 3 ]; then
  echo "Usage: $0 <in1.pdf> <in2.pdf> ... <out.pdf>"
  exit 1
fi

OUT="${@: -1}"
INS=("${@:1:$#-1}")

qpdf --empty --pages "${INS[@]}" -- "$OUT"

echo "Done: $OUT"
