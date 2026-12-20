#!/bin/bash
# Piper ile tüm klipleri üretir (GPU). Konuşmacılar: eğitim 0-799, test 800-903 (ayrık).
export PIPER_MODEL=${WW_DIR:-$HOME/ww}/libritts_r.pt PYTHONUTF8=1
PY=${PY:-${WW_DIR:-$HOME/ww}/venv/Scripts/python.exe}
D=${1:-data}
G="$PY gen_piper.py"
$G $D/pw/train_pos $D/ph/train_pos.json 6000 0-799 1
$G $D/pw/train_neg $D/ph/train_neg.json 9000 0-799 2
$G $D/pw/train_cont $D/ph/train_cont.json 3000 0-799 3
$G $D/pw/test_pos $D/ph/test_pos.json 600 800-903 4
$G $D/pw/test_neg $D/ph/test_neg.json 2000 800-903 5
$G $D/pw/test_cont $D/ph/test_cont.json 400 800-903 6
echo GENDONE
