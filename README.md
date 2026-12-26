# AlphaLAB

A local desktop and mobile client for WorldQuant BRAIN, written in Rust (Axum + SQLite) with a React/TypeScript frontend.

The server embeds the compiled web UI directly into a single standalone binary. Launching the app starts a local HTTP/WebSocket backend on `127.0.0.1:8080` and opens your default browser (or the bundled WebView on Android), while caching synced BRAIN data and session state locally.

## Installation

Prebuilt binaries and installers are published under [GitHub Releases](https://github.com/shinmenxd/AlphaLAB/releases).

| Platform | Package | Notes |
| --- | --- | --- |
| Windows (x64) | `AlphaLAB-windows-x64.exe` / `.zip` | Standalone executable; double-click to launch |
| macOS (Apple Silicon) | `AlphaLAB-macos-arm64.dmg` | Drag `AlphaLAB.app` into `/Applications` |
| macOS (Intel x64) | `AlphaLAB-macos-x64.dmg` | Drag `AlphaLAB.app` into `/Applications` |
| Linux (amd64) | `AlphaLAB-linux-amd64.deb` / `.tar.gz` | `sudo apt install ./AlphaLAB-linux-amd64.deb` |
| Android (arm64-v8a) | `AlphaLAB-android-arm64.apk` | Runs the native binary inside an Android WebView |

On desktop, launching a second instance while port `8080` is already bound opens the existing session in your browser rather than starting a duplicate server.

## Capabilities

- **Local Sync & Storage**: Persists BRAIN session cookies, datasets, data fields, operators, pyramids, alphas, and PnL history in SQLite so filtering, sorting, and chart inspection stay responsive without re-querying BRAIN on every navigation.
- **Account & Simulation Tracking**: Displays daily simulation quota, 5-year after-cost submission PnL curves, Genius/Consultant metrics, competitions, and research goals backed by account sync.
- **Alphas & Portfolio Analysis**: Color-codes passing alphas (`Regular` and `Power Pool`) with submission-tier filters and a `Category -> Dataset -> Field` tree filter across Stored Alphas and Portfolio. Computes combined after-cost Sharpe, cumulative PnL, and pairwise correlation checks.
- **Research Labs & Task Queue**: Includes Search Lab, Template Lab, Evolution Lab, Power Pool Lab, Remix Lab, Super Lab, Settings Sampler, Correlation Breaker, Fields Sampler, and Paste Alphas, backed by a persistent local task queue.
- **Alpha Chatbox**: Supports generating and iterating on FastExpr expressions via Gemini models (or local fallback), persisting chat threads on disk, attaching images or research PDFs, and sending generated templates directly into Template Lab.

## Screenshots

### Dashboard & 5-Year After-Cost PnL
![Dashboard](docs/screenshots/dashboard.png)

### Stored & Submittable Alphas
![Stored Alphas](docs/screenshots/stored-alphas.png)

![Submittable Alphas](docs/screenshots/submittable-alphas.png)

### Portfolio Analysis
![Portfolio Analysis](docs/screenshots/portfolio.png)

### Data Explorer
![Data Explorer](docs/screenshots/data-explorer.png)

### Alpha Chatbox
![Alpha Chatbox](docs/screenshots/alpha-chatbox.png)

### Research Labs & Task Queue
![Research Labs](docs/screenshots/research-labs.png)

![Tasks Queue](docs/screenshots/tasks.png)

## Repository Structure

```text
crates/
  alphalabs-core/     FastExpr validation, submission tier rules, shared domain types
  alphalabs-server/   Axum HTTP/WS server, BRAIN API client, SQLite persistence, LLM proxy
frontend/             React + TypeScript + Vite source
web/                  Prebuilt static frontend assets embedded into alphalabs-server
android/              Kotlin WebView shell packaging libalphalabs_server.so for arm64 Android
packaging/            macOS Info.plist, Linux .desktop launcher, and application icons
docs/screenshots/     Application screenshots
```

## Building from Source

Requires Rust (stable toolchain) and Node.js 20+ (only if modifying the frontend).

```bash
# Run the standalone backend + embedded UI
cargo run --release -p alphalabs-server

# Run workspace unit and integration tests
cargo test --workspace
```

Then open `http://127.0.0.1:8080`.

To rebuild the frontend bundle served by `alphalabs-server`:

```bash
cd frontend
npm install
npx tsc --noEmit && npm run build
```

## Configuration & Data Directory

State files (`alphalabs.db`, `session.json`, `llm_keys.json`, `chat_history.json`, saved templates, and lab tasks) are stored per user by default:

- **Windows**: `%LOCALAPPDATA%\AlphaLAB`
- **macOS**: `~/Library/Application Support/AlphaLAB`
- **Linux**: `$XDG_DATA_HOME/AlphaLAB` (or `~/.local/share/AlphaLAB`)

Available runtime flags and environment variables:

| Option | Default | Description |
| --- | --- | --- |
| `--no-browser` / `ALPHALAB_NO_BROWSER=1` | unset | Start the server without auto-opening the browser |
| `ALPHALAB_BIND` | `127.0.0.1:8080` | TCP bind address for the HTTP/WebSocket server |
| `ALPHALAB_DATA_DIR` | OS default | Override local database and state directory |
| `ALPHALAB_WEB_DIR` | `web` | Serve assets from disk instead of the embedded bundle when present |
