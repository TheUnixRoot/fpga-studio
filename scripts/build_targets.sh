#!/usr/bin/env bash
# Compila los binarios de distribución en dist/.
# El .exe de Windows es opcional: si falta el target o el enlazador, se avisa y se continúa.
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p dist

echo "==> Linux ($(uname -m))"
cargo build --release --locked --bin fpga-studio
cp target/release/fpga-studio dist/

win=x86_64-pc-windows-gnu
if command -v x86_64-w64-mingw32-gcc >/dev/null 2>&1 &&
   { ! command -v rustup >/dev/null 2>&1 || rustup target list --installed | grep -qx "$win"; }; then
  echo "==> Windows ($win)"
  if cargo build --release --locked --bin fpga-studio --target "$win"; then
    cp "target/$win/release/fpga-studio.exe" dist/
  else
    echo "aviso: la compilación cruzada a Windows ha fallado; se omite el .exe" >&2
  fi
else
  echo "aviso: falta el target $win o mingw-w64; se omite el .exe" >&2
  echo "       rustup target add $win && sudo apt install mingw-w64" >&2
fi

ls -lh dist
