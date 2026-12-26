# AlphaLAB

A local WorldQuant BRAIN client built with Rust (Axum + SQLite) and React.

## Download

Prebuilt packages for every platform are published under [Releases](https://github.com/shinmenxd/AlphaLAB/releases):

- Windows: download `AlphaLAB-windows-x64.exe` (or `.zip`), double-click to launch, and it opens in your browser automatically.
- macOS: download `AlphaLAB-macos-arm64.dmg` (Apple Silicon) or `AlphaLAB-macos-x64.dmg` (Intel), open it, and drag AlphaLAB into Applications.
- Linux: download `AlphaLAB-linux-amd64.deb` (`sudo apt install ./AlphaLAB-linux-amd64.deb`) or `AlphaLAB-linux-amd64.tar.gz`.
- Android: download `AlphaLAB-android-arm64.apk` to run AlphaLAB locally on arm64 Android devices.
## What it does

- Keeps your BRAIN session cookies and synced data (alphas, datasets, fields, operators, pyramids, daily PnL) in local SQLite so filtering and chart updates don't hit BRAIN on every page switch.
- Tracks daily simulation quota, 5-year after-cost submission PnL, Genius/Consultant metrics, tie-breakers, competitions, and research goals on the dashboard.
- Highlights passing alphas in the table (blue for Regular, green for Power Pool) with filters for submittable tier and a Category -> Dataset -> Field tree filter across Stored Alphas and Portfolio.
- Combines selected alphas in Portfolio for after-cost Sharpe, PnL curves, and correlation checks.
- Includes Alpha Chatbox for generating and tweaking FastExpr ideas with Gemini models or a local fallback, with support for attaching images or research PDFs and sending templates straight to Template Lab.
- Bundles the research labs and tools (Search Lab, Template Lab, Evolution Lab, Power Pool Lab, Remix Lab, Super Lab, Settings Sampler, Correlation Breaker, Fields Sampler, Paste Alphas) along with a local task queue.

## Screenshots

Dashboard & 5-year after-cost PnL

![Dashboard](docs/screenshots/dashboard.png)

Stored & Submittable Alphas

![Stored Alphas](docs/screenshots/stored-alphas.png)

![Submittable Alphas](docs/screenshots/submittable-alphas.png)

Portfolio

![Portfolio Analysis](docs/screenshots/portfolio.png)

Data Explorer

![Data Explorer](docs/screenshots/data-explorer.png)

Alpha Chatbox

![Alpha Chatbox](docs/screenshots/alpha-chatbox.png)

Research Labs & Tasks Queue

![Research Labs](docs/screenshots/research-labs.png)

![Tasks Queue](docs/screenshots/tasks.png)

## Layout

```text
crates/
  alphalabs-core/     FastExpr checks, tier rules, shared types
  alphalabs-server/   Axum server, BRAIN client, SQLite cache, Gemini proxy
frontend/             React + TypeScript + Vite source
web/                  Built frontend served by Axum
docs/screenshots/     Screenshots
```

## Setup

Run the server:

```bash
cargo run --release -p alphalabs-server
```

Then go to `http://127.0.0.1:8080`.

If you edit anything in `frontend/`:

```bash
cd frontend
npm install
npx tsc --noEmit && npm run build
```

Local state (BRAIN cookies, SQLite DB, API keys, chat threads, saved templates, task queue) is kept in `%LOCALAPPDATA%\AlphaLAB`.
