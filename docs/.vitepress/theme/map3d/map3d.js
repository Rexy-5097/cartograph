// Cartograph's map in 2.5D: the website's real-project map and cartograph-tui's
// browser map share this one module.
//
// What is drawn is Cartograph's output and nothing else: every dot is a part
// the engine found, every line a link it proved, and every dot's position on
// its floor is the one Cartograph's own layout gives it (ADR-0015), spread to
// fit the frame the same way the 2D map does (each part keeps its direction
// and its order outward from the centre). The floors are a presentation
// choice, like the colours: one floor per part of the stack (screens, API,
// server code, data), so a request's path reads top to bottom. "Flat" folds
// the floors back into the 2D map.
//
// Getting around: drag to turn, right-drag (or Shift+drag) to move, scroll or
// pinch to zoom. Click a part to fly to it and list what it uses and what uses
// it; click a name in those lists to go on, and Back to return. Search by
// name, or browse folders in the explorer, as Graphify's tree view does.
//
// `createMap3D(host, data, options)` builds everything inside `host`; data is
// the website map's format (docs/public/visualizer/flagsmith-map.json).

import * as THREE from 'three'
import { OrbitControls } from 'three/addons/controls/OrbitControls.js'

export const GROUP_COLOR = ['#cd8dbd', '#f4f0e6', '#b7b39c', '#e9c6e1', '#f2dc7d']
const EDGE_COLOR = ['#cd8dbd', '#8fc1e3', '#f2dc7d', '#8a8a8a']
const EDGE_NAME = ['Web request', 'Uses data', 'Stored in table', 'Calls']
/** The floors, top to bottom: the path of a request through a stack. */
const FLOORS = [
  { name: 'Screens and UI', groups: [0] },
  { name: 'API endpoints', groups: [1] },
  { name: 'Server code', groups: [2, 3] },
  { name: 'Database tables', groups: [4] },
]
const floorOf = (g) => (g === 0 ? 0 : g === 1 ? 1 : g === 4 ? 3 : 2)
const SPAN = 50 // half the width of a floor, in scene units
const GAP = 30 // distance between floors when stacked
const TEST = /(^|\/)(tests?|__tests__|e2e|testing)\/|(^|\/)test_[^/]*\.py$|_tests?\.py$|(^|\/)conftest\.py$|\.(test|spec)\.[jt]sx?$/i

const CSS = `
.m3{position:relative;display:grid;grid-template-columns:minmax(0,1fr) 300px;gap:0;height:100%;min-height:420px;
  background:#161616;color:#eddfee;font:14px/1.45 var(--m3-sans,"Geist Variable","Segoe UI",system-ui,sans-serif);
  border:1px solid rgba(237,223,238,.1);border-radius:14px;overflow:hidden;--m3-mono:"Geist Mono Variable","Cascadia Mono",ui-monospace,Consolas,monospace}
.m3 *{box-sizing:border-box}
.m3-stage{position:relative;min-width:0;min-height:0;overflow:hidden;
  background:radial-gradient(ellipse at 50% 40%,#232026 0%,#1a1a1a 55%,#151515 100%)}
.m3-stage canvas{display:block;width:100%;height:100%;touch-action:none;cursor:grab}
.m3-stage canvas:active{cursor:grabbing}
.m3-stage.is-over canvas{cursor:pointer}
.m3-labels{position:absolute;inset:0;pointer-events:none;overflow:hidden}
.m3-label{position:absolute;left:0;top:0;padding:1px 6px;border-radius:4px;white-space:nowrap;
  font:500 11px var(--m3-mono);background:rgba(28,28,28,.86);color:rgba(237,223,238,.92);pointer-events:auto;cursor:pointer;
  transform-origin:0 50%;will-change:transform}
.m3-label:hover{color:#cd8dbd}
.m3-label.is-focus{color:#1c1c1c;background:#cd8dbd;font-weight:600}
.m3-label.is-floor{font:600 10.5px var(--m3-mono);letter-spacing:.08em;text-transform:uppercase;background:transparent;
  color:rgba(237,223,238,.55);pointer-events:none;padding:0}
.m3-label.is-area{font:500 11px var(--m3-mono);background:rgba(22,22,22,.55);color:rgba(237,223,238,.62);pointer-events:none;letter-spacing:.02em}
.m3-tools{position:absolute;top:10px;left:10px;display:flex;gap:4px;z-index:3;flex-wrap:wrap}
.m3-tools button,.m3-side button.m3-btn{height:30px;min-width:30px;padding:0 10px;border:1px solid rgba(237,223,238,.22);border-radius:6px;
  background:rgba(30,30,30,.9);color:#eddfee;font:500 12px var(--m3-mono);cursor:pointer;transition:border-color .2s,color .2s}
.m3-tools button:hover,.m3-side button.m3-btn:hover{border-color:#cd8dbd;color:#cd8dbd}
.m3-tools button[aria-pressed=true]{border-color:#cd8dbd;background:rgba(205,141,189,.16)}
.m3-tools button:disabled,.m3-side button.m3-btn:disabled{opacity:.35;cursor:default;border-color:rgba(237,223,238,.22);color:#eddfee}
.m3-tip{position:absolute;z-index:4;max-width:280px;padding:9px 11px;border:1px solid rgba(205,141,189,.55);border-radius:8px;
  background:#222;box-shadow:0 12px 30px rgba(0,0,0,.45);pointer-events:none;font-size:12.5px;line-height:1.35}
.m3-tip[hidden]{display:none}
.m3-tip b{display:block;font:500 13.5px var(--m3-mono);overflow-wrap:anywhere}
.m3-tip i{display:block;font:500 10px var(--m3-mono);font-style:normal;letter-spacing:.07em;text-transform:uppercase;color:#cd8dbd}
.m3-tip span{display:block;color:rgba(237,223,238,.6);overflow-wrap:anywhere}
.m3-help{position:absolute;left:10px;bottom:10px;z-index:3;max-width:min(520px,calc(100% - 20px));padding:10px 12px;border-radius:8px;
  background:rgba(28,28,28,.92);border:1px solid rgba(237,223,238,.14);font-size:12.5px;color:rgba(237,223,238,.8)}
.m3-help[hidden]{display:none}
.m3-help kbd{font:500 11px var(--m3-mono);padding:0 4px;border:1px solid rgba(237,223,238,.25);border-radius:3px;color:#eddfee}
.m3-side{display:flex;flex-direction:column;gap:14px;min-height:0;overflow-y:auto;overflow-x:hidden;padding:14px;
  border-left:1px solid rgba(237,223,238,.1);background:#1b1b1b}
.m3-h{margin:0 0 6px;font:500 10.5px var(--m3-mono);letter-spacing:.08em;text-transform:uppercase;color:rgba(237,223,238,.66)}
.m3-search{position:relative}
.m3-search input{width:100%;padding:8px 10px;border:1px solid rgba(237,223,238,.25);border-radius:8px;background:#222;color:#eddfee;
  font:13px var(--m3-mono);outline:none}
.m3-search input:focus{border-color:#cd8dbd}
.m3-hits{list-style:none;margin:4px 0 0;padding:4px;border:1px solid rgba(237,223,238,.15);border-radius:8px;background:#222}
.m3-hits[hidden]{display:none}
.m3-row{display:flex;align-items:center;gap:8px;width:100%;padding:5px 6px;border:0;border-radius:5px;background:transparent;color:#eddfee;
  font:12.5px var(--m3-mono);text-align:left;cursor:pointer;min-width:0}
.m3-row:hover,.m3-row.is-active{background:rgba(205,141,189,.14)}
.m3-row .m3-name{flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.m3-row em{font-style:normal;color:rgba(237,223,238,.64);font-size:11px;white-space:nowrap}
.m3-dot{flex:none;width:9px;height:9px;border-radius:50%}
.m3-figure{margin:0;color:rgba(237,223,238,.7)}
.m3-figure b{color:#eddfee;font:500 20px/1 var(--m3-sans,"Geist Variable",system-ui,sans-serif);letter-spacing:-.02em}
.m3-legend{display:grid;gap:1px}
.m3-legend .m3-row.is-off{opacity:.62}
.m3-legend .m3-row.is-off .m3-name{text-decoration:line-through}
.m3-legend .m3-row.is-off .m3-dot{background:transparent!important;box-shadow:inset 0 0 0 1.5px rgba(237,223,238,.6)}
.m3-kinds{display:flex;flex-wrap:wrap;gap:4px 12px;font-size:12px;color:rgba(237,223,238,.7)}
.m3-kinds span{display:inline-flex;align-items:center;gap:6px}
.m3-kinds i{display:inline-block;width:14px;height:2px;border-radius:1px}
.m3-check{display:flex;align-items:center;gap:8px;font-size:13px;color:rgba(237,223,238,.85);cursor:pointer}
.m3-check input{accent-color:#cd8dbd}
.m3-check em{font:500 11px var(--m3-mono);font-style:normal;color:rgba(237,223,238,.64)}
.m3-card{display:grid;gap:8px;padding:11px;border:1px solid rgba(205,141,189,.45);border-radius:10px;background:#222}
.m3-card[hidden]{display:none}
.m3-card-top{display:flex;align-items:flex-start;gap:8px}
.m3-card-top b{flex:1;min-width:0;font:500 15px var(--m3-mono);overflow-wrap:anywhere}
.m3-card small{display:block;color:rgba(237,223,238,.66);font-size:12px;overflow-wrap:anywhere}
.m3-card .m3-h{margin:4px 0 2px}
.m3-list{display:grid;gap:1px;max-height:220px;overflow-y:auto}
.m3-note{margin:0;padding:9px 11px;border:1px solid rgba(242,220,125,.35);border-radius:8px;background:rgba(242,220,125,.06);
  color:rgba(237,223,238,.85);font-size:12.5px}
.m3-note[hidden]{display:none}
.m3-tree details{margin-left:10px}
.m3-tree>details{margin-left:0}
.m3-tree summary{display:flex;align-items:center;gap:6px;padding:3px 4px;border-radius:5px;cursor:pointer;list-style:none;
  font:12.5px var(--m3-mono);color:rgba(237,223,238,.85);min-width:0}
.m3-tree summary::-webkit-details-marker{display:none}
.m3-tree summary::before{content:'▸';flex:none;color:rgba(237,223,238,.4);transition:transform .15s}
.m3-tree details[open]>summary::before{transform:rotate(90deg)}
.m3-tree summary:hover{background:rgba(237,223,238,.06)}
.m3-tree summary .m3-name{flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.m3-tree summary em{font-style:normal;font-size:11px;color:rgba(237,223,238,.64)}
.m3-tree .m3-row{margin-left:14px;width:calc(100% - 14px)}
.m3-empty{position:absolute;inset:0;display:grid;place-items:center;padding:24px;text-align:center;color:rgba(237,223,238,.65)}
:is(.m3 button,.m3 summary,.m3 input,.m3 b[tabindex]):focus-visible{outline:2px solid #cd8dbd;outline-offset:2px}
.m3-stage canvas:focus-visible{outline:2px solid #cd8dbd;outline-offset:-2px}
.m3-sr{position:absolute;width:1px;height:1px;margin:0;overflow:hidden;clip-path:inset(50%);white-space:nowrap}
@media (max-width:760px){
  .m3{grid-template-columns:minmax(0,1fr);grid-template-rows:minmax(360px,62vh) auto;height:auto}
  .m3-side{border-left:0;border-top:1px solid rgba(237,223,238,.1);max-height:none}
}
`

