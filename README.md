# AlphaLAB

Pure-Rust quantitative research studio for WorldQuant BRAIN, powered by **Axum** (`crates/alphalabs-server`), **alphalabs-core**, and a **React + TypeScript + Vite + Tailwind CSS** frontend.

## Features
- **Pure Matte Black UI & Slide-Out Pill Dock:** Floating pill navigation dock with smooth hover expansion and 13 original modules (`Overview`, `Compute Grid`, `Signal Fields`, `Alpha Studio`, `Quant Utilities`, `Run Queue`, `Signal Vault`, `Live Book`, `Arena`, `Category Map`, `Cloud Bridge`, `Kibo AI`).
- **WorldQuant BRAIN Integration:** Live BRAIN authentication (`/api/auth/login`, `/api/auth/verify`, `/api/auth/logout`) with persistent local session storage and live competitions sync.
- **Alpha Tiering & Live Book:** Automatic classification (`Power Pool`, `Regular`, `unsubmit`) with green/blue/red row highlighting and cumulative PnL + drawdown charts.
- **Kibo AI:** Supports Google Gemini, Freemodel.in (1M free tokens), Ollama, LM Studio, and custom OpenAI-compatible endpoints, plus a live FastExpr Copilot.

## Running Locally
```bash
cargo run --release -p alphalabs-server
```
Then open `http://127.0.0.1:8080`.
