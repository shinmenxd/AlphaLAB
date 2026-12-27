# FastExpr WASM parser (`fastexpr.wasm`)

## What it is

`frontend/src/lib/fastexpr.wasm` is a prebuilt WebAssembly module
(56,398 bytes, SHA-256
`9bb8294067ea0bd52ebfe804096cc6d4fb1b6239b0bd3c74fd2a2482e19cbde2`)
that parses WorldQuant BRAIN FastExpr expressions in the browser. It
was committed with the initial release.

**Its source code is not in this repository.** There is no crate,
build script, or vendored copy to rebuild it from, so the binary
cannot currently be audited, fixed, or regenerated from this repo
alone. It is distributed as-is under the project's MIT license.
Vendoring the parser source (and rebuilding the module in CI) is the
known fix for this limitation; until then, treat the file as a pinned
binary dependency. CI verifies the file exists, is referenced by the
frontend, and still matches the SHA-256 above, so it cannot change
silently.

## Interface

`frontend/src/lib/fastexpr.ts` is the only loader. It fetches the
module (Vite emits it into `web/assets/` with a hashed name) and uses
these exports:

| Export | Purpose |
| --- | --- |
| `memory` | Linear memory for passing strings in/out |
| `allocate(length) -> ptr` / `release(ptr, length)` | Buffer management |
| `parse(ptr, length, selection) -> ptr` | Parse to a JSON tree (`{tree}` or `{error, at}`); `selection` allows `$variable` placeholders |
| `render(ptr, length, lines) -> ptr` | Render a tree back to canonical FastExpr text |
| `tokens(ptr, length) -> ptr` | Token stream (kind/from/to triples) for syntax highlighting |

Results are returned as a little-endian `u32` length prefix followed
by the payload.

## Where it is used

- Template Lab block editor (`screens/research-labs/template/`):
  parsing expressions into editable blocks, rendering blocks back to
  text, and editor syntax highlighting.
- Portfolio selection parsing and the Power Pool field filter, via
  `parseSelection`/`tokens`.

Server-side validation does not depend on this module: the Rust
backend validates expressions itself before queueing simulations.

## If it fails to load

The loader catches fetch/instantiation failures instead of breaking
every screen that imports it:

- `parse`/`parseSelection` return
  `{ error: "FastExpr parser unavailable ...", at: 0 }`, so the
  template editor shows that error rather than crashing.
- `tokens` returns an empty list (no syntax highlighting).
- `write` falls back to a bracketed rendering of the block tree.

The rest of the app (sync, alphas, labs, simulation queue) keeps
working; only in-browser expression parsing/highlighting is degraded.
