<script setup lang="ts">
// A real Cartograph map, drawn abstractly and alive: the visualizer's last
// step ("A real project").
//
// The data is Cartograph's actual output for Flagsmith at 899aa38, exported
// from the browser explorer's API (docs/public/visualizer/flagsmith-map.json):
// every dot is a node, every line a proven relationship, and every position
// comes from Cartograph's own layout (directory clusters, ADR-0015),
// compressed toward the centre to fit the frame (see fit): directions and
// order are kept. Nothing is added. The colour groups are a presentation
// choice (file type and node kind), and the caption says so.
//
// Motion has a job: the map assembles from its centre so the eye finds the
// clusters, and small packets travel the real links to show that they carry
// requests and data. Hovering or choosing a part lights its neighbours. The
// map zooms (wheel, pinch, double-click, buttons) and pans (drag), and names
// more parts the closer you look. Under reduced motion it is drawn once,
// complete, and redrawn only on input. It draws only while on screen.

import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { withBase } from 'vitepress'

type Node = [x: number, y: number, group: number, test: number, label: string, kind: string, file: string]
type Edge = [source: number, target: number, kind: number]
interface MapData {
  repository: string
  commit: string
  files: number
  totals: { nodes: number; edges: number; refused: number }
  groups: string[]
  edgeKinds: string[]
  nodes: Node[]
  edges: Edge[]
}

/** The explorer's group colours, from the site palette. */
const GROUP_COLOR = ['#cd8dbd', '#f4f0e6', '#b7b39c', '#e9c6e1', '#f2dc7d']
/** Relationship colours: requests in the accent, data in khaki, storage in gold, calls quiet. */
const EDGE_RGB = ['205, 141, 189', '183, 179, 156', '242, 220, 125', '150, 150, 150']
const ZOOM_MIN = 1
const ZOOM_MAX = 10

const data = ref<MapData | null>(null)
const failed = ref(false)
const showTests = ref(false)
const hidden = ref<Set<number>>(new Set())
const hover = ref(-1)
const picked = ref(-1)
const reduced = ref(false)
const zoom = ref(1)

const host = ref<HTMLDivElement | null>(null)
const canvas = ref<HTMLCanvasElement | null>(null)
const tipPos = ref({ x: 0, y: 0 })
/** The map's size, for keeping the details card inside it. */
const hostSize = ref({ w: 0, h: 0 })
const tipStyle = computed(() => {
  const { x, y } = tipPos.value
  const { w, h } = hostSize.value
  // On a narrow map a floating card would cover what it describes: dock it.
  if (w < 480) return { left: '10px', right: '10px', bottom: '10px', top: 'auto', transform: 'none', maxWidth: 'none' }
  const left = x > w * 0.55
  return {
    left: `${x}px`,
    top: `${Math.min(Math.max(y, 70), Math.max(70, h - 70))}px`,
    transform: left ? 'translate(calc(-100% - 14px), -50%)' : 'translate(14px, -50%)',
    maxWidth: `${Math.max(160, Math.min(260, (left ? x : w - x) - 28))}px`,
  }
})

let ctx: CanvasRenderingContext2D | null = null
let W = 0
let H = 0
let dpr = 1
let frame = 0
let start = 0
let lastT = 0
let onScreen = true
let observer: ResizeObserver | null = null
let seen: IntersectionObserver | null = null

// The view: map coordinates to screen, as scale k and offset (tx, ty).
let k = 1
let tx = 0
let ty = 0

// Derived structure, rebuilt when the data or the filters change.
let degree: number[] = []
let neighbours: Set<number>[] = []
let visible: boolean[] = []
let base: { x: number; y: number }[] = [] // fitted positions at zoom 1
let appear: number[] = []
let visibleEdges: number[] = []
let ranked: number[] = [] // visible nodes, most connected first

type Packet = { e: number; t: number; speed: number }
let packets: Packet[] = []

const isVisible = (n: Node) => (showTests.value || !n[3]) && !hidden.value.has(n[2])

