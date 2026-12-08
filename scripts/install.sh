#!/usr/bin/env bash
set -euo pipefail

if [[ ${EUID} -ne 0 ]]; then
  echo "Jalankan dengan sudo: sudo scripts/install.sh" >&2
  exit 1
fi

ROOT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
BINARY="$ROOT_DIR/target/release/maxsi-bluetooth-print-server"

if [[ ! -x "$BINARY" ]]; then
  echo "Binary release belum ada. Jalankan: cargo build --release" >&2
  exit 1
fi

if ! id maxsi-print >/dev/null 2>&1; then
  useradd --system --home-dir /var/lib/maxsi-bluetooth-print-server \
    --shell /usr/sbin/nologin maxsi-print
fi

install -Dm755 "$BINARY" /usr/local/bin/maxsi-bluetooth-print-server
install -d -o maxsi-print -g maxsi-print /var/lib/maxsi-bluetooth-print-server/spool/failed
install -d -o maxsi-print -g maxsi-print /etc/maxsi-bluetooth-print-server
if [[ ! -f /etc/maxsi-bluetooth-print-server/config.toml ]]; then
  install -m640 -o maxsi-print -g maxsi-print "$ROOT_DIR/config.example.toml" \
    /etc/maxsi-bluetooth-print-server/config.toml
fi
install -Dm644 "$ROOT_DIR/systemd/maxsi-bluetooth-print-server.service" \
  /etc/systemd/system/maxsi-bluetooth-print-server.service

systemctl daemon-reload
systemctl enable --now maxsi-bluetooth-print-server.service
echo "Terpasang. Dashboard: http://IP-PC:8080/  RAW TCP: IP-PC:9100"

