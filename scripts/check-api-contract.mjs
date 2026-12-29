#!/usr/bin/env node
// API contract check: every /api/... call the frontend makes must exist as
// a route (same method, same path shape) in the Rust server, and every
// Rust /api route should be reachable from the frontend or listed below
// with a reason. This is the check whose absence once let ~25 frontend
// routes 404 against a backend that did not implement them.
//
// Usage: node scripts/check-api-contract.mjs   (exit 1 on mismatch)

import { readdirSync, readFileSync, statSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const root = fileURLToPath(new URL('..', import.meta.url))

// Rust routes the frontend intentionally does not call directly.
const SERVER_ONLY = new Set([
  'GET /api/health', // update overlay polls it with fetch(), checked below too
  'GET /api/ws', // WebSocket upgrade, opened via ws:// URL
  'POST /api/auth/brain-window', // desktop shell status, not a web call
  // Read APIs kept for completeness/diagnostics; the UI reads the same
  // data through narrower endpoints today. Listed so adding a route
  // without wiring or documenting it still fails this check.
  'PATCH /api/preferences',
  'GET /api/preferences/{name}',
  'PUT /api/preferences/{name}',
  'PATCH /api/preferences/{name}',
  'GET /api/lab-tasks',
  'GET /api/vault/yields',
  'GET /api/alphas',
  'GET /api/alphas/summary',
  'GET /api/alphas/tags',
  'GET /api/alphas/{alpha_id}',
  'GET /api/portfolio/members',
  'GET /api/catalog/tree',
  'GET /api/super-lab/plan',
  'GET /api/super-lab/tasks',
  'GET /api/llm/custom-connect', // Legacy custom connection clients
  'POST /api/llm/custom-connect',
])

function walk(dir, exts, out = []) {
  for (const name of readdirSync(dir)) {
    const path = join(dir, name)
    if (statSync(path).isDirectory()) walk(path, exts, out)
    else if (exts.some((e) => name.endsWith(e))) out.push(path)
  }
  return out
}

// Normalise a path to segment shape: /api/alphas/{id}/pnl -> api/alphas/*/pnl
function shape(path) {
  return path
    .split('?')[0]
    .replace(/\$\{qs\(.*$/, '') // query-string helper suffix
    .replace(/\$\{[^}]*\}/g, '*')
    .replace(/\$\{.*$/, '*') // nested template expression to end of path
    .replace(/\{[^}]*\}/g, '*')
    .replace(/:[A-Za-z_]+/g, '*')
    .split('/')
    .filter(Boolean)
    .map((seg) => (seg.length > 1 && seg.endsWith('*') ? seg.slice(0, -1) : seg))
    .join('/')
}

// --- Rust routes -----------------------------------------------------------
const serverRoutes = new Map() // "METHOD shape" -> original
for (const file of walk(join(root, 'crates/alphalabs-server/src'), ['.rs'])) {
  const src = readFileSync(file, 'utf8')
  const routeStarts = [...src.matchAll(/\.route\(\s*"([^"]+)"/g)]
  routeStarts.forEach((match, i) => {
    const path = match[1]
    if (!path.startsWith('/api')) return
    const end = routeStarts[i + 1]?.index ?? match.index + 600
    const handlers = src.slice(match.index, Math.min(end, match.index + 600))
    for (const method of handlers.matchAll(/(?:^|[,.(\s:])(get|post|put|patch|delete)\s*\(/g)) {
      serverRoutes.set(`${method[1].toUpperCase()} ${shape(path)}`, path)
    }
  })
}

// --- Frontend calls --------------------------------------------------------
const frontendCalls = new Map() // "METHOD shape" -> where
for (const file of walk(join(root, 'frontend/src'), ['.ts', '.tsx'])) {
  if (file.endsWith('generated.ts')) continue // stale codegen, not called directly
  const src = readFileSync(file, 'utf8')
  // Per-file base constants: const B = '/api/labs/search'
  const bases = new Map()
  for (const match of src.matchAll(/const\s+([A-Za-z_$][\w$]*)\s*=\s*'(\/api[^']*)'/g)) {
    bases.set(match[1], match[2])
  }
  const resolve = (raw) => {
    let path = raw
    for (const [name, base] of bases) {
      path = path.replaceAll(`\${${name}}`, base)
    }
    return path
  }
  // http.get<...>(`...`) / http.post('...') etc.
  for (const match of src.matchAll(
    /http\.(get|post|put|patch|delete|del)(?:<[^>]*>)?\(\s*(?:`([^`]*)`|'([^']*)')/g,
  )) {
    const path = resolve(match[2] ?? match[3] ?? '')
    if (!path.startsWith('/api')) continue
    frontendCalls.set(
      `${match[1] === 'del' ? 'DELETE' : match[1].toUpperCase()} ${shape(path)}`,
      file,
    )
  }
  // Direct fetch('/api/...') — method defaults to GET unless specified nearby.
  for (const match of src.matchAll(/fetch\(\s*(?:`([^`]*)`|'([^']*)')/g)) {
    const path = resolve(match[1] ?? match[2] ?? '')
    if (!path.startsWith('/api')) continue
    frontendCalls.set(`GET ${shape(path)}`, file)
  }
}

// --- Compare ---------------------------------------------------------------
let failures = 0
for (const [key, file] of frontendCalls) {
  if (!serverRoutes.has(key)) {
    console.error(
      `Frontend calls ${key} (${file.replace(root, '')}) but the Rust server has no such route`,
    )
    failures++
  }
}
for (const [key, path] of serverRoutes) {
  if (!frontendCalls.has(key) && !SERVER_ONLY.has(`${key.split(' ')[0]} ${path}`)) {
    console.error(`Rust route ${key} (${path}) is never called by the frontend`)
    failures++
  }
}

console.log(
  `API contract: ${frontendCalls.size} frontend calls, ${serverRoutes.size} server routes, ${failures} mismatch(es)`,
)
process.exit(failures ? 1 : 0)