const groupCounts = computed(() => {
  const d = data.value
  if (!d) return []
  return d.groups.map((name, g) => ({
    name,
    g,
    count: d.nodes.filter((n) => n[2] === g && (showTests.value || !n[3])).length,
  }))
})
const testCount = computed(() => data.value?.nodes.filter((n) => n[3]).length ?? 0)
const shownCount = computed(() => {
  const d = data.value
  if (!d) return { nodes: 0, edges: 0 }
  const vis = d.nodes.map((n) => isVisible(n))
  return { nodes: vis.filter(Boolean).length, edges: d.edges.filter(([a, b]) => vis[a] && vis[b]).length }
})

const active = computed(() => (picked.value >= 0 ? picked.value : hover.value))
const detail = computed(() => {
  const d = data.value
  const i = active.value
  if (!d || i < 0) return null
  const n = d.nodes[i]
  let uses = 0
  let usedBy = 0
  for (const [a, b] of d.edges) {
    if (a === i) uses++
    if (b === i) usedBy++
  }
  return { name: n[4], group: d.groups[n[2]], kind: n[5], file: n[6], test: n[3] === 1, uses, usedBy }
})
const topHubs = ref<{ i: number; name: string }[]>([])

const sx = (i: number) => base[i].x * k + tx
const sy = (i: number) => base[i].y * k + ty

/** Rebuilds what is shown, where, and in what order it appears. */
function rebuild() {
  const d = data.value
  if (!d || !W) return
  const N = d.nodes.length
  degree = new Array(N).fill(0)
  neighbours = Array.from({ length: N }, () => new Set<number>())
  visible = d.nodes.map((n) => isVisible(n))
  visibleEdges = []
  d.edges.forEach(([a, b], e) => {
    if (!visible[a] || !visible[b]) return
    degree[a]++
    degree[b]++
    neighbours[a].add(b)
    neighbours[b].add(a)
    visibleEdges.push(e)
  })
  fit(d)
  const cx = W / 2
  const cy = H / 2
  const far = Math.hypot(W / 2, H / 2)
  appear = base.map((p) => 0.12 + 1.15 * (Math.hypot(p.x - cx, p.y - cy) / far))
  ranked = d.nodes.map((_, i) => i).filter((i) => visible[i]).sort((a, b) => degree[b] - degree[a])
  topHubs.value = ranked.slice(0, 6).map((i) => ({ i, name: d.nodes[i][4] }))
  packets = []
  resetView()
  start = performance.now()
}

/**
 * Fits the visible nodes to the canvas. Flagsmith's code sits in a few dense
 * directory clusters, so the raw layout is a small knot with a few far-out
 * parts. Each part's distance from the map's centre is replaced by its rank
 * among all distances (spread evenly over the disc), and the frame is filled
 * in both directions: every part keeps its direction and its order outward,
 * so the clusters and who sits next to whom are unchanged. Parts that share
 * one position (the tables, which have no file) fan out so each stays visible.
 */
function fit(d: MapData) {
  const shown = d.nodes.map((n, i) => ({ n, i })).filter(({ i }) => visible[i])
  const median = (xs: number[]) => {
    const v = [...xs].sort((a, b) => a - b)
    return v.length ? v[(v.length / 2) | 0] : 0
  }
  const mx = median(shown.map(({ n }) => n[0]))
  const my = median(shown.map(({ n }) => n[1]))
  const dist = shown.map(({ n, i }) => ({ i, r: Math.hypot(n[0] - mx, n[1] - my) })).sort((a, b) => a.r - b.r)
  const rank = new Map<number, number>()
  dist.forEach(({ i }, j) => rank.set(i, Math.sqrt((j + 0.5) / dist.length)))
  const shared = new Map<string, number>()
  const warped = d.nodes.map((n, i) => {
    if (!visible[i]) return { x: 0, y: 0 }
    const dx = n[0] - mx
    const dy = n[1] - my
    const r = Math.hypot(dx, dy)
    const rr = rank.get(i) ?? 0
    const key = `${n[0].toFixed(3)},${n[1].toFixed(3)}`
    const dup = shared.get(key) ?? 0
    shared.set(key, dup + 1)
    const fan = dup * 2.39996 // the golden angle
    const jitter = dup > 0 ? 0.012 * Math.sqrt(dup) : 0
    const ux = r === 0 ? 0 : dx / r
    const uy = r === 0 ? 0 : dy / r
    return { x: ux * rr + Math.cos(fan) * jitter, y: uy * rr + Math.sin(fan) * jitter }
  })
  let minX = Infinity, maxX = -Infinity, minY = Infinity, maxY = -Infinity
  shown.forEach(({ i }) => {
    const p = warped[i]
    minX = Math.min(minX, p.x); maxX = Math.max(maxX, p.x)
    minY = Math.min(minY, p.y); maxY = Math.max(maxY, p.y)
  })
  const padX = W * 0.07 + 18
  const padY = H * 0.08 + 16
  const fx = (W - 2 * padX) / Math.max(1e-6, maxX - minX)
  const fy = (H - 2 * padY) / Math.max(1e-6, maxY - minY)
  base = warped.map((p) => ({ x: padX + (p.x - minX) * fx, y: padY + (p.y - minY) * fy }))
}

