# AlphaLAB

Local quantitative research workstation for WorldQuant BRAIN, powered by a **Rust (Axum + SQLite)** backend and a **React + TypeScript** frontend.

Built by [Shinmen](https://github.com/shinmenxd).

## Highlights

- **Persistent BRAIN Session & Local SQLite Store**: Saves session cookies locally and syncs alphas, datasets, fields, operators, pyramids, and daily PnL to SQLite for fast local filtering without burning extra Persona quota.
- **Dashboard & Account Analytics**: Live BRAIN quota tracking, 5-year after-cost submission PnL curves, Genius/Consultant metrics (Value Factor, Osmosis, Combined Alpha Score, Combined Power Pool Alpha, Community Points), tie-breaker breakdown, competition progress, and quarter/competition goals.
- **Stored Alphas & Submittable Filtering**: Color-coded tier highlighting (**Blue** for Regular submittable, **Green** for Power Pool, normal for unsubmittable), **Submittable** filter chips, and a collapsible **Category → Dataset → Field** tree filter.
- **Portfolio & Correlation Tools**: Combined after-cost PnL and Sharpe metrics on filtered subsets (by classification, region, pyramid, field tree, or selection expression), plus pairwise and production correlation checks.
- **Alpha Chatbox & Hypothesis PDF Analysis**: Multi-thread local chat history, bottom model switcher (Google Gemini models + local FastExpr fallback), image & PDF/document hypothesis upload for generating FastExpr formulas, and one-click handoff to Template Lab.
- **Research Labs, Tools & Simulation Queue**: Includes Search Lab, Template Lab, Evolution Lab, LLM Power Pool Lab, LLM Remix Lab, Super Alpha Lab, Settings Sampler, Correlation Breaker, Fields Sampler, Paste Alphas, and local task management.
- **Desktop Navigation**: Browser-style Back / Forward header navigation controls alongside Dark & Light theme switching.

---

## Screenshots

### 1. Dashboard & 5-Year After-Cost Performance
![Dashboard](docs/screenshots/dashboard.png)

### 2. Stored & Submittable Alphas (Tier Highlighting & Filters)
![Stored Alphas](docs/screenshots/stored-alphas.png)

![Submittable Alphas](docs/screenshots/submittable-alphas.png)

### 3. Portfolio Analysis & Field Tree Filter
![Portfolio Analysis](docs/screenshots/portfolio.png)

### 4. Data Explorer
![Data Explorer](docs/screenshots/data-explorer.png)

### 5. Alpha Chatbox (Images, Hypothesis PDFs & Model Switcher)
![Alpha Chatbox](docs/screenshots/alpha-chatbox.png)

### 6. Research Labs & Simulation Queue
![Research Labs](docs/screenshots/research-labs.png)

![Tasks Queue](docs/screenshots/tasks.png)

---

## Project Structure

```text
crates/
  alphalabs-core/     # Core domain types, FastExpr validator, tier classification
  alphalabs-server/   # Axum HTTP/WebSocket server, persistent BRAIN client, SQLite sync, Gemini proxy
frontend/             # React + TypeScript + Vite + Tailwind CSS source
web/                  # Compiled static frontend assets served by Axum
docs/screenshots/     # Application screenshots
```

---

## Running Locally

### 1. Start the server
```bash
cargo run --release -p alphalabs-server
```
Open `http://127.0.0.1:8080` in your browser.

### 2. Build the frontend (optional, for UI changes)
```bash
cd frontend
npm install
npx tsc --noEmit && npm run build
```

---

## Local Data & Configuration

All session state and research data stay local under `%LOCALAPPDATA%\AlphaLAB`:
- **WorldQuant BRAIN Session**: Saved cookies and account metadata (`cookies.json`, `session.json`, SQLite cache). Sign in directly from the UI.
- **Gemini API Keys**: Manage keys under **Settings → API Keys** (`llm_keys.json`).
- **Chat History, Templates & Lab Tasks**: Stored locally in `chat_history.json`, `templates.json`, and `lab_tasks.json`.
