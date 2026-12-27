import url from './fastexpr.wasm?url'

export interface TreeNode {
  kind: 'num' | 'str' | 'name' | 'call' | 'unary' | 'binary' | 'ternary' | 'assign' | 'seq'
  value: string
  args: TreeNode[]
  kwargs: { name: string; value: TreeNode }[]
  at?: number
}

export type Read = { tree: TreeNode } | { error: string; at: number }

const KINDS = ['num', 'str', 'name', 'op', 'comment', 'invalid'] as const

export type Token = [kind: (typeof KINDS)[number], from: number, to: number]

interface Core {
  memory: WebAssembly.Memory
  allocate: (length: number) => number
  release: (at: number, length: number) => void
  parse: (at: number, length: number, selection: number) => number
  render: (at: number, length: number, lines: number) => number
  tokens: (at: number, length: number) => number
}

// The parser ships as a prebuilt binary (see docs/fastexpr-wasm.md).
// If it cannot be fetched or instantiated, degrade instead of taking
// down every screen that imports this module: parse reports an error,
// tokens are empty (no highlighting), and write falls back to the
// bracketed rendering below.
async function loadCore(): Promise<Core | null> {
  try {
    const response = await fetch(url)
    if (!response.ok) throw new Error(`fastexpr.wasm: HTTP ${response.status}`)
    const { instance } = await WebAssembly.instantiate(await response.arrayBuffer())
    return instance.exports as unknown as Core
  } catch (error) {
    console.warn('FastExpr parser unavailable; expression tooling is degraded.', error)
    return null
  }
}

const core = await loadCore()
const encoder = new TextEncoder()
const decoder = new TextDecoder()

function call(fn: 'parse' | 'render' | 'tokens', text: string, flag = 0): ArrayBuffer {
  if (!core) throw new Error('FastExpr parser unavailable')
  const bytes = encoder.encode(text)
  const at = core.allocate(bytes.length)
  new Uint8Array(core.memory.buffer, at, bytes.length).set(bytes)
  const out = core[fn](at, bytes.length, flag)
  core.release(at, bytes.length)
  const length = new DataView(core.memory.buffer).getUint32(out, true)
  const answer = core.memory.buffer.slice(out + 4, out + 4 + length)
  core.release(out, length + 4)
  return answer
}

const json = (fn: 'parse' | 'render', text: string, flag: number): unknown =>
  JSON.parse(decoder.decode(call(fn, text, flag)))

const unavailable: Read = {
  error: 'FastExpr parser unavailable (fastexpr.wasm failed to load)',
  at: 0,
}

export const parse = (text: string): Read => (core ? (json('parse', text, 0) as Read) : unavailable)

export const parseSelection = (text: string): Read =>
  core ? (json('parse', text, 1) as Read) : unavailable

export function tokens(text: string): Token[] {
  if (!core) return []
  const words = new Uint32Array(call('tokens', text))
  const found: Token[] = []
  for (let i = 0; i < words.length; i += 3)
    found.push([
      KINDS[words[i] as number] ?? 'invalid',
      words[i + 1] as number,
      words[i + 2] as number,
    ])
  return found
}

function bracketed(node: TreeNode): string {
  const input = (i: number) => `(${bracketed(node.args[i] ?? HOLE)})`
  switch (node.kind) {
    case 'num':
    case 'str':
    case 'name':
      return node.value
    case 'call':
      return `${node.value}(${[
        ...node.args.map(bracketed),
        ...node.kwargs.map((k) => `${k.name}=${bracketed(k.value)}`),
      ].join(', ')})`
    case 'unary':
      return node.value + input(0)
    case 'binary':
      return `${input(0)} ${node.value} ${input(1)}`
    case 'ternary':
      return `${input(0)} ? ${input(1)} : ${input(2)}`
    case 'assign':
      return `${node.value} = ${bracketed(node.args[0] ?? HOLE)}`
    case 'seq':
      return node.args.map(bracketed).join(';\n')
  }
}

const HOLE: TreeNode = { kind: 'name', value: '...', args: [], kwargs: [] }

export function write(tree: TreeNode): string {
  const text = bracketed(tree)
  if (!core) return text
  const written = json('render', text, 1) as { text: string } | { error: string }
  return 'text' in written ? written.text : text
}