const radius = (i: number) => {
  const d = data.value
  if (!d) return 2
  return (d.nodes[i][2] === 4 ? 2.6 : 1.7) + Math.min(7, Math.sqrt(degree[i]) * 0.85)
}

function draw(now: number) {
  const g = ctx
  const d = data.value
  if (!g || !d) return
  const t = (now - start) / 1000
  const still = reduced.value
  g.clearRect(0, 0, W, H)

  const focus = active.value
  const near = focus >= 0 ? neighbours[focus] : null
  // Dots grow a little as you zoom in, so a close look is a closer look.
  const grow = Math.sqrt(k)

  // Relationships, in batches: one path per colour and strength, so a
  // thousand links cost a handful of strokes.
  const batches = new Map<string, number[]>()
  const partial: number[] = []
  for (const e of visibleEdges) {
    const [a, b, kind] = d.edges[e]
    const ready = still ? 1 : Math.min(1, Math.max(0, (t - Math.max(appear[a], appear[b]) - 0.15) / 0.5))
    if (ready <= 0) continue
    if (ready < 1) {
      partial.push(e)
      continue
    }
    const strong = focus >= 0 && (a === focus || b === focus)
    const key = `${kind}:${focus < 0 ? 'rest' : strong ? 'on' : 'off'}`
    const list = batches.get(key)
    if (list) list.push(e)
    else batches.set(key, [e])
  }
  const alpha = { rest: 0.2, on: 0.85, off: 0.04 } as const
  for (const [key, list] of batches) {
    const [kind, state] = key.split(':') as [string, keyof typeof alpha]
    g.strokeStyle = `rgba(${EDGE_RGB[Number(kind)]}, ${alpha[state]})`
    g.lineWidth = state === 'on' ? 1.4 : 0.7
    g.beginPath()
    for (const e of list) {
      const [a, b] = d.edges[e]
      g.moveTo(sx(a), sy(a))
      g.lineTo(sx(b), sy(b))
    }
    g.stroke()
  }
  for (const e of partial) {
    const [a, b, kind] = d.edges[e]
    const ready = Math.min(1, Math.max(0, (t - Math.max(appear[a], appear[b]) - 0.15) / 0.5))
    g.strokeStyle = `rgba(${EDGE_RGB[kind]}, 0.2)`
    g.lineWidth = 0.7
    g.beginPath()
    g.moveTo(sx(a), sy(a))
    g.lineTo(sx(a) + (sx(b) - sx(a)) * ready, sy(a) + (sy(b) - sy(a)) * ready)
    g.stroke()
  }

  // Packets: requests and data travelling the real links.
  if (!still && t > 1.6 && visibleEdges.length > 0) {
    const want = Math.min(34, Math.max(8, Math.round(visibleEdges.length / 10)))
    while (packets.length < want) {
      packets.push({ e: visibleEdges[(Math.random() * visibleEdges.length) | 0], t: 0, speed: 0.35 + Math.random() * 0.45 })
    }
    const dt = Math.min(0.05, (now - lastT) / 1000)
    packets = packets.filter((p) => (p.t += dt * p.speed) < 1)
    for (const p of packets) {
      const [a, b, kind] = d.edges[p.e]
      if (focus >= 0 && a !== focus && b !== focus) continue
      const ease = p.t < 0.5 ? 2 * p.t * p.t : 1 - (-2 * p.t + 2) ** 2 / 2
      const x = sx(a) + (sx(b) - sx(a)) * ease
      const y = sy(a) + (sy(b) - sy(a)) * ease
      const fade = Math.sin(Math.PI * p.t)
      g.fillStyle = `rgba(${EDGE_RGB[kind]}, ${0.25 * fade})`
      g.beginPath(); g.arc(x, y, 4.2, 0, Math.PI * 2); g.fill()
      g.fillStyle = `rgba(${EDGE_RGB[kind]}, ${0.95 * fade})`
      g.beginPath(); g.arc(x, y, 1.6, 0, Math.PI * 2); g.fill()
    }
  }
  lastT = now

  // Parts, skipping any outside the view.
  for (let i = 0; i < d.nodes.length; i++) {
    if (!visible[i]) continue
    const x = sx(i)
    const y = sy(i)
    if (x < -20 || y < -20 || x > W + 20 || y > H + 20) continue
    const show = still ? 1 : Math.min(1, Math.max(0, (t - appear[i]) / 0.45))
    if (show <= 0) continue
    const pop = show < 1 ? 1 - (1 - show) ** 3 : 1
    const r = radius(i) * grow * pop
    const lit = focus < 0 || i === focus || near?.has(i)
    g.globalAlpha = (lit ? 1 : 0.16) * pop
    g.fillStyle = GROUP_COLOR[d.nodes[i][2]]
    g.beginPath(); g.arc(x, y, r, 0, Math.PI * 2); g.fill()
    if (i === focus) {
      g.strokeStyle = '#cd8dbd'
      g.lineWidth = 1.5
      g.beginPath(); g.arc(x, y, r + 5, 0, Math.PI * 2); g.stroke()
    }
  }
  g.globalAlpha = 1

  // Names: the most connected always, more as you zoom in, and the chosen
  // part with its neighbours; never two on top of each other.
  const inView = (i: number) => {
    const x = sx(i)
    const y = sy(i)
    return x > 0 && y > 0 && x < W && y < H
  }
  const budget = Math.round(7 * k * k)
  const named =
    focus >= 0
      ? [focus, ...[...(near ?? [])].sort((a, b) => degree[b] - degree[a]).slice(0, 8 + 4 * Math.round(k))]
      : ranked.filter(inView).slice(0, budget)
  g.font = '500 11px "Geist Mono Variable", ui-monospace, monospace'
  g.textBaseline = 'middle'
  // The zoom buttons' corner stays clear of names.
  const placed: { l: number; t: number; r: number; b: number }[] = [{ l: W - 132, t: 0, r: W, b: 48 }]
  for (const i of named) {
    if (!still && t < appear[i] + 0.4) continue
    const label = d.nodes[i][4]
    const text = label.length > 28 ? `${label.slice(0, 27)}…` : label
    const w = g.measureText(text).width
    const x = Math.min(W - w - 12, sx(i) + radius(i) * grow + 7)
    const y = sy(i)
    const box = { l: x - 5, t: y - 10, r: x + w + 5, b: y + 10 }
    if (i !== focus && placed.some((o) => box.l < o.r && box.r > o.l && box.t < o.b && box.b > o.t)) continue
    placed.push(box)
    g.fillStyle = 'rgba(34, 34, 34, 0.86)'
    g.fillRect(x - 4, y - 9, w + 8, 18)
    g.fillStyle = i === focus ? '#cd8dbd' : 'rgba(237, 223, 238, 0.92)'
    g.fillText(text, x, y + 0.5)
  }
}

