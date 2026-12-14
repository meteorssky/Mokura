#!/usr/bin/env sh
# 從 .env 取出 TEST_DATABASE_URL 後執行指令。其他變數（含正式資料庫）不帶入。
#   sh scripts/with-test-db.sh cargo test --workspace
set -eu
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
if [ -z "${TEST_DATABASE_URL:-}" ]; then
    TEST_DATABASE_URL=$(sed -n 's/^TEST_DATABASE_URL=//p' "$root/.env" | tr -d '\r"')
fi
export TEST_DATABASE_URL
exec "$@"