const fmt = (v) => v.toLocaleString('en-GB')
const el = (tag, cls, text) => {
  const e = document.createElement(tag)
  if (cls) e.className = cls
  if (text !== undefined) e.textContent = text
  return e
}

/** Spreads the layout to fit, as the 2D map does: ranks for distances, directions kept. */
function fit(nodes, visible) {
  const shown = nodes.map((n, i) => i).filter((i) => visible[i])
  const median = (xs) => {
    const v = [...xs].sort((a, b) => a - b)
    return v.length ? v[(v.length / 2) | 0] : 0
  }
  const mx = median(shown.map((i) => nodes[i][0]))
  const my = median(shown.map((i) => nodes[i][1]))
  const dist = shown.map((i) => ({ i, r: Math.hypot(nodes[i][0] - mx, nodes[i][1] - my) })).sort((a, b) => a.r - b.r)
  const rank = new Map()
  dist.forEach(({ i }, j) => rank.set(i, Math.sqrt((j + 0.5) / Math.max(1, dist.length))))
  // Parts on one floor that share a position are counted here and fanned out in `separate`.
  const shared = new Map()
  const out = nodes.map((n, i) => {
    if (!visible[i]) return { x: 0, z: 0, dup: 0 }
    const dx = n[0] - mx
    const dy = n[1] - my
    const r = Math.hypot(dx, dy)
    const key = `${floorOf(n[2])}:${n[0].toFixed(3)},${n[1].toFixed(3)}`
    const dup = shared.get(key) ?? 0
    shared.set(key, dup + 1)
    const rr = rank.get(i) ?? 0
    return { x: (r ? dx / r : 0) * rr, z: (r ? dy / r : 0) * rr, dup }
  })
  // Nothing shown (every group hidden): nothing to spread.
  if (!shown.length) return out.map(() => ({ x: 0, z: 0, dup: 0 }))
  let x0 = Infinity, x1 = -Infinity, z0 = Infinity, z1 = -Infinity
  for (const i of shown) {
    x0 = Math.min(x0, out[i].x); x1 = Math.max(x1, out[i].x)
    z0 = Math.min(z0, out[i].z); z1 = Math.max(z1, out[i].z)
  }
  const s = (2 * SPAN * 0.92) / Math.max(1e-6, x1 - x0, z1 - z0)
  const cx = (x0 + x1) / 2
  const cz = (z0 + z1) / 2
  return out.map((p) => ({ x: (p.x - cx) * s, z: (p.z - cz) * s, dup: p.dup }))
}

/** The folder a file belongs to for the explorer: two levels below the folder all files share. */
function areaNamer(files) {
  const dirs = files.map((f) => f.split('/').slice(0, -1))
  let common = dirs[0] ?? []
  for (const d of dirs) {
    let k = 0
    while (k < common.length && k < d.length && common[k] === d[k]) k++
    common = common.slice(0, k)
  }
  return (file) => {
    if (!file) return '(no file: tables)'
    const d = file.split('/').slice(0, -1).slice(common.length)
    const head = [...common, ...d.slice(0, 2)].join('/')
    return head || '(top level)'
  }
}

/**
 * Builds the map inside `host`. Returns `{ find, setMotion, destroy }`.
 * options: `{ focus?: string, note?: string, still?: boolean, scrollZoom?: 'always' | 'click' }`.
 */
