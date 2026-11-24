#!/usr/bin/env bash
# Minimal end-to-end smoke test against a locally running server.
set -euo pipefail
BASE=${BASE:-http://127.0.0.1:8000}
EMAIL="smoke-$(date +%s)@example.test"
PASSWORD="Password123!"

echo "health:"; curl -fsS "$BASE/health"; echo
echo "ready:";  curl -fsS "$BASE/ready"; echo

register=$(curl -fsS -X POST "$BASE/v1/auth/register" \
  -H 'Content-Type: application/json' \
  -d "{\"email\":\"$EMAIL\",\"password\":\"$PASSWORD\",\"name\":\"Smoke\"}")
token=$(echo "$register" | python3 -c 'import json,sys; print(json.load(sys.stdin)["access_token"])')
echo "register: ok"

login=$(curl -fsS -X POST "$BASE/v1/auth/login" \
  -H 'Content-Type: application/json' \
  -d "{\"email\":\"$EMAIL\",\"password\":\"$PASSWORD\"}")
echo "login: ok"

echo "me:"; curl -fsS "$BASE/v1/auth/me" -H "Authorization: Bearer $token"; echo
echo "workspaces:"; curl -fsS "$BASE/v1/workspaces" -H "Authorization: Bearer $token"; echo
echo "plans:"; curl -fsS "$BASE/v1/plans"; echo
echo "page:"; curl -fsS "$BASE/v1/page?path=/posts" -H "Authorization: Bearer $token"; echo
