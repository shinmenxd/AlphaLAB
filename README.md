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

## Meet the AI Chatbox

Your research partner, built right in. Describe an idea in plain words and the AI Chatbox drafts the FastExpr for you — then refine it together, ask why it works, or ask for variations. Attach a screenshot or a research PDF and it reads them with you. When an expression looks good, send it straight to the labs and simulate it, without ever leaving the app.

Bring the AI you like: **Gemini, Groq, OpenRouter, OpenAI, Together, DeepSeek**, a free local **Ollama**, or any OpenAI-compatible endpoint. AlphaLAB tracks each model's request budget for you, so you never burn through a limit by surprise — and your keys stay encrypted on your device.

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

### Genius Dashboard
Your tier, quota, quarter progress, activity and Pyramid Multiplier Map — your whole BRAIN standing in one glance.

![Genius Dashboard](docs/screenshots/dashboard.png)

### AI Chatbox
Chat your way to better alphas: draft expressions, attach images or PDFs, and send ideas straight to simulation.

![AI Chatbox](docs/screenshots/alpha-chatbox.png)

### Stored Alphas
Every alpha you have simulated, organised and filterable — with pass highlights so the winners stand out.

![Stored Alphas](docs/screenshots/stored-alphas.png)

### Submittable Alphas
Alphas that clear the bar, ready to submit — Regular and Power Pool, separated for you.

![Submittable Alphas](docs/screenshots/submittable-alphas.png)

### Portfolio Analysis
See how your submitted alphas perform together — combined Sharpe, drawdown and correlations.

![Portfolio Analysis](docs/screenshots/portfolio.png)

### Data Explorer
The entire BRAIN data catalog on your device. Search, filter and explore fields — even offline.

![Data Explorer](docs/screenshots/data-explorer.png)

### Research Labs
Six labs that generate fresh alpha ideas for you — Search, Template, Evolution, Power Pool, Remix and Super.

![Research Labs](docs/screenshots/research-labs.png)

### Task Queue
Queue simulations and watch them run — live states, smart batching, results saved automatically.

![Task Queue](docs/screenshots/tasks.png)

## Build from Source

Requires Rust stable (1.85+). Node.js is only needed if you modify the frontend.

```bash
cargo run --release -p alphalabs-desktop   # native desktop app
cargo test -p alphalabs-core -p alphalabs-server
```

## License

[MIT](LICENSE) · Release history in [CHANGELOG.md](CHANGELOG.md)
