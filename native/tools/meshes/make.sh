#!/bin/bash
# make.sh IN.hlsl OUT [-D..]: OUT.dxil, the program as it is used, and OUTp.dxil, which also writes its outputs down (for replay.exe).
# (asm.exe and replay.exe stand beside this: b.bat asm, b.bat replay.)
H="$(cd "$(dirname "$0")" && pwd)"; I=$1; O=$2; shift 2; DXC="${DXC:-/c/Program Files (x86)/Windows Kits/10/bin/10.0.26100.0/x64/dxc.exe}"
"$DXC" -nologo -T ms_6_6 -E main -HV 2021 -O3 -Qstrip_reflect "$@" "$I" -Fo "$O.dxil" -Fc "$O.ll" && python "$H/probe.py" "$O.ll" "${O}p.ll" && "$H/asm.exe" "${O}p.ll" "${O}p.dxil"
