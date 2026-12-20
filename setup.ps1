# One-shot local setup for heydan.rs on Windows
$ErrorActionPreference = "Stop"

if (-not (Test-Path ".env")) {
    Copy-Item ".env.example" ".env"
    Write-Host "Created .env from .env.example — edit DISCORD_TOKEN before starting."
}

cargo build --release --locked -p risk-bot
& ".\target\release\risk-bot.exe" --init
Write-Host ""
Write-Host "Setup complete! Edit .env (or res\auth\auth.json) and run .\run.ps1"
