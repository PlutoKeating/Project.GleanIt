#!/usr/bin/env bash
# Final local gates for the integrated checkout. No cloud credentials or deployment.
set -euo pipefail
cd "$(dirname "$0")/../.."
python3 -B scripts/tests/release_producer_test.py -v
(cd website && npm ci && npm run build:pages && npm run test:pages)
cmp scripts/install.sh website/pages-build/client/install
export GLEANIT_INSTALLER="$PWD/website/pages-build/client/install"
(cd services/gleanit-api && npm ci && npm run build:worker)
bash scripts/tests/install_network.test.sh
