# AlphaLAB

A local desktop and mobile workspace for WorldQuant BRAIN, built with Rust (`Axum`, `SQLite`, `Tauri v2`) and a `React` + `TypeScript` frontend.

On Windows, macOS, and Linux, AlphaLAB runs inside its own native desktop window backed by an embedded local backend on `127.0.0.1` — no terminal window or external browser tab required. On Android, the APK packages the compiled Rust backend alongside an in-app `WebView` and stores your synced catalog, alphas, cookies, and chat history on-device.

## Installation

Installers and standalone binaries for every supported platform are published under [GitHub Releases](https://github.com/shinmenxd/AlphaLAB/releases).

| Platform | Package | Notes |
| --- | --- | --- |
| Windows (x64) | `AlphaLAB-windows-x64.exe` / `.zip` | Standalone native WebView2 desktop app; double-click to open |
| macOS (Apple Silicon) | `AlphaLAB-macos-arm64.dmg` | Open and drag `AlphaLAB.app` into `/Applications` |
| macOS (Intel x64) | `AlphaLAB-macos-x64.dmg` | Open and drag `AlphaLAB.app` into `/Applications` |
| Linux (amd64) | `AlphaLAB-linux-amd64.deb` / `.tar.gz` | `sudo apt install ./AlphaLAB-linux-amd64.deb` |
| Android (arm64-v8a) | `AlphaLAB-android-arm64.apk` | Runs the native Rust backend inside an in-app Android WebView. Signed with the release keystore when CI secrets are configured (see [docs/UPDATES.md](docs/UPDATES.md)); otherwise debug-signed, so Android may warn on install |

## Features

- **Native App & Draggable Navigation**: Frameless desktop window on Windows and Linux (native frame on macOS), Light and Dark themes, and a centered left-edge floating dock you can drag open or collapse down to an icon rail.
- **Local Sync & SQLite Cache**: Syncs and stores BRAIN session cookies, markets, datasets, data fields, operators, pyramids, competitions, alphas, and PnL series locally in SQLite for fast filtering, sorting, and offline inspection.
- **Dashboard & Genius Metrics**: Tracks tier progression (`Gold`, `Expert`, `Master`, `Grandmaster`), live quarter submissions, daily simulation quota, Genius tie-breakers, simulation/submission activity charts, and the quarterly Pyramid Multiplier Map.
- **Alphas & Portfolio Analysis**: Separates `Submitted` and `Unsubmitted` alphas with `Regular` and `Power Pool` pass highlights, submission-tier filters, and a `Category -> Dataset -> Field` tree filter. Computes combined portfolio after-cost Sharpe, drawdown, and correlation checks.
- **Data Explorer**: Browse and filter the BRAIN data-field catalog across regions, delays, universes, and availability tags. Catalog sync paginates every dataset and field for a market into the local SQLite cache (BRAIN's catalog runs to tens of thousands of fields across markets), so exploration works from the local copy.
- **Research Labs, Task Queue & Simulation Engine**: Search Lab, Template Lab, Evolution Lab, Power Pool Lab, Remix Lab, Super Lab, Settings Sampler, Correlation Breaker, Fields Sampler, and Paste Alphas generate FastExpr expressions and queue them as tasks. The local simulation engine submits single and multi-simulations to BRAIN, polls for completion, and records real task states and results.
- **Self-update**: The desktop app checks GitHub releases, downloads the new version, verifies its SHA-256 checksum against the release `SHA256SUMS.txt`, and installs it on restart with rollback if anything fails — never interrupting running simulations.
- **Alpha Chatbox**: Draft and refine FastExpr expressions with Gemini, Groq, OpenRouter, OpenAI, Together or DeepSeek keys, a keyless local Ollama, a custom OpenAI-compatible endpoint, or the local FastExpr fallback — with per-model request budgets tracked locally; keep chat threads stored locally, attach images or research PDFs, and send generated expressions straight to Template Lab.

## Screenshots

Screenshots are from the v1.1.0-era build and may lag the current UI in small details.

### Dashboard (Dark & Light Themes)
![Dashboard Dark](docs/screenshots/dashboard.png)

![Dashboard Light](docs/screenshots/dashboard-light.png)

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
  alphalabs-server/   Axum HTTP/WS server library + CLI, BRAIN API client, SQLite cache, LLM proxy
  alphalabs-desktop/  Native Tauri v2 desktop shell (WebView2 / WKWebView / WebKitGTK)
frontend/             React + TypeScript + Vite source
web/                  Prebuilt static frontend assets embedded into alphalabs-server
android/              Kotlin WebView wrapper packaging libalphalabs_server.so for arm64 Android
packaging/            macOS Info.plist, Linux .desktop launcher, and application icons
docs/screenshots/     Application screenshots
docs/fastexpr-wasm.md  Provenance and fallback behaviour of the prebuilt FastExpr parser
```

## Building from Source

Requires Rust stable with edition 2024 support (1.85+) and, only when
modifying the frontend, Node.js `^20.19.0 || >=22.12.0` with npm (the
frontend's single lockfile is `frontend/package-lock.json`).

```bash
# Run the native desktop GUI application
cargo run --release -p alphalabs-desktop

# Or run the standalone HTTP/WS server directly
cargo run --release -p alphalabs-server -- --no-browser

# Run the core + server tests (the desktop crate additionally needs the
# platform WebView libraries: WebKitGTK on Linux, WebView2 on Windows)
cargo test -p alphalabs-core -p alphalabs-server
cargo clippy -p alphalabs-core -p alphalabs-server --all-targets -- -D warnings
```

To rebuild the frontend assets embedded in the Rust binary:

```bash
cd frontend
npm ci
npm run check   # biome lint/format + TypeScript typecheck
npm run build   # writes the prebuilt assets into ../web
```

`web/` is committed because the Rust binary embeds it; CI rebuilds the
frontend and fails if the committed copy is stale, so commit the
rebuilt `web/` together with any frontend change.

The template editor's FastExpr parser ships as a prebuilt
`frontend/src/lib/fastexpr.wasm` binary whose source is not in this
repository; see [docs/fastexpr-wasm.md](docs/fastexpr-wasm.md) for its
provenance, interface, and load-failure fallback.

## Security

- Your BRAIN password, BRAIN session cookies, and LLM API keys (including the custom/local provider key) are encrypted at rest with XChaCha20-Poly1305. The random encryption key lives in a separate `secret.key` file in the data directory (owner-only permissions on Unix); keep it with your data — without it, saved sign-in and API keys cannot be decrypted and you will simply be asked to sign in / add keys again. Older plaintext state files are migrated to encrypted form automatically on first launch.
- The local backend only ever listens on `127.0.0.1`, sends no CORS headers, and rejects cross-origin browser requests and non-loopback `Host` headers. Session cookies are never returned by the local HTTP API; the desktop shell reads them in-process when opening BRAIN in its own window.
- On Android, app backup is disabled and cleartext traffic is blocked except to the on-device backend at `127.0.0.1`.

## Configuration & Data Directory

State files (`alphalabs.db`, `secret.key`, `cookies.json`, `session.json`, `llm_keys.json`, templates, and lab tasks) are stored per user by default:

- **Windows**: `%LOCALAPPDATA%\AlphaLAB`
- **macOS**: `~/Library/Application Support/AlphaLAB`
- **Linux**: `$XDG_DATA_HOME/AlphaLAB` (or `~/.local/share/AlphaLAB`)

Runtime flags and environment variables (for `alphalabs-server` / headless usage):

| Option | Default | Description |
| --- | --- | --- |
| `--no-browser` / `ALPHALAB_NO_BROWSER=1` | unset | Start `alphalabs-server` without auto-opening a browser tab |
| `ALPHALAB_BIND` | `127.0.0.1:8080` | TCP bind address for the HTTP/WebSocket server (loopback only; a non-loopback address is coerced to `127.0.0.1` on the same port) |
| `ALPHALAB_DATA_DIR` | OS default | Override local SQLite database and state directory |
| `ALPHALAB_WEB_DIR` | `web` | Serve static assets from disk when present instead of the embedded bundle |

## License

AlphaLAB is released under the [MIT License](LICENSE). Release history is in [CHANGELOG.md](CHANGELOG.md).
