# Starts heydan.rs using the release binary (falls back to cargo run --release)
$ErrorActionPreference = "Stop"

$bin = ".\target\release\risk-bot.exe"
if (Test-Path $bin) {
    & $bin @args
} else {
    cargo run --release --locked -p risk-bot -- @args
}
