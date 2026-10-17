#!/bin/sh
# Encerra, recompila e reabre o Wisper (debug).
taskkill //IM wisper.exe //F >/dev/null 2>&1
sleep 1
cd /d/Projetos/Wisper/app || exit 1
cargo build 2>&1 | grep -E "^(warning|error)" -A8 | head -60
(./target/debug/wisper.exe > /d/Projetos/Wisper/screens/run.log 2>&1 &)
sleep 5