function loop(now: number) {
  draw(now)
  frame = requestAnimationFrame(loop)
}
/** Animates while on screen and motion is welcome; otherwise draws once. */
function wake() {
  cancelAnimationFrame(frame)
  if (reduced.value || !onScreen || document.hidden) draw(performance.now())
  else frame = requestAnimationFrame(loop)
}
const redrawIfStill = () => {
  if (reduced.value || !onScreen) draw(performance.now())
}

function resize() {
  const c = canvas.value
  const h = host.value
  if (!c || !h) return
  dpr = Math.min(window.devicePixelRatio || 1, 2)
  W = h.clientWidth
  H = h.clientHeight
  hostSize.value = { w: W, h: H }
  c.width = Math.round(W * dpr)
  c.height = Math.round(H * dpr)
  ctx = c.getContext('2d')
  ctx?.setTransform(dpr, 0, 0, dpr, 0, 0)
  rebuild()
  wake()
}

// ── The view: zoom and pan ─────────────────────────────────────────────
function resetView() {
  k = 1
  tx = 0
  ty = 0
  zoom.value = 1
}
/** Zooms by `f` about a screen point, keeping that point still. */
function zoomAt(f: number, x: number, y: number) {
  const next = Math.min(ZOOM_MAX, Math.max(ZOOM_MIN, k * f))
  const real = next / k
  tx = x - (x - tx) * real
  ty = y - (y - ty) * real
  k = next
  if (k === 1) {
    tx = 0
    ty = 0
  }
  clampPan()
  zoom.value = k
  if (picked.value >= 0) tipPos.value = { x: sx(picked.value), y: sy(picked.value) }
  redrawIfStill()
}
/** Keeps at least part of the map in view. */
function clampPan() {
  const m = 0.25
  tx = Math.min(W * (1 - m), Math.max(W * m - W * k, tx))
  ty = Math.min(H * (1 - m), Math.max(H * m - H * k, ty))
}
const zoomIn = () => zoomAt(1.6, W / 2, H / 2)
const zoomOut = () => zoomAt(1 / 1.6, W / 2, H / 2)
function zoomFit() {
  resetView()
  if (picked.value >= 0) tipPos.value = { x: sx(picked.value), y: sy(picked.value) }
  redrawIfStill()
}

