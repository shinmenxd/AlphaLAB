# AlphaLAB

A local desktop and mobile client for WorldQuant BRAIN, written in Rust (`Axum`, `SQLite`, `Tauri`) with a `React` + `TypeScript` interface.

On Windows, macOS, and Linux, AlphaLAB runs inside a native desktop window with an embedded backend on `127.0.0.1` — no terminal window or external browser required. On Android, the APK bundles the Rust backend directly with an in-app `WebView` and stores your catalog, alphas, session cookies, and chat history on-device.

[![CI](https://github.com/shinmenxd/AlphaLAB/actions/workflows/ci.yml/badge.svg)](https://github.com/shinmenxd/AlphaLAB/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/shinmenxd/AlphaLAB)](https://github.com/shinmenxd/AlphaLAB/releases)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

## Download

One native package per platform is published under [GitHub Releases](https://github.com/shinmenxd/AlphaLAB/releases):

| Platform | Package | Notes |
| --- | --- | --- |
| Windows (x64) | `AlphaLAB-windows-x64-setup.exe` | Windows installer; adds Start Menu shortcut & self-updater |
| macOS (Apple Silicon & Intel) | `AlphaLAB-macos-universal.dmg` | Universal binary; drag `AlphaLAB.app` into `/Applications` |
| Linux (amd64) | `AlphaLAB-linux-amd64.deb` | `sudo apt install ./AlphaLAB-linux-amd64.deb` |
| Android (arm64-v8a) | `AlphaLAB-android-arm64.apk` | Runs the native backend inside an on-device Android WebView |

Desktop builds check for new GitHub releases, verify `SHA256SUMS.txt`, and apply updates on restart.

## Capabilities

- **Desktop & Mobile App Shell**: Frameless window controls on Windows/Linux (native frame on macOS), Light and Dark themes, and a centered left floating dock that drags to resize or collapse.
- **SQLite Sync & Cache**: Persists BRAIN session cookies, markets, datasets, fields, operators, pyramids, competitions, alphas, and PnL history in local SQLite for fast filtering and offline inspection.
- **Dashboard & Genius Metrics**: Displays account level (`Gold`, `Expert`, `Master`, `Grandmaster`), live quarter submissions, daily quota, Genius tie-breakers, activity charts, and the quarterly Pyramid Multiplier Map.
- **Alphas & Portfolio**: Separates `Submitted` and `Unsubmitted` alphas with `Regular` and `Power Pool` highlights, tier filters, and a `Category -> Dataset -> Field` tree filter. Computes combined portfolio after-cost Sharpe, drawdown, and pairwise correlation checks.
- **Data Explorer**: Browse and filter synced BRAIN data fields and datasets across regions, delays, universes, and availability tags.
- **Research Labs & Simulation Engine**: Search, Template, Evolution, Power Pool, Remix, and Super labs, plus Settings Sampler, Correlation Breaker, Fields Sampler, and Paste Alphas backed by a local queue and live Simulation Matrix.
- **Alpha Chatbox**: Draft and refine FastExpr formulas using Gemini, Groq, OpenRouter, OpenAI, Together, DeepSeek, local Ollama, or the built-in FastExpr fallback, with local chat thread storage, image/PDF attachments, and per-model quota tracking.

## Screenshots

### Dashboard
![Genius Dashboard](docs/screenshots/dashboard.png)

![Dashboard Light Mode](docs/screenshots/dashboard-light.png)

### Alpha Chatbox
![Alpha Chatbox](docs/screenshots/alpha-chatbox.png)

### Stored & Submittable Alphas
![Stored Alphas](docs/screenshots/stored-alphas.png)

![Submittable Alphas](docs/screenshots/submittable-alphas.png)

### Portfolio Analysis
![Portfolio Analysis](docs/screenshots/portfolio.png)

### Data Explorer
![Data Explorer](docs/screenshots/data-explorer.png)

### Research Labs & Task Queue
![Research Labs](docs/screenshots/research-labs.png)

![Task Queue](docs/screenshots/tasks.png)

## Build from Source

Requires Rust stable (`1.85+`). Node.js is only needed when modifying `frontend/`.

```bash
cargo run --release -p alphalabs-desktop   # native desktop app
cargo test -p alphalabs-core -p alphalabs-server
```

## License

[MIT](LICENSE) · Release history in [CHANGELOG.md](CHANGELOG.md)
