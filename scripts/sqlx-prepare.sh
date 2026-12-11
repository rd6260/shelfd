#!/bin/sh
# Regenerate .sqlx/ (offline query metadata) after changing a migration or a
# query!() macro. Normal builds need neither this script nor a database.
# Requires: cargo install sqlx-cli --no-default-features --features sqlite
set -eu
cd "$(dirname "$0")/.."
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
export DATABASE_URL="sqlite:$tmp/prepare.db"
sqlx database create
sqlx migrate run
cargo sqlx prepare -- --all-targets