/** The part under a screen point, within a few pixels; -1 for none. */
function nearest(x: number, y: number) {
  let best = -1
  let bestD = 14 * 14
  for (let i = 0; i < base.length; i++) {
    if (!visible[i]) continue
    const dd = (sx(i) - x) ** 2 + (sy(i) - y) ** 2
    if (dd < bestD) {
      bestD = dd
      best = i
    }
  }
  return best
}

const pointers = new Map<number, { x: number; y: number }>()
let dragFrom: { x: number; y: number; tx: number; ty: number } | null = null
let moved = 0
let pinch: { d: number; k: number } | null = null

const local = (e: PointerEvent | MouseEvent | WheelEvent) => {
  const r = canvas.value?.getBoundingClientRect()
  return r ? { x: e.clientX - r.left, y: e.clientY - r.top } : { x: 0, y: 0 }
}

function onDown(e: PointerEvent) {
  canvas.value?.setPointerCapture(e.pointerId)
  const p = local(e)
  pointers.set(e.pointerId, p)
  moved = 0
  if (pointers.size === 1) dragFrom = { ...p, tx, ty }
  if (pointers.size === 2) {
    const [a, b] = [...pointers.values()]
    pinch = { d: Math.hypot(a.x - b.x, a.y - b.y), k }
    dragFrom = null
  }
}
function onMove(e: PointerEvent) {
  const p = local(e)
  if (pointers.has(e.pointerId)) pointers.set(e.pointerId, p)
  if (pinch && pointers.size === 2) {
    const [a, b] = [...pointers.values()]
    const d = Math.hypot(a.x - b.x, a.y - b.y)
    zoomAt((pinch.k * (d / pinch.d)) / k, (a.x + b.x) / 2, (a.y + b.y) / 2)
    moved = 99
    return
  }
  if (dragFrom && pointers.size === 1) {
    const dx = p.x - dragFrom.x
    const dy = p.y - dragFrom.y
    moved = Math.max(moved, Math.hypot(dx, dy))
    if (moved > 4 && k > 1) {
      tx = dragFrom.tx + dx
      ty = dragFrom.ty + dy
      clampPan()
      if (picked.value >= 0) tipPos.value = { x: sx(picked.value), y: sy(picked.value) }
      redrawIfStill()
      return
    }
  }
  if (pointers.size === 0) {
    hover.value = nearest(p.x, p.y)
    tipPos.value = p
    redrawIfStill()
  }
}
function onUp(e: PointerEvent) {
  pointers.delete(e.pointerId)
  if (pointers.size < 2) pinch = null
  if (pointers.size === 0) {
    const wasClick = moved <= 4
    dragFrom = null
    if (wasClick) {
      const p = local(e)
      const i = nearest(p.x, p.y)
      picked.value = i === picked.value ? -1 : i
      if (i >= 0) tipPos.value = { x: sx(i), y: sy(i) }
      redrawIfStill()
    }
  }
}
function onLeave() {
  if (pointers.size) return
  hover.value = -1
  redrawIfStill()
}
function onWheel(e: WheelEvent) {
  e.preventDefault()
  const p = local(e)
  zoomAt(Math.exp(-e.deltaY * 0.0015), p.x, p.y)
}
function onDouble(e: MouseEvent) {
  const p = local(e)
  zoomAt(2, p.x, p.y)
}

