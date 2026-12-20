#!/bin/bash
export PIPER_MODEL=${WW_DIR:-$HOME/ww}/libritts_r.pt PYTHONUTF8=1
PY=${WW_DIR:-$HOME/ww}/venv/Scripts/python.exe
D=data
$PY gen_piper.py $D/pw/test_pos $D/ph/test_pos.json 600 800-903 4
$PY gen_piper.py $D/pw/test_neg $D/ph/test_neg.json 2000 800-903 5
$PY gen_piper.py $D/pw/test_cont $D/ph/test_cont.json 300 800-903 6
echo GENDONE
