#!/usr/bin/env sh
set -eu

if [ ! -f .env ] && [ -f .env.example ]; then
  echo "Tip: copy .env.example to .env and set DISCORD_TOKEN (or use res/auth/auth.json)."
fi

if [ -x ./target/release/risk-bot ]; then
  exec ./target/release/risk-bot "$@"
else
  exec cargo run --release --locked -p risk-bot -- "$@"
fi
