#!/bin/bash
# SPDX-License-Identifier: AGPL-3.0-only
# Install as a root-owned certbot deploy hook on the official bootstrap server.
set -euo pipefail

lineage=/etc/letsencrypt/live/gleanit-qad.plutokeating.beer
if [ "${RENEWED_LINEAGE:-}" != "$lineage" ]; then
    exit 0
fi

# Validate the public certificate/private key pair before publishing either file.
cert_key=$(openssl x509 -in "$lineage/fullchain.pem" -pubkey -noout | openssl pkey -pubin -outform DER | sha256sum)
private_key=$(openssl pkey -in "$lineage/privkey.pem" -pubout -outform DER | sha256sum)
if [ "$cert_key" != "$private_key" ]; then
    printf '%s\n' 'bootstrap certificate/key mismatch' >&2
    exit 1
fi

install -d -m 0750 -o root -g 65532 /etc/gleanit-bootstrap/tls
install -m 0644 -o root -g 65532 "$lineage/fullchain.pem" /etc/gleanit-bootstrap/tls/fullchain.pem.next
install -m 0640 -o root -g 65532 "$lineage/privkey.pem" /etc/gleanit-bootstrap/tls/privkey.pem.next
mv /etc/gleanit-bootstrap/tls/fullchain.pem.next /etc/gleanit-bootstrap/tls/fullchain.pem
mv /etc/gleanit-bootstrap/tls/privkey.pem.next /etc/gleanit-bootstrap/tls/privkey.pem
docker compose --env-file /opt/gleanit-bootstrap/image.env -f /opt/gleanit-bootstrap/compose.yaml restart bootstrap
