# AlphaLAB

AlphaLAB is a local research workspace for WorldQuant BRAIN. Start with a data field, an existing alpha, or a research question. From there, you can draft an expression, run it through a lab, and review the results before deciding whether to submit. AlphaLAB runs on Windows, macOS, Linux, and Android.

[Download AlphaLAB](https://github.com/shinmenxd/AlphaLAB/releases/latest) · [Release notes](CHANGELOG.md) · [SPC Lab guide](SPC-LAB.md)

![AlphaLAB dashboard showing account level, simulation quota, and research activity](docs/screenshots/dashboard.png)

## Get started

| Platform | Download from Releases |
| --- | --- |
| Windows x64 | `AlphaLAB-windows-x64-setup.exe` |
| macOS, Apple Silicon and Intel | `AlphaLAB-macos-universal.dmg` |
| Linux amd64, Debian and Ubuntu | `AlphaLAB-linux-amd64.deb` |
| Android arm64 | `AlphaLAB-android-arm64.apk` |

Open AlphaLAB and sign in with your BRAIN account. Go to **Sync Datasets** to download the markets your account can access. Once the first market finishes, you can browse its fields in **Data Explorer** while the rest download. On desktop, closing the window keeps the app running in the background. Use **Quit AlphaLAB** from the tray to stop it.

## What you can do

- **Explore BRAIN data.** Browse the local catalog by region, delay, and universe. Search datasets and fields, compare coverage, or refresh a single market.
- **Run research.** Use the Laboratory to build and test FastExpr ideas, then follow queued and running jobs in the Simulation Matrix. The Alpha Chatbox can turn a research idea into an editable draft for a lab.
- **Review alphas.** Import all submitted alphas and up to 20,000 recent unsubmitted alphas. Inspect expressions, BRAIN checks, and available PnL. Decision Maker accepts a Signal ID and compares it with local alternatives under the same market settings. Alpha submissions require confirmation.
- **Analyze a portfolio.** Filter submitted alphas and inspect their historical PnL and correlations. Independently calculated estimates are labeled separately from official BRAIN metrics.
- **Research SPC prompts.** Generate and test research prompts with a configured model, validate predictions against an imported equity reference, and export a package for manual review. [Read the SPC Lab guide](SPC-LAB.md).

### Decision Maker

Open **Decision Maker** from the sidebar and paste a Signal ID. AlphaLAB shows the reported Sharpe and fitness figures, available PnL, and BRAIN submission checks. The recommendation explains what passed, what failed, and what still needs evidence. When comparable signals are available, it suggests candidates from the same market and explains the trade-off it used to rank them.

### Alpha Chatbox

Use **Alpha Chatbox** to work through a hypothesis or turn a prompt into a FastExpr draft. For example, ask for a mean-reversion idea using a field you've already synced. Review the proposed expression and market settings, then hand the draft to the Laboratory to edit and run. Connect a model through **LLM Integration**.

![Alpha Chatbox with its conversation view and model selector](docs/screenshots/alpha-chatbox.png)

## A look inside

These screenshots are from earlier AlphaLAB builds. Menu names and layout may differ in the current release.

| Laboratory | Portfolio |
| --- | --- |
| ![Research labs for search, templates, evolution, and SuperAlphas](docs/screenshots/research-labs.png) | ![Portfolio view with submitted alpha filters](docs/screenshots/portfolio.png) |

## Local data

AlphaLAB keeps its catalog, alpha cache, tasks, and research history on your device. It connects to BRAIN for account data and simulations. AI features that use a configured provider send the inputs needed for that feature to that provider. SPC model runs accept user-approved public research inputs.

## Build from source

The native app uses Rust, SQLite, Tauri, React, and TypeScript. With a stable Rust toolchain and the platform's Tauri prerequisites installed:

```sh
cargo run --locked -p alphalabs-desktop
cargo test --locked -p alphalabs-core -p alphalabs-server
```

If you're changing the frontend, install its dependencies and rebuild the bundled web assets before starting the app:

```sh
cd frontend
npm ci
npm run build
```

[MIT License](LICENSE)
