# AlphaLAB

**Your WorldQuant BRAIN workspace — fast, beautiful, and everywhere you are.**

AlphaLAB brings your entire BRAIN research into one native app: dashboard, alphas, labs, simulations, data catalog, portfolio and AI — on Windows, macOS, Linux **and Android**. No browser tabs, no clutter. Just open it and research.

[![CI](https://github.com/shinmenxd/AlphaLAB/actions/workflows/ci.yml/badge.svg)](https://github.com/shinmenxd/AlphaLAB/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/shinmenxd/AlphaLAB)](https://github.com/shinmenxd/AlphaLAB/releases)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

## Download

Grab the latest build from [GitHub Releases](https://github.com/shinmenxd/AlphaLAB/releases):

| Platform | Package |
| --- | --- |
| Windows (x64) | `AlphaLAB-windows-x64.exe` |
| macOS (Apple Silicon / Intel) | `AlphaLAB-macos-arm64.dmg` / `AlphaLAB-macos-x64.dmg` |
| Linux (amd64) | `AlphaLAB-linux-amd64.deb` |
| Android (arm64) | `AlphaLAB-android-arm64.apk` |

The app keeps itself up to date — new versions download, verify and install on restart, without interrupting your running simulations.

## Why AlphaLAB

- **Blazing fast, feather-light** — starts in a blink and sips memory, so your machine stays free for research.
- **Everywhere** — a real native app on desktop, plus a full Android app. Your workspace travels with you.
- **Beautiful by default** — light and dark themes, a floating dock you can drag anywhere, and a layout designed to stay out of your way.
- **Private by design** — your data, sign-in and API keys stay on your device, encrypted at rest. Nothing is sent anywhere except BRAIN itself and the AI provider you choose.

## Features

- **Genius Dashboard** — tier progression, quota, quarter submissions, activity charts and the Pyramid Multiplier Map at a glance.
- **Alphas & Portfolio** — submitted and unsubmitted alphas with pass highlights, a Category → Dataset → Field tree filter, and combined portfolio Sharpe, drawdown and correlation analysis.
- **Research Labs** — Search, Template, Evolution, Power Pool, Remix and Super labs, plus samplers, Correlation Breaker and Paste Alphas. Generate ideas, queue them, and let them run.
- **Simulation Engine** — single and multi-simulations with smart batching and quota-aware scheduling, live task states, and results with checks and correlations saved automatically.
- **Matrix** — see your simulation capacity and queue working in real time.
- **Data Explorer** — the full BRAIN catalog synced to your device, searchable and filterable even offline.
- **AI Chatbox** — draft and refine expressions with Gemini, Groq, OpenRouter, OpenAI, Together, DeepSeek, a local Ollama, or your own endpoint — with per-model budgets tracked for you. Attach images or PDFs, and send ideas straight to the labs.
- **Goals & Sandbox** — set research targets and experiment freely without touching your real submissions.
- **Vault** — your best alphas, auto-tagged and organised.

## Screenshots

![Dashboard](docs/screenshots/dashboard.png)

![Dashboard Light](docs/screenshots/dashboard-light.png)

![Stored Alphas](docs/screenshots/stored-alphas.png)

![Portfolio Analysis](docs/screenshots/portfolio.png)

![Data Explorer](docs/screenshots/data-explorer.png)

![Alpha Chatbox](docs/screenshots/alpha-chatbox.png)

![Research Labs](docs/screenshots/research-labs.png)

## Build from Source

Requires Rust stable (1.85+). Node.js is only needed if you modify the frontend.

```bash
cargo run --release -p alphalabs-desktop   # native desktop app
cargo test -p alphalabs-core -p alphalabs-server
```

## License

[MIT](LICENSE) · Release history in [CHANGELOG.md](CHANGELOG.md)