function pick(i: number) {
  picked.value = picked.value === i ? -1 : i
  if (i >= 0) tipPos.value = { x: sx(i), y: sy(i) }
  redrawIfStill()
}
function toggleGroup(g: number) {
  const next = new Set(hidden.value)
  if (next.has(g)) next.delete(g)
  else next.add(g)
  hidden.value = next
}
function replay() {
  picked.value = -1
  rebuild()
  wake()
}

watch([showTests, hidden], () => {
  picked.value = -1
  hover.value = -1
  rebuild()
  wake()
})
const onVisibility = () => wake()

onMounted(async () => {
  reduced.value = window.matchMedia('(prefers-reduced-motion: reduce)').matches
  try {
    const res = await fetch(withBase('/visualizer/flagsmith-map.json'))
    if (!res.ok) throw new Error(String(res.status))
    data.value = (await res.json()) as MapData
  } catch {
    failed.value = true
    return
  }
  if (host.value) {
    observer = new ResizeObserver(resize)
    observer.observe(host.value)
    seen = new IntersectionObserver(([entry]) => {
      onScreen = entry?.isIntersecting ?? true
      wake()
    })
    seen.observe(host.value)
  }
  canvas.value?.addEventListener('wheel', onWheel, { passive: false })
  document.addEventListener('visibilitychange', onVisibility)
  resize()
})
onBeforeUnmount(() => {
  cancelAnimationFrame(frame)
  observer?.disconnect()
  seen?.disconnect()
  canvas.value?.removeEventListener('wheel', onWheel)
  document.removeEventListener('visibilitychange', onVisibility)
})

const n = (v: number) => v.toLocaleString('en-GB')
</script>