export function createMap3D(host, data, options = {}) {
  if (!document.getElementById('m3-style')) {
    const style = el('style')
    style.id = 'm3-style'
    style.textContent = CSS
    document.head.append(style)
  }
  const reduced = matchMedia('(prefers-reduced-motion: reduce)').matches
  let still = !!options.still // no travelling packets (the page's Pause motion); setMotion changes it
  let userPaused = false // the map's own pause button
  // On a page that scrolls (the home page), the wheel zooms only once you have clicked into the map, and only while the pointer stays on it.
  const clickToZoom = options.scrollZoom === 'click'
  const N = data.nodes.length
  const filePath = (i) => (data.nodes[i][6] || '').replace(/:\d+$/, '')
  const isTest = (i) => data.nodes[i][3] === 1 || TEST.test(filePath(i))

  // ── State ──
  const state = {
    tests: !!data.testsFirst,
    hidden: new Set(),
    focus: -1,
    hover: -1,
    history: [],
    stacked: true,
    gap: reduced ? GAP : 0, // the floors unfold on arrival
  }

  // ── DOM ──
  const root = el('div', 'm3')
  const stage = el('div', 'm3-stage')
  const side = el('aside', 'm3-side')
  side.setAttribute('aria-label', 'Map controls and details')
  root.append(stage, side)
  host.replaceChildren(root)

  const renderer = new THREE.WebGLRenderer({ antialias: true, alpha: true })
  renderer.setPixelRatio(Math.min(devicePixelRatio || 1, 2))
  const canvas = renderer.domElement
  canvas.setAttribute('role', 'img')
  // Focusable, so the shortcuts work once you click or tab into the map (and only then).
  canvas.tabIndex = 0
  stage.append(canvas)
  /** Timers to clear on destroy. */
  const timers = new Set()
  const later = (fn, ms) => {
    const t = setTimeout(() => {
      timers.delete(t)
      fn()
    }, ms)
    timers.add(t)
  }
  const labelsLayer = el('div', 'm3-labels')
  const tip = el('div', 'm3-tip')
  tip.hidden = true
  const tools = el('div', 'm3-tools')
  tools.setAttribute('role', 'toolbar')
  tools.setAttribute('aria-label', 'View')
  const help = el('div', 'm3-help')
  help.innerHTML =
    '<b>Getting around.</b> Drag to turn · right-drag or <kbd>Shift</kbd>+drag to move · ' + (clickToZoom ? 'click the map, then scroll to zoom' : 'scroll or pinch to zoom') + ' · click a dot to go to it · ' +
    '<kbd>/</kbd> search · <kbd>F</kbd> fit · <kbd>T</kbd> stacked or flat · <kbd>Backspace</kbd> back · <kbd>Esc</kbd> clear.'
  help.hidden = true
  stage.append(labelsLayer, tip, tools, help)

  const tool = (text, label, onClick) => {
    const b = el('button', '', text)
    b.type = 'button'
    b.setAttribute('aria-label', label)
    b.title = label
    b.onclick = onClick
    tools.append(b)
    return b
  }

  // ── Scene ──
  const scene = new THREE.Scene()
  const camera = new THREE.PerspectiveCamera(40, 1, 0.5, 2000)
  const controls = new OrbitControls(camera, canvas)
  controls.enableDamping = !reduced
  controls.dampingFactor = 0.08
  controls.screenSpacePanning = true
  controls.minDistance = 12
  controls.maxDistance = 420
  controls.maxPolarAngle = Math.PI * 0.495
  controls.enableZoom = !clickToZoom
  // In click mode a finger dragging up or down scrolls the page until the map is tapped.
  // (Set after the controls, which make it 'none' when they attach.)
  if (clickToZoom) canvas.style.touchAction = 'pan-y'
  scene.add(new THREE.AmbientLight(0xffffff, 1.9))
  // The light travels with the camera, so every dot is lit from where you stand.
  const sun = new THREE.DirectionalLight(0xffffff, 1.3)
  sun.position.set(-0.4, 0.6, 1)
  camera.add(sun)
  sun.target.position.set(0, 0, -1)
  camera.add(sun.target)
  scene.add(camera)

  // Floors.
  const floorGroup = new THREE.Group()
  scene.add(floorGroup)
  const floors = FLOORS.map((f, k) => {
    const g = new THREE.Group()
    const color = new THREE.Color(GROUP_COLOR[f.groups[0]])
    const plane = new THREE.Mesh(
      new THREE.PlaneGeometry(SPAN * 2.16, SPAN * 2.16),
      new THREE.MeshBasicMaterial({ color, transparent: true, opacity: 0.05, side: THREE.DoubleSide, depthWrite: false }),
    )
    plane.rotation.x = -Math.PI / 2
    const edge = new THREE.LineLoop(
      new THREE.BufferGeometry().setFromPoints(
        [[-1, -1], [1, -1], [1, 1], [-1, 1]].map(([a, b]) => new THREE.Vector3(a * SPAN * 1.08, 0, b * SPAN * 1.08)),
      ),
      new THREE.LineBasicMaterial({ color, transparent: true, opacity: 0.45 }),
    )
    // A faint dot grid, like the site's halftone panels.
    const dots = []
    for (let a = -SPAN; a <= SPAN; a += 6) for (let b = -SPAN; b <= SPAN; b += 6) dots.push(a, 0, b)
    const grid = new THREE.Points(
      new THREE.BufferGeometry().setAttribute('position', new THREE.Float32BufferAttribute(dots, 3)),
      new THREE.PointsMaterial({ color: 0xeddfee, size: 0.32, transparent: true, opacity: 0.12, depthWrite: false }),
    )
    g.add(plane, edge, grid)
    floorGroup.add(g)
    return { group: g, name: f.name, index: k }
  })
  const floorY = (k) => (1.5 - k) * state.gap

  // Nodes.
  const sphere = new THREE.SphereGeometry(1, 18, 12)
  const nodeMat = new THREE.MeshLambertMaterial({ vertexColors: false })
  const nodes = new THREE.InstancedMesh(sphere, nodeMat, Math.max(1, N))
  nodes.instanceMatrix.setUsage(THREE.DynamicDrawUsage)
  nodes.count = N // no phantom dot when there is nothing to draw
  scene.add(nodes)
  const ring = new THREE.Mesh(
    new THREE.TorusGeometry(1, 0.08, 8, 40),
    new THREE.MeshBasicMaterial({ color: 0xcd8dbd }),
  )
  ring.visible = false
  scene.add(ring)

  // Links: a faint layer for all, a bright layer for the chosen part's.
  // Each layer's buffers are made once, big enough for every link, and drawn up to the count in use.
  const linkGeometry = () => {
    const g = new THREE.BufferGeometry()
    g.setAttribute('position', new THREE.BufferAttribute(new Float32Array(Math.max(1, data.edges.length) * 6), 3).setUsage(THREE.DynamicDrawUsage))
    g.setAttribute('color', new THREE.BufferAttribute(new Float32Array(Math.max(1, data.edges.length) * 6), 3).setUsage(THREE.DynamicDrawUsage))
    g.setDrawRange(0, 0)
    return g
  }
  const edgeBase = new THREE.LineSegments(
    linkGeometry(),
    new THREE.LineBasicMaterial({ vertexColors: true, transparent: true, opacity: 0.32, depthWrite: false }),
  )
  const edgeLit = new THREE.LineSegments(
    linkGeometry(),
    new THREE.LineBasicMaterial({ vertexColors: true, transparent: true, opacity: 0.95, depthWrite: false }),
  )
  scene.add(edgeBase, edgeLit)

  // Packets: requests and data travelling the real links.
  const dotTex = (() => {
    const c = document.createElement('canvas')
    c.width = c.height = 32
    const g = c.getContext('2d')
    const grad = g.createRadialGradient(16, 16, 0, 16, 16, 16)
    grad.addColorStop(0, 'rgba(255,255,255,1)')
    grad.addColorStop(0.35, 'rgba(255,255,255,.75)')
    grad.addColorStop(1, 'rgba(255,255,255,0)')
    g.fillStyle = grad
    g.fillRect(0, 0, 32, 32)
    return new THREE.CanvasTexture(c)
  })()
  const MAX_PACKETS = 40
  const packetGeo = new THREE.BufferGeometry()
  packetGeo.setAttribute('position', new THREE.Float32BufferAttribute(new Float32Array(MAX_PACKETS * 3), 3))
  packetGeo.setAttribute('color', new THREE.Float32BufferAttribute(new Float32Array(MAX_PACKETS * 3), 3))
  const packetPts = new THREE.Points(
    packetGeo,
    new THREE.PointsMaterial({ size: 2.4, map: dotTex, vertexColors: true, transparent: true, depthWrite: false, blending: THREE.AdditiveBlending }),
  )
  scene.add(packetPts)
  let packets = []

  // ── Derived structure ──
  let visible = []
  let degree = []
  let near = []
  let pos = [] // fitted x, z per node
  let visibleEdges = []
  let ranked = []
  let areaOf = () => ''
  const outLinks = Array.from({ length: N }, () => [])
  const inLinks = Array.from({ length: N }, () => [])
  data.edges.forEach(([a, b, k], e) => {
    outLinks[a].push([b, k, e])
    inLinks[b].push([a, k, e])
  })

  const radius = (i) => (data.nodes[i][2] === 4 ? 1.05 : 0.7) + Math.min(2.4, Math.sqrt(degree[i] || 0) * 0.32)
  const world = (i, out = new THREE.Vector3()) => out.set(pos[i].x, floorY(floorOf(data.nodes[i][2])), pos[i].z)

  /**
   * Nudges dots on the same floor apart until none covers another. The layout
   * often puts a class and the functions that use it almost on one spot, and
   * some parts share one exactly. Those are first fanned out (at most 2
   * units), then all are pushed apart; no dot ends more than MAX_NUDGE units
   * from its fitted place, so the map keeps the layout's shape (ADR-0015) and
   * every part can still be seen and picked.
   */
  function separate(p) {
    const MAX_NUDGE = 4
    const home = p.map((q) => ({ x: q.x, z: q.z }))
    p.forEach((q) => {
      if (!q.dup) return
      const fan = q.dup * 2.39996
      const spread = Math.min(2, 0.7 * Math.sqrt(q.dup))
      q.x += Math.cos(fan) * spread
      q.z += Math.sin(fan) * spread
    })
    const byFloor = [[], [], [], []]
    for (let i = 0; i < N; i++) if (visible[i]) byFloor[floorOf(data.nodes[i][2])].push(i)
    const cell = 6
    for (const list of byFloor) {
      for (let pass = 0; pass < 8; pass++) {
        const grid = new Map()
        for (const i of list) {
          const key = `${Math.floor(p[i].x / cell)},${Math.floor(p[i].z / cell)}`
          if (!grid.has(key)) grid.set(key, [])
          grid.get(key).push(i)
        }
        let moved = false
        for (const i of list) {
          const gx = Math.floor(p[i].x / cell)
          const gz = Math.floor(p[i].z / cell)
          for (let a = -1; a <= 1; a++)
            for (let b = -1; b <= 1; b++)
              for (const j of grid.get(`${gx + a},${gz + b}`) ?? []) {
                if (j <= i) continue
                const dx = p[j].x - p[i].x
                const dz = p[j].z - p[i].z
                const d = Math.hypot(dx, dz) || 1e-6
                const want = radius(i) + radius(j) + 0.35
                if (d >= want) continue
                const push = (want - d) / 2
                const ux = d > 1e-5 ? dx / d : Math.cos(i + j)
                const uz = d > 1e-5 ? dz / d : Math.sin(i + j)
                p[i].x -= ux * push
                p[i].z -= uz * push
                p[j].x += ux * push
                p[j].z += uz * push
                moved = true
              }
        }
        for (const i of list) {
          const dx = p[i].x - home[i].x
          const dz = p[i].z - home[i].z
          const d = Math.hypot(dx, dz)
          if (d > MAX_NUDGE) {
            p[i].x = home[i].x + (dx / d) * MAX_NUDGE
            p[i].z = home[i].z + (dz / d) * MAX_NUDGE
          }
        }
        if (!moved) break
      }
    }
    return p
  }

  function rebuild() {
    visible = data.nodes.map((n, i) => (state.tests || !isTest(i)) && !state.hidden.has(n[2]))
    degree = new Array(N).fill(0)
    near = Array.from({ length: N }, () => new Set())
    visibleEdges = []
    data.edges.forEach(([a, b], e) => {
      if (!visible[a] || !visible[b]) return
      degree[a]++
      degree[b]++
      near[a].add(b)
      near[b].add(a)
      visibleEdges.push(e)
    })
    pos = separate(fit(data.nodes, visible))
    ranked = data.nodes.map((_, i) => i).filter((i) => visible[i]).sort((a, b) => degree[b] - degree[a])
    areaOf = areaNamer(data.nodes.map((_, i) => filePath(i)).filter((f, i) => f && visible[i]))
    if (state.focus >= 0 && !visible[state.focus]) state.focus = -1
    packets = []
    place()
    paint()
    panel()
  }

  const m4 = new THREE.Matrix4()
  const v3 = new THREE.Vector3()
  const q = new THREE.Quaternion()
  const s3 = new THREE.Vector3()
  /** Positions everything for the current floor gap. */
  function place() {
    for (let i = 0; i < N; i++) {
      const quiet = state.focus >= 0 && i !== state.focus && !near[state.focus]?.has(i)
      const r = visible[i] ? radius(i) * (quiet ? 0.45 : 1) : 0.0001
      world(i, v3)
      if (!visible[i]) v3.y = -9999
      m4.compose(v3, q, s3.set(r, r, r))
      nodes.setMatrixAt(i, m4)
    }
    nodes.instanceMatrix.needsUpdate = true
    nodes.computeBoundingSphere()
    floors.forEach((f) => (f.group.position.y = floorY(f.index)))
    edges()
    if (state.focus >= 0) {
      world(state.focus, ring.position)
      const r = radius(state.focus) + 0.9
      ring.scale.set(r, r, r)
    }
  }

  const ca = new THREE.Color()
  const ea = new THREE.Vector3()
  const eb = new THREE.Vector3()
  /** Writes `list` into a layer's buffers in place (no new GPU buffers) and draws that many. */
  function fillLinks(line, list) {
    const P = line.geometry.attributes.position
    const C = line.geometry.attributes.color
    list.forEach((e, k) => {
      const [s, t, kind] = data.edges[e]
      world(s, ea)
      world(t, eb)
      P.array.set([ea.x, ea.y, ea.z, eb.x, eb.y, eb.z], k * 6)
      ca.set(EDGE_COLOR[kind] ?? EDGE_COLOR[3])
      C.array.set([ca.r, ca.g, ca.b, ca.r, ca.g, ca.b], k * 6)
    })
    P.needsUpdate = true
    C.needsUpdate = true
    line.geometry.setDrawRange(0, list.length * 2)
    line.geometry.computeBoundingSphere()
  }
  function edges() {
    const focus = state.focus
    const lit = focus >= 0 ? visibleEdges.filter((e) => data.edges[e][0] === focus || data.edges[e][1] === focus) : []
    fillLinks(edgeBase, visibleEdges)
    edgeBase.material.opacity = focus >= 0 ? 0.05 : 0.3
    fillLinks(edgeLit, lit)
  }

  const dimColor = new THREE.Color('#3d3a41')
  let placedFor = -2 // the focus the dot sizes were last set for
  function paint() {
    const focus = state.focus
    for (let i = 0; i < N; i++) {
      const lit = focus < 0 || i === focus || near[focus]?.has(i)
      ca.set(GROUP_COLOR[data.nodes[i][2]])
      if (!lit) ca.copy(dimColor)
      else if (state.hover === i) ca.offsetHSL(0, 0, 0.08)
      nodes.setColorAt(i, ca)
    }
    if (nodes.instanceColor) nodes.instanceColor.needsUpdate = true
    ring.visible = focus >= 0
    // Only a new choice changes sizes and links; hovering changes colours alone.
    if (placedFor !== focus) {
      placedFor = focus
      place()
    }
    if (focus >= 0) {
      world(focus, ring.position)
      const r = radius(focus) + 0.9
      ring.scale.set(r, r, r)
    }
    wake()
  }

  // ── Camera ──
  let tween = null
  /** The view for each mode, at the distance that fits every floor in this window. */
  function viewFor(stacked) {
    const polar = stacked ? 1.16 : 0.001
    const azimuth = stacked ? 0.55 : 0
    return { dist: fitDistance(polar, azimuth, stacked ? GAP : 0), polar, azimuth }
  }
  /** How far the camera must stand, looking at the centre from (polar, azimuth), for the floors to fill about nine tenths of the frame. */
  function fitDistance(polar, azimuth, gap) {
    const keep = camera.position.clone()
    const e = SPAN * 1.08
    const corners = []
    for (const y of [1.5 * gap, -1.5 * gap]) for (const x of [-e, e]) for (const z of [-e, e]) corners.push(new THREE.Vector3(x, y, z))
    let d = 160
    for (let k = 0; k < 4; k++) {
      camera.position.setFromSphericalCoords(d, polar, azimuth)
      camera.lookAt(0, 0, 0)
      camera.updateMatrixWorld()
      let m = 0
      for (const c of corners) {
        const p = c.clone().project(camera)
        m = Math.max(m, Math.abs(p.x), Math.abs(p.y))
      }
      d *= m / 0.9
    }
    camera.position.copy(keep)
    camera.lookAt(controls.target)
    camera.updateMatrixWorld()
    return Math.min(controls.maxDistance, Math.max(40, d))
  }
  function cameraTo(target, dist, polar, azimuth, ms = 800) {
    const from = { t: controls.target.clone(), p: camera.position.clone() }
    const to = new THREE.Vector3().setFromSphericalCoords(dist, polar, azimuth).add(target)
    if (reduced || ms === 0) {
      controls.target.copy(target)
      camera.position.copy(to)
      controls.update()
      wake()
      return
    }
    tween = { from, to: { t: target.clone(), p: to }, start: performance.now(), ms }
    wake()
  }
  function currentAngles() {
    const sph = new THREE.Spherical().setFromVector3(camera.position.clone().sub(controls.target))
    return sph
  }
  function fitAll() {
    const v = viewFor(state.stacked)
    cameraTo(new THREE.Vector3(0, 0, 0), v.dist, v.polar, v.azimuth)
  }
  /** Flies to a part, standing back far enough to see most of its neighbours. */
  function flyTo(i) {
    const sph = currentAngles()
    const at = world(i)
    const reach = [...(near[i] ?? [])]
      .map((j) => world(j).distanceTo(at))
      .sort((a, b) => a - b)
    const spread = reach.length ? reach[Math.floor((reach.length - 1) * 0.85)] : 10
    const dist = Math.min(220, Math.max(45, spread * 2.1))
    cameraTo(at, dist, state.stacked ? Math.min(Math.max(sph.phi, 0.8), 1.2) : 0.001, sph.theta)
  }

  let gapTween = null
  function setStacked(on) {
    state.stacked = on
    stackBtn.setAttribute('aria-pressed', String(on))
    flatBtn.setAttribute('aria-pressed', String(!on))
    gapTween = { from: state.gap, to: on ? GAP : 0, start: performance.now(), ms: reduced ? 0 : 900 }
    const v = viewFor(on)
    cameraTo(new THREE.Vector3(), v.dist, v.polar, v.azimuth, 900)
  }

  // ── Picking ──
  const raycaster = new THREE.Raycaster()
  const mouse = new THREE.Vector2()
  function pickAt(x, y) {
    const r = canvas.getBoundingClientRect()
    mouse.set(((x - r.left) / r.width) * 2 - 1, -((y - r.top) / r.height) * 2 + 1)
    raycaster.setFromCamera(mouse, camera)
    const hit = raycaster.intersectObject(nodes, false).find((h) => visible[h.instanceId])
    if (hit) return hit.instanceId
    // A forgiving pick for small dots: the nearest on screen within 12 px.
    let best = -1
    let bestD = 144
    for (let i = 0; i < N; i++) {
      if (!visible[i]) continue
      const p = world(i, v3).project(camera)
      if (p.z > 1) continue
      const sx = ((p.x + 1) / 2) * r.width + r.left
      const sy = ((1 - p.y) / 2) * r.height + r.top
      const d = (sx - x) ** 2 + (sy - y) ** 2
      if (d < bestD) {
        bestD = d
        best = i
      }
    }
    return best
  }

  let down = null
  canvas.addEventListener('pointerdown', (e) => {
    down = { x: e.clientX, y: e.clientY }
    help.hidden = true
    canvas.focus({ preventScroll: true })
    if (clickToZoom) {
      controls.enableZoom = true
      canvas.style.touchAction = 'none'
    }
  })
  canvas.addEventListener('pointermove', (e) => {
    if (e.buttons) return
    const i = pickAt(e.clientX, e.clientY)
    if (i !== state.hover) {
      state.hover = i
      stage.classList.toggle('is-over', i >= 0)
      paint()
    }
    showTip(i, e.clientX, e.clientY)
  })
  canvas.addEventListener('pointerleave', () => {
    if (clickToZoom) controls.enableZoom = false
    state.hover = -1
    tip.hidden = true
    stage.classList.remove('is-over')
    paint()
  })
  canvas.addEventListener('pointerup', (e) => {
    if (!down || Math.hypot(e.clientX - down.x, e.clientY - down.y) > 5) return
    const i = pickAt(e.clientX, e.clientY)
    if (i >= 0) choose(i)
    else if (state.focus >= 0) choose(-1)
  })
  canvas.addEventListener('dblclick', (e) => {
    const i = pickAt(e.clientX, e.clientY)
    if (i >= 0) flyTo(i)
  })

  function showTip(i, x, y) {
    if (i < 0) {
      tip.hidden = true
      return
    }
    const n = data.nodes[i]
    tip.replaceChildren(
      el('i', '', `${data.groups[n[2]]}${isTest(i) ? ' (test)' : ''}`),
      el('b', '', n[4]),
      ...(n[6] ? [el('span', '', n[6])] : []),
      el('span', '', `Uses ${outLinks[i].length} · used by ${inLinks[i].length}`),
    )
    tip.hidden = false
    const r = stage.getBoundingClientRect()
    const left = x - r.left + 16
    const flip = left > r.width - 300
    tip.style.left = flip ? 'auto' : `${left}px`
    tip.style.right = flip ? `${r.right - x + 16}px` : 'auto'
    tip.style.top = `${Math.max(8, Math.min(r.height - 90, y - r.top - 20))}px`
  }

  /** Chooses a part (or -1 for none): lights its links, flies to it, lists its neighbours. */
  function choose(i, { fly = true, remember = true } = {}) {
    if (i >= 0 && !visible[i]) {
      // A hidden part: show what hides it, then choose it.
      if (isTest(i)) state.tests = true
      state.hidden.delete(data.nodes[i][2])
      rebuild()
    }
    if (remember && state.focus >= 0 && state.focus !== i) state.history.push(state.focus)
    state.focus = i
    paint()
    if (i >= 0 && fly) flyTo(i)
    details()
    announcer.textContent =
      i < 0 ? 'No part chosen.' : `${data.nodes[i][4]}: uses ${outLinks[i].length}, used by ${inLinks[i].length}.`
  }
  function back() {
    const i = state.history.pop()
    if (i === undefined) return
    choose(i, { remember: false })
  }

  // ── Labels ──
  const pool = []
  const placedBoxes = []
  function label(k, text, cls, onClick) {
    let e = pool[k]
    if (!e) {
      e = el('div', 'm3-label')
      labelsLayer.append(e)
      pool[k] = e
    }
    if (e.textContent !== text) e.textContent = text
    e.className = `m3-label${cls ? ` ${cls}` : ''}`
    e.onclick = onClick ?? null
    e.style.display = ''
    return e
  }
  const areaCentres = () => {
    const sums = new Map()
    for (let i = 0; i < N; i++) {
      if (!visible[i] || !data.nodes[i][6]) continue
      const key = `${areaOf(filePath(i))}|${floorOf(data.nodes[i][2])}`
      const s = sums.get(key) ?? { xs: [], zs: [], floor: floorOf(data.nodes[i][2]), name: areaOf(filePath(i)) }
      s.xs.push(pos[i].x)
      s.zs.push(pos[i].z)
      sums.set(key, s)
    }
    // The median, not the mean: it sits where the folder's parts gather, not between scattered outliers.
    const mid = (v) => [...v].sort((p, q) => p - q)[v.length >> 1]
    return [...sums.values()]
      .filter((s) => s.xs.length >= 4)
      .map((s) => ({ name: s.name, floor: s.floor, n: s.xs.length, x: mid(s.xs), z: mid(s.zs) }))
      .sort((a, b) => b.n - a.n)
  }
  let areas = []
  function drawLabels() {
    const r = stage.getBoundingClientRect()
    const W = r.width
    const H = r.height
    placedBoxes.length = 0
    let k = 0
    const project = (x, y, z) => {
      v3.set(x, y, z).project(camera)
      if (v3.z > 1 || v3.z < -1) return null
      return { x: ((v3.x + 1) / 2) * W, y: ((1 - v3.y) / 2) * H }
    }
    const put = (text, at, cls, onClick, force = false, dx = 8) => {
      if (!at) return false
      const w = text.length * 6.7 + 14
      // A forced label is moved inside the frame; any other that would be cut off is left out.
      if (force) dx = Math.max(4 - at.x, Math.min(dx, W - 4 - w - at.x))
      const box = { l: at.x + dx - 2, t: at.y - 10, r: at.x + dx + w, b: at.y + 10 }
      if (box.l < 0 || box.r > W || box.t < 0 || box.b > H) return false
      if (!force && placedBoxes.some((o) => box.l < o.r && box.r > o.l && box.t < o.b && box.b > o.t)) return false
      placedBoxes.push(box)
      const e = label(k++, text, cls, onClick)
      e.style.transform = `translate(${Math.round(at.x + dx)}px, ${Math.round(at.y - 9)}px)`
      return true
    }
    const focus = state.focus
    if (focus >= 0) {
      const p = world(focus)
      put(data.nodes[focus][4], project(p.x, p.y, p.z), 'is-focus', null, true, radiusPx(focus))
    }
    // Floor names, at the corner of each floor nearest the left of the frame.
    const counts = [0, 0, 0, 0]
    for (let i = 0; i < N; i++) if (visible[i]) counts[floorOf(data.nodes[i][2])]++
    const e = SPAN * 1.08
    floors.forEach((f) => {
      if (!state.stacked && f.index > 0) return
      const text = state.stacked ? `${f.name} · ${fmt(counts[f.index])}` : 'All parts, seen from above'
      const at = [[-e, -e], [e, -e], [e, e], [-e, e]]
        .map(([x, z]) => project(x, floorY(f.index), z))
        .filter(Boolean)
        .sort((a, b) => Math.round((a.x - b.x) / 24) || b.y - a.y)[0]
      put(text, at, 'is-floor', null, true, 6)
    })
    if (focus >= 0) {
      ;[...near[focus]]
        .sort((a, b) => degree[b] - degree[a])
        .slice(0, 24)
        .forEach((i) => {
          const p = world(i)
          put(data.nodes[i][4], project(p.x, p.y, p.z), '', () => choose(i), false, radiusPx(i))
        })
    } else {
      // Folder names where many parts gather: in Flat only, where they sit on their cluster (stacked, a point at the back of one floor can look as if it is on the floor above).
      if (state.gap < 1) areas.slice(0, 8).forEach((a) => put(a.name, project(a.x, floorY(a.floor) + 0.2, a.z), 'is-area', null, false, -a.name.length * 3.3))
      const dist = camera.position.distanceTo(controls.target)
      const budget = Math.round(Math.max(8, Math.min(70, 14 * (175 / dist) ** 1.6 * Math.sqrt((W * H) / 600000))))
      let shown = 0
      for (const i of ranked) {
        if (shown >= budget) break
        const p = world(i)
        if (put(data.nodes[i][4], project(p.x, p.y, p.z), '', () => choose(i), false, radiusPx(i))) shown++
      }
    }
    for (let j = k; j < pool.length; j++) pool[j].style.display = 'none'
  }
  function radiusPx(i) {
    const d = camera.position.distanceTo(world(i, v3))
    const h = stage.clientHeight || 600
    return 6 + (radius(i) / (2 * d * Math.tan((camera.fov * Math.PI) / 360))) * h
  }

  // ── Loop ──
  let frame = 0
  let last = 0
  let running = false
  let onScreen = true
  const ease = (t) => (t < 0.5 ? 4 * t * t * t : 1 - (-2 * t + 2) ** 3 / 2)
  function tick(now) {
    frame = 0
    running = false
    const dt = Math.min(0.05, (now - (last || now)) / 1000)
    last = now
    let moving = false
    if (tween) {
      const t = Math.min(1, (now - tween.start) / tween.ms)
      const e = ease(t)
      controls.target.lerpVectors(tween.from.t, tween.to.t, e)
      camera.position.lerpVectors(tween.from.p, tween.to.p, e)
      if (t >= 1) tween = null
      moving = true
    }
    if (gapTween) {
      const t = gapTween.ms ? Math.min(1, (now - gapTween.start) / gapTween.ms) : 1
      state.gap = gapTween.from + (gapTween.to - gapTween.from) * ease(t)
      place()
      if (t >= 1) gapTween = null
      moving = true
    }
    if (controls.update()) moving = true
    // Packets.
    const live = state.focus >= 0 ? visibleEdges.filter((e) => data.edges[e][0] === state.focus || data.edges[e][1] === state.focus) : visibleEdges
    const P = packetGeo.attributes.position.array
    const C = packetGeo.attributes.color.array
    if (!reduced && !still && !userPaused && live.length) {
      const want = Math.min(MAX_PACKETS, Math.max(6, Math.round(live.length / 8)))
      while (packets.length < want) packets.push({ e: live[(Math.random() * live.length) | 0], t: 0, speed: 0.3 + Math.random() * 0.4 })
      packets = packets.filter((p) => (p.t += dt * p.speed) < 1 && live.includes(p.e))
      const a = new THREE.Vector3()
      const b = new THREE.Vector3()
      packets.forEach((p, j) => {
        const [s, t, kind] = data.edges[p.e]
        world(s, a)
        world(t, b)
        const f = p.t < 0.5 ? 2 * p.t * p.t : 1 - (-2 * p.t + 2) ** 2 / 2
        P.set([a.x + (b.x - a.x) * f, a.y + (b.y - a.y) * f, a.z + (b.z - a.z) * f], j * 3)
        ca.set(EDGE_COLOR[kind] ?? EDGE_COLOR[3]).multiplyScalar(Math.sin(Math.PI * p.t))
        C.set([ca.r, ca.g, ca.b], j * 3)
      })
      moving = true
    }
    packetGeo.setDrawRange(0, reduced || still || userPaused ? 0 : packets.length)
    packetGeo.attributes.position.needsUpdate = true
    packetGeo.attributes.color.needsUpdate = true
    if (state.focus >= 0) ring.lookAt(camera.position)
    renderer.render(scene, camera)
    drawLabels()
    if (moving && onScreen && !document.hidden) wake()
  }
  function wake() {
    if (running) return
    running = true
    frame = requestAnimationFrame(tick)
  }
  controls.addEventListener('change', wake)

  function resize() {
    const w = stage.clientWidth || 600
    const h = stage.clientHeight || 400
    renderer.setSize(w, h, false)
    camera.aspect = w / h
    camera.updateProjectionMatrix()
    wake()
  }
  const ro = new ResizeObserver(resize)
  ro.observe(stage)
  const io = new IntersectionObserver(([entry]) => {
    onScreen = entry?.isIntersecting ?? true
    // Scrolled away: the next visit starts in page-scrolling mode again.
    if (!onScreen && clickToZoom) {
      controls.enableZoom = false
      canvas.style.touchAction = 'pan-y'
    }
    wake()
  })
  io.observe(stage)
  const onVisibility = () => wake()
  document.addEventListener('visibilitychange', onVisibility)

  // ── Side panel ──
  const search = el('div', 'm3-search')
  const input = el('input')
  input.type = 'search'
  input.placeholder = 'Find a part by name'
  input.setAttribute('aria-label', 'Find a part by name')
  input.autocomplete = 'off'
  input.spellcheck = false
  const hits = el('ul', 'm3-hits')
  hits.hidden = true
  search.append(el('p', 'm3-h', 'Find a part'), input, hits)

  const note = el('p', 'm3-note')
  note.hidden = true
  const card = el('section', 'm3-card')
  card.hidden = true
  // A short announcement of each choice, not the whole card (its lists can run to hundreds of rows).
  const announcer = el('p', 'm3-sr')
  announcer.setAttribute('aria-live', 'polite')
  root.append(announcer)
  const figure = el('p', 'm3-figure')
  const legendBox = el('div')
  const legend = el('div', 'm3-legend')
  legendBox.append(el('p', 'm3-h', 'Parts of the system'), legend)
  const kinds = el('div', 'm3-kinds')
  EDGE_NAME.forEach((name, k) => {
    const s = el('span')
    const i = el('i')
    i.style.background = EDGE_COLOR[k]
    s.append(i, document.createTextNode(name))
    kinds.append(s)
  })
  const kindsBox = el('div')
  kindsBox.append(el('p', 'm3-h', 'Links'), kinds)
  const testsLabel = el('label', 'm3-check')
  const testsBox = el('input')
  testsBox.type = 'checkbox'
  const testsCount = el('em')
  testsLabel.append(testsBox, document.createTextNode(' Show automated tests '), testsCount)
  const treeBox = el('div', 'm3-tree')
  const treeWrap = el('div')
  treeWrap.append(el('p', 'm3-h', 'Explore by folder'), treeBox)
  side.append(search, note, card, figure, legendBox, kindsBox, testsLabel, treeWrap)

  if (options.note) {
    note.textContent = options.note
    note.hidden = false
  }
  testsBox.onchange = () => {
    state.tests = testsBox.checked
    state.focus = -1
    state.history = []
    rebuild()
    details()
  }

  let active = 0
  let found = []
  const lower = data.nodes.map((n) => n[4].toLowerCase())
  function runSearch() {
    const qy = input.value.trim().toLowerCase()
    if (!qy) {
      hits.hidden = true
      found = []
      return
    }
    found = data.nodes
      .map((_, i) => i)
      .filter((i) => lower[i].includes(qy))
      .sort((a, b) => (lower[a] === qy ? -1 : 0) - (lower[b] === qy ? -1 : 0) || (lower[a].startsWith(qy) ? -1 : 0) - (lower[b].startsWith(qy) ? -1 : 0) || (inLinks[b].length + outLinks[b].length) - (inLinks[a].length + outLinks[a].length))
      .slice(0, 8)
    active = 0
    hits.replaceChildren(
      ...(found.length
        ? found.map((i, j) => {
            const li = el('li')
            li.append(row(i, `${data.groups[data.nodes[i][2]]}${isTest(i) ? ' · test' : ''}`, () => pickHit(j), j === active))
            return li
          })
        : [el('li', 'm3-row', 'No part has that name')]),
    )
    hits.hidden = false
  }
  function pickHit(j) {
    const i = found[j]
    if (i === undefined) return
    hits.hidden = true
    input.value = data.nodes[i][4]
    choose(i)
  }
  input.addEventListener('input', runSearch)
  input.addEventListener('keydown', (e) => {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault()
      active = (active + (e.key === 'ArrowDown' ? 1 : -1) + found.length) % Math.max(1, found.length)
      ;[...hits.querySelectorAll('.m3-row')].forEach((r, j) => r.classList.toggle('is-active', j === active))
    } else if (e.key === 'Enter') {
      e.preventDefault()
      pickHit(active)
    } else if (e.key === 'Escape') {
      hits.hidden = true
      input.blur()
    }
  })

  /** A clickable row for a part. */
  function row(i, extra, onClick, isActive = false) {
    const b = el('button', `m3-row${isActive ? ' is-active' : ''}`)
    b.type = 'button'
    const d = el('i', 'm3-dot')
    d.style.background = GROUP_COLOR[data.nodes[i][2]]
    b.append(d, el('span', 'm3-name', data.nodes[i][4]))
    if (extra) b.append(el('em', '', extra))
    b.title = data.nodes[i][6] || data.nodes[i][4]
    b.onclick = onClick ?? (() => choose(i))
    return b
  }

  function details() {
    const i = state.focus
    const hadFocus = card.contains(document.activeElement)
    if (i < 0) {
      card.hidden = true
      if (hadFocus) input.focus()
      return
    }
    const n = data.nodes[i]
    const top = el('div', 'm3-card-top')
    const name = el('b', '', n[4])
    name.tabIndex = -1
    const close = el('button', 'm3-btn', '×')
    close.type = 'button'
    close.setAttribute('aria-label', 'Clear the chosen part')
    close.onclick = () => choose(-1)
    top.append(name, close)
    const meta = el('small', '', `${data.groups[n[2]]} · ${n[5]}${isTest(i) ? ' · test' : ''}`)
    const parts = [top, meta]
    if (n[6]) parts.push(el('small', '', n[6]))
    const list = (title, links) => {
      const shown = links.filter(([j]) => visible[j])
      parts.push(el('p', 'm3-h', `${title} (${fmt(links.length)})`))
      if (!links.length) {
        parts.push(el('small', '', 'None proven.'))
        return
      }
      const box = el('div', 'm3-list')
      shown
        .sort((a, b) => a[1] - b[1] || data.nodes[a[0]][4].localeCompare(data.nodes[b[0]][4]))
        .forEach(([j, k]) => box.append(row(j, EDGE_NAME[k] ?? '')))
      if (shown.length < links.length) box.append(el('small', '', `${fmt(links.length - shown.length)} more hidden by the filters`))
      parts.push(box)
    }
    list('Uses', outLinks[i])
    list('Used by', inLinks[i])
    const nav = el('div')
    nav.style.display = 'flex'
    nav.style.gap = '6px'
    const backBtn = el('button', 'm3-btn', '← Back')
    backBtn.type = 'button'
    backBtn.disabled = state.history.length === 0
    backBtn.onclick = back
    const goBtn = el('button', 'm3-btn', 'Go to it')
    goBtn.type = 'button'
    goBtn.onclick = () => flyTo(i)
    nav.append(backBtn, goBtn)
    parts.push(nav)
    card.replaceChildren(...parts)
    card.hidden = false
    // The button you pressed was replaced: keep your place by moving focus to the new part's name.
    if (hadFocus) name.focus({ preventScroll: true })
  }

  function panel() {
    const shownN = visible.filter(Boolean).length
    figure.replaceChildren(el('b', '', fmt(shownN)), document.createTextNode(' parts and '), el('b', '', fmt(visibleEdges.length)), document.createTextNode(' proven links shown'))
    canvas.setAttribute('aria-label', `Cartograph's map of ${data.repository} in layers: ${fmt(shownN)} parts and ${fmt(visibleEdges.length)} proven links shown.`)
    const focusedGroup = [...legend.children].indexOf(document.activeElement)
    legend.replaceChildren(
      ...data.groups.map((g, k) => {
        const count = data.nodes.filter((n, i) => n[2] === k && (state.tests || !isTest(i))).length
        const b = el('button', `m3-row${state.hidden.has(k) ? ' is-off' : ''}`)
        b.type = 'button'
        b.setAttribute('aria-pressed', String(!state.hidden.has(k)))
        const d = el('i', 'm3-dot')
        d.style.background = GROUP_COLOR[k]
        b.append(d, el('span', 'm3-name', g), el('em', '', fmt(count)))
        b.onclick = () => {
          state.hidden.has(k) ? state.hidden.delete(k) : state.hidden.add(k)
          rebuild()
          details()
        }
        return b
      }),
    )
    if (focusedGroup >= 0) legend.children[focusedGroup]?.focus({ preventScroll: true })
    testsBox.checked = state.tests
    testsCount.textContent = fmt(data.nodes.filter((_, i) => isTest(i)).length)
    areas = areaCentres()
    tree()
  }

  /** The explorer: folders, then files, then parts; built as each opens. */
  function tree() {
    const byArea = new Map()
    for (let i = 0; i < N; i++) {
      if (!visible[i]) continue
      const a = areaOf(filePath(i))
      const f = filePath(i) || '(no file)'
      if (!byArea.has(a)) byArea.set(a, new Map())
      const files = byArea.get(a)
      if (!files.has(f)) files.set(f, [])
      files.get(f).push(i)
    }
    const areasSorted = [...byArea.entries()].sort((a, b) => count(b[1]) - count(a[1]) || a[0].localeCompare(b[0]))
    function count(files) {
      let c = 0
      for (const v of files.values()) c += v.length
      return c
    }
    treeBox.replaceChildren(
      ...areasSorted.map(([area, files]) => {
        const d = el('details')
        const s = el('summary')
        s.append(el('span', 'm3-name', area), el('em', '', fmt(count(files))))
        d.append(s)
        d.addEventListener('toggle', () => {
          if (!d.open || d.childElementCount > 1) return
          ;[...files.entries()]
            .sort((a, b) => b[1].length - a[1].length || a[0].localeCompare(b[0]))
            .forEach(([file, list]) => {
              const fd = el('details')
              const fs = el('summary')
              fs.append(el('span', 'm3-name', file.split('/').pop()), el('em', '', fmt(list.length)))
              fs.title = file
              fd.append(fs)
              fd.addEventListener('toggle', () => {
                if (!fd.open || fd.childElementCount > 1) return
                list.sort((a, b) => degree[b] - degree[a] || data.nodes[a][4].localeCompare(data.nodes[b][4])).forEach((i) => fd.append(row(i, data.nodes[i][5])))
              }, { once: false })
              d.append(fd)
            })
        })
        return d
      }),
    )
  }

  // ── Toolbar and keys ──
  const stackBtn = tool('Stacked', 'Show the parts of the stack as floors', () => setStacked(true))
  const flatBtn = tool('Flat', 'Fold the floors into a flat map, seen from above', () => setStacked(false))
  tool('Fit', 'Fit the whole map in view (F)', () => fitAll())
  tool('+', 'Zoom in', () => zoomBy(0.7))
  tool('−', 'Zoom out', () => zoomBy(1 / 0.7))
  const helpBtn = tool('?', 'How to get around', () => {
    help.hidden = !help.hidden
    helpBtn.setAttribute('aria-expanded', String(!help.hidden))
  })
  // WCAG 2.2.2: the travelling packets can be paused here, as well as by the page (setMotion).
  const pauseBtn = tool('❚❚', 'Pause the moving dots', () => {
    userPaused = !userPaused
    pauseBtn.setAttribute('aria-pressed', String(userPaused))
    pauseBtn.textContent = userPaused ? '▶' : '❚❚'
    if (userPaused) packets = []
    wake()
  })
  pauseBtn.setAttribute('aria-pressed', 'false')
  pauseBtn.hidden = reduced
  helpBtn.setAttribute('aria-expanded', 'false')
  stackBtn.setAttribute('aria-pressed', 'true')
  flatBtn.setAttribute('aria-pressed', 'false')
  function zoomBy(f) {
    const sph = currentAngles()
    cameraTo(controls.target.clone(), Math.min(controls.maxDistance, Math.max(controls.minDistance, sph.radius * f)), sph.phi, sph.theta, 350)
  }
  // Shortcuts act only while focus is in the map (WCAG 2.1.4), never with Ctrl, Alt or Cmd, and never while typing.
  const onKey = (e) => {
    if (!root.isConnected || !root.contains(document.activeElement)) return
    if (e.ctrlKey || e.metaKey || e.altKey) return
    const t = e.target
    if (t instanceof HTMLInputElement || t instanceof HTMLTextAreaElement || t instanceof HTMLSelectElement || t?.isContentEditable) return
    if (e.key === '/') {
      e.preventDefault()
      input.focus()
    } else if (e.key === 'Escape') choose(-1)
    else if (e.key === 'f' || e.key === 'F') fitAll()
    else if (e.key === 't' || e.key === 'T') setStacked(!state.stacked)
    else if (e.key === 'Backspace') {
      e.preventDefault()
      back()
    } else if (e.key === '+' || e.key === '=') zoomBy(0.7)
    else if (e.key === '-' || e.key === '_') zoomBy(1 / 0.7)
  }
  addEventListener('keydown', onKey)

  // ── Start ──
  if (N === 0) {
    const empty = el('div', 'm3-empty', `Nothing to draw: Cartograph found no parts with proven links in ${data.repository}. It reads TypeScript and Python; code in other languages is not mapped.`)
    stage.append(empty)
  }
  rebuild()
  resize()
  // Arrive seen from above, as the flat map, then unfold into floors.
  const v = viewFor(true)
  if (reduced) {
    cameraTo(new THREE.Vector3(), v.dist, v.polar, v.azimuth, 0)
  } else {
    cameraTo(new THREE.Vector3(), 150, 0.001, 0, 0)
    later(() => {
      gapTween = { from: 0, to: GAP, start: performance.now(), ms: 1400 }
      cameraTo(new THREE.Vector3(), v.dist, v.polar, v.azimuth, 1400)
    }, 450)
  }
  help.hidden = false
  later(() => (help.hidden = true), 9000)

  function find(name) {
    const qy = name.trim().toLowerCase()
    if (!qy) return false
    let i = lower.indexOf(qy)
    if (i < 0) i = lower.findIndex((l) => l.includes(qy))
    if (i < 0) return false
    input.value = data.nodes[i][4]
    // Wait for the unfold, then go.
    later(() => choose(i), reduced ? 0 : 1900)
    return true
  }
  if (options.focus) find(options.focus)

  return {
    find,
    /** Stops or restarts the travelling packets (the page's Pause motion). */
    setMotion(on) {
      still = !on
      if (still) packets = []
      wake()
    },
    destroy() {
      cancelAnimationFrame(frame)
      for (const t of timers) clearTimeout(t)
      timers.clear()
      ro.disconnect()
      io.disconnect()
      document.removeEventListener('visibilitychange', onVisibility)
      removeEventListener('keydown', onKey)
      controls.dispose()
      // Free what the GPU holds, then the context itself, so reopening the map does not pile up contexts.
      scene.traverse((o) => {
        o.geometry?.dispose()
        const mats = Array.isArray(o.material) ? o.material : o.material ? [o.material] : []
        mats.forEach((m) => {
          m.map?.dispose()
          m.dispose()
        })
      })
      dotTex.dispose()
      renderer.dispose()
      renderer.forceContextLoss()
      host.replaceChildren()
    },
  }
}
