#!/usr/bin/env bash
# Install the neural subtitle reader that ocr.py uses beside Tesseract, for this user, on the
# coordinator. Without it ocr.py falls back to Tesseract alone.
#   scripts/install-ocr.sh          into ~/.local/share/xdis-ocr (or $XDIS_OCR_HOME)
set -euo pipefail
home=${XDIS_OCR_HOME:-$HOME/.local/share/xdis-ocr}
models=https://www.modelscope.cn/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv5/rec
mkdir -p "$home"
model() { # NAME FILE SHA256
  if ! echo "$3  $home/$1" | sha256sum --check --status 2>/dev/null; then
    curl -fL --retry 3 -o "$home/$1.part" "$models/$2"
    echo "$3  $home/$1.part" | sha256sum --check --quiet
    mv "$home/$1.part" "$home/$1"
  fi
}
model en.onnx en_PP-OCRv5_rec_mobile.onnx c3461add59bb4323ecba96a492ab75e06dda42467c9e3d0c18db5d1d21924be8
model latin.onnx latin_PP-OCRv5_rec_mobile.onnx b20bd37c168a570f583afbc8cd7925603890efbcdc000a59e22c269d160b5f5a
model arabic.onnx arabic_PP-OCRv5_rec_mobile.onnx c1192e632d0baa9146ae5b756a0e635e3dc63c1733737ebfd1629e87144e9295
# The runtime bundle's OCR Python is 3.12, and brings NumPy, OpenCV and Pillow itself.
uv pip install --quiet --python-version 3.12 --target "$home/site-packages" --no-deps onnxruntime==1.32.0
echo "installed in $home"