<template>
  <div class="cm">
    <div class="cm-stage">
      <div ref="host" class="cm-host" :class="{ 'is-zoomed': zoom > 1 }">
        <canvas
          ref="canvas"
          role="img"
          :aria-label="data ? `Cartograph's map of ${data.repository}: ${n(shownCount.nodes)} parts and ${n(shownCount.edges)} proven links shown.` : 'Loading the map'"
          @pointerdown="onDown"
          @pointermove="onMove"
          @pointerup="onUp"
          @pointercancel="onUp"
          @pointerleave="onLeave"
          @dblclick="onDouble"
        />
        <p v-if="!data && !failed" class="cm-state">Loading the map…</p>
        <p v-if="failed" class="cm-state">The map could not be loaded.</p>
        <div v-if="data" class="cm-zoom" role="group" aria-label="Zoom">
          <button type="button" aria-label="Zoom in" :disabled="zoom >= 10" @click="zoomIn">+</button>
          <button type="button" aria-label="Zoom out" :disabled="zoom <= 1" @click="zoomOut">−</button>
          <button type="button" class="cm-fit" :disabled="zoom <= 1" @click="zoomFit">Fit</button>
        </div>
        <div v-if="detail" class="cm-tip" :class="{ 'is-pinned': picked >= 0 }" :style="tipStyle">
          <span class="cm-tip-group">{{ detail.group }}{{ detail.test ? ' (test)' : '' }}</span>
          <strong>{{ detail.name }}</strong>
          <span v-if="detail.file" class="cm-tip-file">{{ detail.file }}</span>
          <span class="cm-tip-links">Uses {{ detail.uses }} · used by {{ detail.usedBy }}</span>
        </div>
      </div>

      <aside v-if="data" class="cm-side">
        <p class="cm-figure">
          <strong>{{ n(shownCount.nodes) }}</strong> parts <span>and</span> <strong>{{ n(shownCount.edges) }}</strong> proven links shown
        </p>
        <ul class="cm-legend" aria-label="Parts of the system">
          <li v-for="grp in groupCounts" :key="grp.g">
            <button type="button" :aria-pressed="!hidden.has(grp.g)" :class="{ 'is-off': hidden.has(grp.g) }" @click="toggleGroup(grp.g)">
              <i :style="{ background: GROUP_COLOR[grp.g] }" aria-hidden="true" />
              <span>{{ grp.name }}</span>
              <em>{{ n(grp.count) }}</em>
            </button>
          </li>
        </ul>
        <div class="cm-controls">
          <label class="cm-tests">
            <input v-model="showTests" type="checkbox" />
            Show automated tests <em>{{ n(testCount) }}</em>
          </label>
          <div v-if="topHubs.length" class="cm-hubs">
            <p>Most connected</p>
            <div>
              <button
                v-for="h in topHubs"
                :key="h.i"
                type="button"
                :class="{ 'is-on': picked === h.i }"
                :aria-pressed="picked === h.i"
                @click="pick(h.i)"
              >
                {{ h.name }}
              </button>
            </div>
          </div>
          <button type="button" class="cm-replay" @click="replay">Replay</button>
        </div>
      </aside>
    </div>
    <p v-if="data" class="cm-caption">
      Cartograph’s real map of {{ data.repository }} (open source, commit {{ data.commit }}): {{ n(data.files) }} files,
      {{ n(data.totals.nodes) }} parts, {{ n(data.totals.edges) }} proven links. Positions come from Cartograph’s own
      layout, drawn to fit; colours group code by file type. Scroll or pinch to zoom, drag to move, and hover or pick any dot.
    </p>
  </div>
</template>

<style scoped>
.cm { display: grid; gap: 12px; }
.cm-stage { display: grid; grid-template-columns: minmax(0, 1fr) 250px; gap: 18px; }
.cm-host {
  position: relative; height: clamp(360px, 56vh, 620px); border-radius: 14px; overflow: hidden;
  border: 1px solid rgba(237, 223, 238, 0.1);
  /* A faint dot field, like the site's halftone panels. */
  background:
    radial-gradient(rgba(237, 223, 238, 0.07) 1px, transparent 1.4px) 0 0 / 18px 18px,
    #1c1c1c;
}
canvas { display: block; width: 100%; height: 100%; cursor: crosshair; touch-action: none; }
.cm-host.is-zoomed canvas { cursor: grab; }
.cm-host.is-zoomed canvas:active { cursor: grabbing; }
.cm-state { position: absolute; inset: 0; display: grid; place-items: center; margin: 0; color: rgba(237, 223, 238, 0.6); }

