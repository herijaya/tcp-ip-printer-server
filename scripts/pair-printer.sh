#!/usr/bin/env bash
set -euo pipefail

MAC=${1:-}
if [[ ! $MAC =~ ^([0-9A-Fa-f]{2}:){5}[0-9A-Fa-f]{2}$ ]]; then
  echo "Penggunaan: $0 AA:BB:CC:DD:EE:FF" >&2
  exit 1
fi

echo "Pastikan printer menyala. PIN umum printer thermal adalah 0000 atau 1234."
bluetoothctl --agent KeyboardOnly <<EOF
power on
scan on
pair $MAC
trust $MAC
scan off
info $MAC
quit
EOF

