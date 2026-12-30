# Changelog

All notable changes to AlphaLAB are documented here. Versions follow
[Semantic Versioning](https://semver.org); the version is kept in sync
across the Cargo workspace, the frontend `package.json`, the Tauri
config, the Android `versionName`, and the macOS `Info.plist`.

## 1.2.11

- Add SPC Lab and standalone Decision Maker.
- Expand Alpha imports, recover missing expression details, and add confirmed submission.
- Refine the dashboard, catalog sync, competition display, and Windows installer branding.

## 1.2.10

- Restore the original AlphaLAB styling and logo, and put setup steps near the top of the dashboard.
- Show dataset sync progress and resume incomplete markets. Address the first-market stall observed in the Windows comparison with longer bulk requests and batched catalog writes.
- Add Work in Flight details and shorten Simulation Matrix copy.

## 1.2.9

- Set up close-to-tray before showing the desktop window so it works immediately at startup.

## 1.2.8

- Keep desktop simulations and sync running when the workspace window closes. Reopen AlphaLAB or quit from the system tray.

## [1.2.7] - 2026-12-29

- Discover the BRAIN markets available to the signed-in account. Refresh a single market or dataset and recover incomplete bulk downloads with scoped field requests.
- Show BRAIN alpha totals, richer field details, and separate line or bar controls for dashboard activity.
- Turn pasted research into an editable Laboratory draft with an explicit review step before running simulations.
- Match the interface and app icons to the AlphaLAB logo, and give phones touch navigation and compact catalog views.

## [1.2.6] - 2026-12-28

### Changed
- Removed the cat mascot from the Dashboard header while keeping all smooth UI transitions, `NumberTicker`, `ActivityRibbon`, and loader animations intact.

## [1.2.5] - 2026-12-28

### Fixed
- **Quarterly Pyramid Distribution**: Computed current-quarter (`2026-Q4`) pyramid alpha counts directly from active quarter submissions so counts match BRAIN cell-for-cell, and added region filtering, metric sorting, After-Cost Sharpe, and Margin columns in the Submitted Alphas table.
- **Persona Identity Verification Window**: Added a dedicated Tauri `open_persona` verification window (`540x780`) with cookie injection and WebView2 media permissions so camera checks succeed natively.
- **Sync Matrix & Region-Agnostic Sync**: Pre-populated offered BRAIN markets immediately upon login, added real `ALL` (`LARGE`, `MEDIUM`, `SMALL`) catalog syncing, and dismissed sync confirmation modals immediately with live elapsed time and ETA progress.
- **Live Session TTL & Value Factor**: Parsed BRAIN `token.expiry` for live session countdowns, expanded Consultant `valueFactor` / `leaderboard` probing, and filtered expired competitions with a 5-minute cache TTL.
- **Lab Preview & Metrics**: Fixed Power Pool LLM call estimation (`ceil(simulations / 20)`), `afterCostSharpe`/`testSharpe`/`testFitness` propagation on simulation results, and default Tasks columns (`After-Cost Sharpe`, `Margin`, `Prod Correlation`, `Power Pool Correlation`).

### Changed
- **Pure Black Interface**: Set the canvas to pure black (`#000000`) with electric blue accents, removed light-mode toggles, combined Session/Simulations/Reset into one rounded header capsule, collapsed the Portfolio Fields filter by default, and added a peeking waving cat mascot alongside a **Work in Flight** panel on the Dashboard.
- **Text & UI Scale Settings**: Added live Text Size (`85%`–`125%`) and UI Scale (`85%`–`120%`) controls with presets and a live preview inside Settings.
- **Data Explorer & LLM Providers**: Added the `Underutilized` availability filter, daily token/request limits on provider cards, and a **Configure Third-Party Provider** workflow with live `/models` discovery.

## [1.2.4] - 2026-12-28

### Added
- Native Windows NSIS installer (`AlphaLAB-windows-x64-setup.exe`) for Start Menu app registration and clean uninstalls.
- Minimize, maximize, close, and draggable top bar on the desktop sign-in, loading, and reconnect screens.
- Automatic background update checking, staging, header update action, and silent NSIS update installation on restart.
- Optional "Keep me signed in on this device" toggle on sign-in, with complete credential and cookie cleanup when signing out or switching accounts.

## [1.2.3] - 2026-12-28

### Changed
- Unified release packaging to one standalone download per platform (Windows `.exe`, universal macOS `.dmg`, Linux `.deb`, and Android `.apk`).
- Cleaned up UI spacing, typography, and transitions to remove excessive CSS animation/blur overhead.
- Replaced AI marketing phrasing in README with concise technical documentation.

## [1.2.2] - 2026-12-28

### Fixed
- Desktop app builds on Windows, macOS and Linux (edition-2024
  environment-variable call in the desktop shell), with a CI job that
  now checks the desktop crate on every push.

## [1.2.1] - 2026-12-28

### Fixed
- App icons on Windows, macOS, Linux and Android now use the AlphaLAB
  mark instead of the previous placeholder artwork.

## [1.2.0] - 2026-12-28

This release unifies the version number:
previous releases shipped as v1.0.0/v1.1.0 while the workspace reported
0.1.0, the desktop/Android packages 1.0.0, and the frontend 0.0.0.

### Added
- Simulation engine: queued lab-task runs are packed into BRAIN
  multi-simulations (2–10 children sharing type, instrument type,
  region, delay, language and mode) across the eight simulation
  slots, with GLB batches costing two slots, region-agnostic runs
  three slots and four daily-quota simulations, and SUPER runs going
  one at a time. Batches are quota-aware, children are matched back
  to their runs by expression and settings, partial batch rejections
  fail only the runs BRAIN objected to, and a restart resumes polling
  submitted batches instead of resubmitting them. Finished alphas
  store BRAIN's checks and measured correlation figures, refreshed
  once when correlation checks arrive pending.
- Multi-provider AI: Gemini, Groq, OpenRouter, OpenAI, Together,
  DeepSeek, a keyless local Ollama, and custom OpenAI-compatible
  endpoints, each with an editable base URL and model list. Set-up
  models persist in SQLite with per-key, per-model requests-per-minute
  and requests-per-day budgets (day resets at midnight in the model's
  time zone); exhausted candidates are skipped and the remaining
  budget is shown in AI settings. Chat, Remix, Power Pool, Paste
  Alphas and alpha descriptions use the selected provider/model.
- Research labs generate expressions (Search, Template, Evolution,
  Power Pool, Remix, Super, Settings Sampler, Fields Sampler,
  Correlation Breaker, Paste Alphas) and queue them for simulation.
- Route parity for alpha detail, catalog, chat threads, diagnostics,
  update check, and task workflows.
- Full catalog pagination: every dataset and data field for a market
  is paginated into the local SQLite cache, with per-key TTLs on the
  API cache.
- Offline-first Data Explorer: field/dataset search, filtering,
  sorting, facets and detail are served from the local SQLite catalog
  (FTS5 full-text search with a LIKE fallback), with per-market sync
  completeness reported against BRAIN's own totals — unknown stays
  unknown, never guessed.
- Verified self-update on desktop: the platform release asset is
  downloaded, checked against the release `SHA256SUMS.txt`, staged, and
  swapped in on restart with the previous binary kept as a backup and
  automatic rollback on failure. Updates never interrupt running
  simulations. See `docs/UPDATES.md`.
- CI workflow (tests, clippy, frontend typecheck/lint/build, a
  stale-`web/` check, and a frontend↔Rust API contract check) on every
  push and pull request. Release builds publish `SHA256SUMS.txt` and
  sign the Android APK from CI secrets when configured.
- `LICENSE` (MIT) and this changelog.
- Graceful degradation if `fastexpr.wasm` fails to load (see
  `docs/fastexpr-wasm.md`).

### Fixed
- Task results screen no longer crashes on a completed task:
  `GET /api/lab-tasks/{id}/top` now returns the full ranked-alpha
  contract (`refusedBy`, `failedChecks`, `submittable`, `quick`,
  `value`, …) with the metrics stored on each result, instead of
  omitting fields and reading a nested metrics object that was never
  written. The submittable and vault-submittable lists got the same
  treatment, and `/top` honours limits up to the frontend's 5000.
- Mobile layout: below the `md` breakpoint the sidebar stays on its
  icon rail instead of taking 248px of a phone screen, and the page
  no longer scrolls sideways.

### Changed
- Single frontend lockfile: npm (`package-lock.json`); the pnpm
  lockfile and workspace file were removed.
- Rust workspace formatted with `cargo fmt`; clippy and compiler
  warnings fixed in the core and server crates.

### Security
- BRAIN password, session cookies, and LLM API keys are encrypted at
  rest (XChaCha20-Poly1305, key in a separate owner-only `secret.key`
  file); legacy plaintext state is migrated automatically.
- The local API no longer returns session cookies, rejects
  cross-origin and non-loopback requests, and the desktop shell sets
  a Content Security Policy. Android backup is disabled and cleartext
  traffic is blocked except to the on-device backend.

## [1.1.0] - 2026-12-27

- Desktop (Windows/macOS/Linux) and Android release builds, README
  screenshots.

## [1.0.0] - 2026-12-26

- Initial release: native desktop app and Android APK with BRAIN
  sign-in/sync, dashboard, alphas, portfolio, Data Explorer, research
  lab screens, and Alpha Chatbox.