.cm-zoom { position: absolute; top: 10px; right: 10px; z-index: 3; display: flex; gap: 4px; }
.cm-zoom button {
  min-width: 30px; height: 30px; padding: 0 8px; border: 1px solid rgba(237, 223, 238, 0.25); border-radius: 6px;
  background: rgba(34, 34, 34, 0.9); color: #eddfee; font: 500 15px/1 'Geist Mono Variable', ui-monospace, monospace;
  cursor: pointer; transition: border-color 0.2s, color 0.2s;
}
.cm-zoom .cm-fit { font-size: 11px; letter-spacing: 0.06em; text-transform: uppercase; }
.cm-zoom button:hover:not(:disabled) { border-color: #cd8dbd; color: #cd8dbd; }
.cm-zoom button:disabled { opacity: 0.35; cursor: default; }

.cm-tip {
  position: absolute; z-index: 2; display: grid; gap: 3px; padding: 10px 12px; pointer-events: none;
  background: #222222; border: 1px solid rgba(205, 141, 189, 0.55); border-radius: 8px;
  font-size: 13px; line-height: 1.35; color: #eddfee;
  box-shadow: 0 12px 30px rgba(0, 0, 0, 0.45);
}
.cm-tip.is-pinned { border-color: #cd8dbd; }
.cm-tip strong { font: 500 14px 'Geist Mono Variable', ui-monospace, monospace; overflow-wrap: anywhere; }
.cm-tip-group { font: 500 10.5px 'Geist Mono Variable', ui-monospace, monospace; letter-spacing: 0.06em; text-transform: uppercase; color: #cd8dbd; }
.cm-tip-file { color: rgba(237, 223, 238, 0.6); font-size: 12px; overflow-wrap: anywhere; }
.cm-tip-links { color: rgba(237, 223, 238, 0.8); font-size: 12.5px; }

.cm-side { display: grid; align-content: start; gap: 16px; }
.cm-controls { display: grid; align-content: start; gap: 16px; }
.cm-figure { margin: 0; color: rgba(237, 223, 238, 0.7); font-size: 14px; line-height: 1.5; }
.cm-figure strong { display: inline; color: #eddfee; font: 500 22px/1 'Geist Variable', ui-sans-serif, sans-serif; letter-spacing: -0.02em; }
.cm-figure span { color: rgba(237, 223, 238, 0.5); }
.cm-legend { list-style: none; margin: 0; padding: 0; display: grid; gap: 2px; }
.cm-legend button {
  display: grid; grid-template-columns: 12px 1fr auto; align-items: center; gap: 10px; width: 100%;
  padding: 6px 8px; border: 0; border-radius: 6px; background: transparent; color: #eddfee;
  font: 14px 'Geist Variable', ui-sans-serif, sans-serif; text-align: left; cursor: pointer;
  transition: background 0.2s, opacity 0.2s;
}
.cm-legend button:hover { background: rgba(237, 223, 238, 0.06); }
.cm-legend button.is-off { opacity: 0.4; }
.cm-legend i { width: 10px; height: 10px; border-radius: 50%; }
.cm-legend em, .cm-tests em { font: 500 12px 'Geist Mono Variable', ui-monospace, monospace; font-style: normal; color: rgba(237, 223, 238, 0.5); }
.cm-tests { display: flex; align-items: center; gap: 8px; color: rgba(237, 223, 238, 0.85); font-size: 14px; cursor: pointer; }
.cm-tests input { accent-color: #cd8dbd; }
.cm-hubs p { margin: 0 0 8px; font: 500 10.5px 'Geist Mono Variable', ui-monospace, monospace; letter-spacing: 0.08em; text-transform: uppercase; color: rgba(237, 223, 238, 0.5); }
.cm-hubs div { display: flex; flex-wrap: wrap; gap: 6px; }
.cm-hubs button, .cm-replay {
  padding: 5px 9px; border: 1px solid rgba(237, 223, 238, 0.25); border-radius: 999px; background: transparent; color: #eddfee;
  font: 12px 'Geist Mono Variable', ui-monospace, monospace; cursor: pointer; transition: border-color 0.2s, background 0.2s;
}
.cm-hubs button:hover, .cm-hubs button.is-on { border-color: #cd8dbd; background: rgba(205, 141, 189, 0.16); }
.cm-replay { justify-self: start; text-transform: uppercase; letter-spacing: 0.06em; font-size: 11px; padding: 7px 12px; border-radius: 6px; }
.cm-replay:hover { border-color: #cd8dbd; color: #cd8dbd; }
:is(.cm-legend button, .cm-hubs button, .cm-replay, .cm-zoom button):focus-visible { outline: 2px solid #cd8dbd; outline-offset: 2px; }
.cm-caption { margin: 0; max-width: 90ch; color: rgba(237, 223, 238, 0.5); font-size: 13px; line-height: 1.5; }

@container (max-width: 860px) {
  .cm-stage { grid-template-columns: minmax(0, 1fr); }
  .cm-side { grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); gap: 16px 28px; }
  .cm-figure { grid-column: 1 / -1; }
}
@container (max-width: 520px) {
  .cm-side { grid-template-columns: minmax(0, 1fr); }
  .cm-host { height: 420px; }
}
</style>
