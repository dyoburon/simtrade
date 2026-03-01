#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

echo "Starting test dependencies..."
docker compose -f docker-compose.test.yml up -d --wait 2>/dev/null || \
  docker-compose -f docker-compose.test.yml up -d 2>/dev/null

# Wait for Postgres to be ready
echo "Waiting for Postgres..."
for i in $(seq 1 30); do
  if pg_isready -h localhost -p 5433 -U test -q 2>/dev/null; then
    break
  fi
  sleep 1
done

echo "Running integration tests..."
export DATABASE_URL="postgres://test:test@localhost:5433/trading_engine_test"
export FIRESTORE_EMULATOR_HOST="localhost:8181"
export FIREBASE_PROJECT_ID="test-project"
export EODHD_API_KEY="fake-key"
export ADMIN_EMAIL="admin@test.com"
export RUST_LOG="error"

cargo test --test integration -- "$@"
status=$?

echo "Stopping test dependencies..."
docker compose -f docker-compose.test.yml down -v 2>/dev/null || \
  docker-compose -f docker-compose.test.yml down -v 2>/dev/null

exit $status
