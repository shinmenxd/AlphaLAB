# AlphaLAB

Local quantitative research studio for WorldQuant BRAIN, built with a **Rust (Axum)** backend and a **React + TypeScript** frontend.

## Features

### 1. Dashboard & BRAIN Genius Metrics
Live account status, daily simulation quota tracking, quarterly/competition goals, BRAIN Genius & Performance metrics (Value Factor, Osmosis, Combined Alpha Score, Combined Power Pool Alpha, Community Points), Tie Breaker Criteria, and simulation/submission activity heatmaps.

![Dashboard & BRAIN Genius Metrics](docs/screenshots/dashboard.png)

### 2. Stored, Submittable & Portfolio Analysis
Syncs stored and submittable alphas directly from your WorldQuant BRAIN account with submission check details, Blue/Green Regular vs. Power Pool tier highlighting, a collapsible Category/Dataset/Field tree filter, cumulative PnL charts, and portfolio correlation/returns analysis.

![Stored Alphas](docs/screenshots/stored-alphas.png)

![Submittable Alphas & Top Picks](docs/screenshots/submittable-alphas.png)

![Portfolio Analysis](docs/screenshots/portfolio.png)

### 3. Data Explorer & Sync
Browse datasets and equity data fields across regions, delays, and universes.

![Data Explorer](docs/screenshots/data-explorer.png)

### 4. Alpha Chatbox
Interactive FastExpr assistant with a collapsible Recents sidebar, multi-thread local history, inline message editing, bottom model selector, image & hypothesis PDF attachment support for alpha creation, one-click **Open in Template Lab**, and Google Gemini (`gemini-3-flash-preview`, `gemini-3.1-flash-lite-preview`, `gemini-flash-lite-latest`) + local FastExpr fallback.

![Alpha Chatbox](docs/screenshots/alpha-chatbox.png)

### 5. Research Labs & Utilities
Includes Search Lab, Template Lab, Evolution Lab, LLM Power Pool Lab, LLM Remix Lab, Super Alpha Lab, Settings Sampler, Correlation Breaker, Fields Sampler, and Paste Alphas.

## Project Structure

```text
crates/
  alphalabs-core/     # Core domain types, FastExpr validation, alpha classification
  alphalabs-server/   # Axum HTTP/WebSocket server, BRAIN API client, LLM proxy
frontend/             # React + TypeScript + Vite + Tailwind CSS source
web/                  # Compiled static frontend assets served by Axum
docs/screenshots/     # Feature screenshots
```

## Running Locally

### 1. Start the server
```bash
cargo run --release -p alphalabs-server
```
Then open `http://127.0.0.1:8080`.

### 2. Build the frontend (optional, for UI development)
```bash
cd frontend
npm install
npm run build
```

## Configuration

- **WorldQuant BRAIN:** Sign in from the UI (`Account -> Sign In`). Credentials and session state are stored locally in `%LOCALAPPDATA%\AlphaLAB\session.json`.
- **Gemini API:** Add your API key under **LLM Integration -> Keys**. Keys are stored locally in `%LOCALAPPDATA%\AlphaLAB\llm_keys.json`.
- **Chat History:** Saved locally in browser `localStorage` and `%LOCALAPPDATA%\AlphaLAB\chat_history.json`.
