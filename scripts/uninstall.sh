#!/usr/bin/env bash
set -euo pipefail

if [[ ${EUID} -ne 0 ]]; then
  echo "Jalankan dengan sudo: sudo scripts/uninstall.sh" >&2
  exit 1
fi

systemctl disable --now maxsi-bluetooth-print-server.service 2>/dev/null || true
rm -f /etc/systemd/system/maxsi-bluetooth-print-server.service
rm -f /usr/local/bin/maxsi-bluetooth-print-server
rm -rf /etc/maxsi-bluetooth-print-server
rm -rf /var/lib/maxsi-bluetooth-print-server
systemctl daemon-reload

echo "MAXsi Print Server telah dihapus, termasuk konfigurasi, password, dan spool."
echo "Instalasi berikutnya akan dimulai tanpa password."
