<script setup lang="ts">
// "How Cartograph works": a five-step walkthrough of what the product does,
// on a fixed demo, ending on the map of a real project (experiment/site-facelift-plan.md).
//
// The demo is real. The three files are the `blast` fixture in Cartograph's
// own test suite (crates/cartograph-cli/tests/fixtures/blast), shown with
// their indentation normalised; the parts, connections, evidence sentences,
// trace and blast radius are Cartograph's actual output for them
// (`cartograph . --json`, `trace loadOrders`, `blast orders`, build 9ee0dea).
// Nothing here is mocked or paraphrased except the plain-language labels,
// which say in words what each evidence sentence states.
//
// Used two ways: full-screen over the home page (`overlay`, opened from the
// globe), and as a page of its own (visualizer.md).

import { computed, defineAsyncComponent, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { withBase } from 'vitepress'
import CartographMark from './CartographMark.vue'
// The real project's map loads only when its step is reached.
const MapCanvas = defineAsyncComponent(() => import('./MapCanvas.vue'))

const props = withDefaults(defineProps<{ overlay?: boolean }>(), { overlay: false })
const emit = defineEmits<{ close: [] }>()

const page = (path: string) => withBase(path.endsWith('/') ? path : `${path}.html`)

type Line = { n: number; text: string; mark?: string }
type File = { path: string; lang: string; role: string; lines: Line[] }

/** The fixture's three files. `mark` names the line a step highlights. */
const files: File[] = [
  {
    path: 'web/client.ts',
    lang: 'TypeScript',
    role: 'A screen',
    lines: [
      { n: 1, text: 'export async function loadOrders() {' },
      { n: 2, text: "  return fetch('/api/orders');", mark: 'fetch' },
      { n: 3, text: '}' },
    ],
  },
  {
    path: 'api/routes.py',
    lang: 'Python',
    role: 'The server',
    lines: [
      { n: 1, text: 'from flask import Flask' },
      { n: 2, text: 'from .models import Order' },
      { n: 3, text: '' },
      { n: 4, text: 'app = Flask(__name__)' },
      { n: 5, text: '' },
      { n: 6, text: "@app.route('/api/orders')", mark: 'route' },
      { n: 7, text: 'def list_orders():' },
      { n: 8, text: '    return Order.objects.all()', mark: 'orm' },
    ],
  },
  {
    path: 'api/models.py',
    lang: 'Python',
    role: 'A data model',
    lines: [
      { n: 1, text: 'from django.db import models' },
      { n: 2, text: '' },
      { n: 3, text: 'class Order(models.Model):', mark: 'model' },
      { n: 4, text: '    class Meta:' },
      { n: 5, text: "        db_table = 'orders'", mark: 'table' },
    ],
  },
]

/** What Cartograph notes on each marked line, in plain words. */
const notes: Record<string, string> = {
  fetch: 'Asks the server for /api/orders',
  route: 'Answers /api/orders',
  orm: 'Reads Order data',
  model: 'A data model called Order',
  table: 'Stored in the table orders',
}

/** Connections drawn in step 3, between marked lines (and the table). */
const links = [
  { from: 'fetch', to: 'route', label: 'Web request, from TypeScript to Python' },
  { from: 'orm', to: 'model', label: 'Uses the Order model' },
  { from: 'table', to: 'db', label: 'Stored in the database' },
]

/** Cartograph's output for the fixture: four parts, three connections. */
const nodes = [
  { id: 0, name: 'loadOrders', kind: 'Function', where: 'web/client.ts, line 2', lang: 'TypeScript' },
  { id: 1, name: 'list_orders', kind: 'Function', where: 'api/routes.py, line 6', lang: 'Python' },
  { id: 2, name: 'Order', kind: 'Data model', where: 'api/models.py, line 3', lang: 'Python' },
  { id: 3, name: 'orders', kind: 'Database table', where: 'Named in api/models.py', lang: 'Database' },
]
const edges = [
  {
    from: 0,
    to: 1,
    name: 'Web request',
    sentence: 'loadOrders sends a web request that list_orders answers.',
    evidence:
      'UNKNOWN /api/orders matched UNKNOWN /api/orders at api/routes.py:6 (list_orders); neither side declared a method; every path segment static and equal',
    at: 'web/client.ts, line 2',
    how: 'Derived from the code: the request’s path and the route’s path are the same.',
  },
  {
    from: 1,
    to: 2,
    name: 'Uses data',
    sentence: 'list_orders reads data through the Order model.',
    evidence: 'Order.objects.all(...) in list_orders at api/routes.py:8',
    at: 'api/routes.py, line 8',
    how: 'Inferred from how Django models are used.',
  },
  {
    from: 2,
    to: 3,
    name: 'Stored in',
    sentence: 'The Order model is stored in the table orders.',
    evidence: 'Order maps to table "orders"; db_table = "orders"',
    at: 'api/models.py, line 3',
    how: 'Inferred from the model’s db_table setting.',
  },
]

const steps = [
  {
    title: 'Your code',
    body: 'A screen in TypeScript and a server in Python. Nothing in the code says how they connect.',
  },
  {
    title: 'Cartograph reads it',
    body: 'It reads every file on your computer and notes what each piece of code does.',
  },
  {
    title: 'It connects the dots',
    body: 'It matches what one side asks for with what the other side answers, even across languages.',
  },
  {
    title: 'A map with proof',
    body: 'The result is a map of your app. Pick any connection to see the line of code behind it.',
  },
  {
    title: 'Ask it questions',
    body: 'Follow a request to the data it reaches, or see what depends on something before you change it.',
  },
  {
    title: 'A real project',
    body: 'The same map for Flagsmith, an open-source app: every dot a part of its code, every line a link Cartograph proved.',
  },
]

const step = ref(0)
const playing = ref(false)
const reduced = ref(false)
const selected = ref(0)
/** Step 5's question being answered, and how far its walk has gone. */
const question = ref<'trace' | 'blast' | null>(null)
const walked = ref(-1)

const stage = ref<HTMLElement | null>(null)
const closer = ref<HTMLButtonElement | null>(null)
const lineEls = new Map<string, HTMLElement>()
const paths = ref<{ d: string; label: string; x: number; y: number }[]>([])

const setLine = (mark: string | undefined) => (el: unknown) => {
  if (mark && el instanceof HTMLElement) lineEls.set(mark, el)
}

const showCode = computed(() => step.value <= 2)
const showMap = computed(() => step.value === 3 || step.value === 4)
const showReal = computed(() => step.value === 5)

/** Lays the step-3 connectors over the code, from the marked lines' boxes. */
function layout() {
  const host = stage.value
  if (!host || step.value !== 2) {
    paths.value = []
    return
  }
  const base = host.getBoundingClientRect()
  const out: typeof paths.value = []
  for (const link of links) {
    const a = lineEls.get(link.from)
    const b = lineEls.get(link.to)
    if (!a || !b) continue
    const ra = a.getBoundingClientRect()
    const rb = b.getBoundingClientRect()
    // Files stacked in one column: run down the left margin, not through the code.
    if (Math.abs(ra.left - rb.left) < 24 && rb.top > ra.bottom) {
      const x1 = ra.left - base.left
      const x2 = rb.left - base.left
      const g = Math.min(x1, x2) - 12
      const y1 = ra.top + ra.height / 2 - base.top
      const y2 = rb.top + rb.height / 2 - base.top
      const d = `M${x1},${y1} L${g + 6},${y1} Q${g},${y1} ${g},${y1 + 6} L${g},${y2 - 6} Q${g},${y2} ${g + 6},${y2} L${x2},${y2}`
      out.push({ d, label: link.label, x: g, y: (y1 + y2) / 2 })
      continue
    }
    const across = rb.left > ra.right - 4
    const x1 = (across ? ra.right : ra.left + ra.width / 2) - base.left
    const y1 = (across ? ra.top + ra.height / 2 : ra.bottom) - base.top
    const x2 = (across ? rb.left : rb.left + rb.width / 2) - base.left
    const y2 = (across ? rb.top + rb.height / 2 : rb.top) - base.top
    const k = across ? Math.max(40, (x2 - x1) / 2) : Math.max(30, (y2 - y1) / 2)
    const d = across
      ? `M${x1},${y1} C${x1 + k},${y1} ${x2 - k},${y2} ${x2},${y2}`
      : `M${x1},${y1} C${x1},${y1 + k} ${x2},${y2 - k} ${x2},${y2}`
    out.push({ d, label: link.label, x: (x1 + x2) / 2, y: (y1 + y2) / 2 })
  }
  paths.value = out
}

function go(to: number) {
  step.value = Math.max(0, Math.min(steps.length - 1, to))
}

// Autoplay: one step every few seconds; on the last, it asks the first question.
let timer = 0
function stopPlay() {
  playing.value = false
  window.clearTimeout(timer)
}
function tick() {
  if (!playing.value) return
  if (step.value === 4 && question.value === null) {
    // On the questions step, answer the first one before moving on.
    ask('trace')
    timer = window.setTimeout(tick, 4800)
  } else if (step.value < steps.length - 1) {
    go(step.value + 1)
    timer = window.setTimeout(tick, step.value === 3 ? 5200 : 4200)
  } else {
    playing.value = false
  }
}
function play() {
  if (playing.value) return stopPlay()
  if (step.value === steps.length - 1) go(0)
  playing.value = true
  timer = window.setTimeout(tick, 3600)
}

/** Shows one connection's proof (on the map step). */
function pickEdge(i: number) {
  stopPlay()
  selected.value = i
  if (step.value !== 3) go(3)
}

// Step 5: walk the map forwards (trace) or backwards (blast), one part at a time.
let walkTimer = 0
function ask(kind: 'trace' | 'blast') {
  window.clearInterval(walkTimer)
  question.value = kind
  if (reduced.value) {
    walked.value = 3
    return
  }
  walked.value = 0
  walkTimer = window.setInterval(() => {
    if (walked.value >= 3) return window.clearInterval(walkTimer)
    walked.value += 1
  }, 650)
}
/** Whether a part of the map is lit by the question's walk so far. */
const lit = (id: number) => {
  if (question.value === null || walked.value < 0) return false
  const order = question.value === 'trace' ? [0, 1, 2, 3] : [3, 2, 1, 0]
  return order.slice(0, walked.value + 1).includes(id)
}
const answer = computed(() => {
  if (question.value === 'trace')
    return 'loadOrders reaches the orders table in 3 steps: a web request, a data read, and the table it is stored in.'
  if (question.value === 'blast')
    return 'Changing the orders table touches 3 parts of the code: the Order model (1 step away), list_orders (2) and loadOrders (3).'
  return ''
})

watch(step, async (s) => {
  if (s !== 4) {
    question.value = null
    walked.value = -1
  }
  await nextTick()
  layout()
})

function onKey(e: KeyboardEvent) {
  if (e.key === 'Escape' && props.overlay) {
    emit('close')
  } else if (e.key === 'ArrowRight') {
    stopPlay()
    go(step.value + 1)
  } else if (e.key === 'ArrowLeft') {
    stopPlay()
    go(step.value - 1)
  }
}

let observer: ResizeObserver | null = null
onMounted(() => {
  reduced.value = window.matchMedia('(prefers-reduced-motion: reduce)').matches
  window.addEventListener('keydown', onKey)
  if (stage.value) {
    observer = new ResizeObserver(() => layout())
    observer.observe(stage.value)
  }
  if (props.overlay) closer.value?.focus()
  layout()
})
onBeforeUnmount(() => {
  window.removeEventListener('keydown', onKey)
  window.clearTimeout(timer)
  window.clearInterval(walkTimer)
  observer?.disconnect()
})
</script>

<template>
  <div class="cv" :class="{ 'cv-overlay': overlay, 'cv-reduced': reduced }">
    <header class="cv-top">
      <div class="cv-brand">
        <CartographMark class="cv-mark" />
        <span>How Cartograph works</span>
      </div>
      <div class="cv-top-actions">
        <button class="cv-play" type="button" :aria-pressed="playing" @click="play">
          <i aria-hidden="true">{{ playing ? '‖' : '▶' }}</i>
          <span>{{ playing ? 'Pause' : 'Play the demo' }}</span>
        </button>
        <button v-if="overlay" ref="closer" class="cv-close" type="button" @click="emit('close')">
          <span>Close</span>
          <i class="cv-x" aria-hidden="true" />
        </button>
      </div>
    </header>

    <div class="cv-body">
      <ol class="cv-steps" aria-label="Steps">
        <li v-for="(s, i) in steps" :key="s.title">
          <button
            type="button"
            class="cv-step"
            :class="{ 'is-current': step === i, 'is-done': step > i }"
            :aria-current="step === i ? 'step' : undefined"
            @click="stopPlay(); go(i)"
          >
            <span class="cv-step-n" aria-hidden="true">{{ i + 1 }}</span>
            <span class="cv-step-title">{{ s.title }}</span>
          </button>
        </li>
      </ol>

      <section class="cv-main" aria-live="polite">
        <div class="cv-caption">
          <h2>{{ steps[step].title }}</h2>
          <p>{{ steps[step].body }}</p>
        </div>

        <div ref="stage" class="cv-stage">
          <!-- Steps 1 to 3: the code, read and connected. -->
          <Transition name="cv-fade">
            <div v-if="showCode" class="cv-code" :class="`is-step-${step}`">
              <article v-for="f in files" :key="f.path" class="cv-file">
                <header>
                  <span class="cv-file-role">{{ f.role }}</span>
                  <span class="cv-file-path">{{ f.path }}</span>
                  <span class="cv-file-lang">{{ f.lang }}</span>
                </header>
                <pre><code><span
                  v-for="l in f.lines"
                  :key="l.n"
                  :ref="setLine(l.mark)"
                  class="cv-line"
                  :class="{ 'is-marked': l.mark && step >= 1 }"
                ><span class="cv-ln" aria-hidden="true">{{ l.n }}</span><span class="cv-lt">{{ l.text || ' ' }}</span><span
                  v-if="l.mark && step >= 1"
                  class="cv-note"
                >{{ notes[l.mark] }}</span></span></code></pre>
              </article>
              <article class="cv-file cv-db" :class="{ 'is-on': step >= 2 }">
                <header>
                  <span class="cv-file-role">The database</span>
                </header>
                <div :ref="setLine('db')" class="cv-db-table">
                  <svg viewBox="0 0 40 44" aria-hidden="true">
                    <ellipse cx="20" cy="8" rx="16" ry="5" />
                    <path d="M4 8v26c0 3 7 5 16 5s16-2 16-5V8" />
                    <path d="M4 21c0 3 7 5 16 5s16-2 16-5" />
                  </svg>
                  <span>{{ step >= 2 ? 'orders' : 'Not in the code' }}</span>
                </div>
              </article>
              <svg v-if="step === 2" class="cv-links" aria-hidden="true">
                <g v-for="(p, i) in paths" :key="i" :style="{ '--i': i }">
                  <path class="cv-link" :d="p.d" pathLength="1" />
                </g>
              </svg>
              <ul v-if="step === 2" class="cv-link-marks" aria-hidden="true">
                <li v-for="(p, i) in paths" :key="i" :style="{ left: `${p.x}px`, top: `${p.y}px`, '--i': i }">
                  {{ i + 1 }}
                </li>
              </ul>
              <ol v-if="step === 2" class="cv-link-key">
                <li v-for="(l, i) in links" :key="l.from" :style="{ '--i': i }">
                  <span class="cv-key-n" aria-hidden="true">{{ i + 1 }}</span>{{ l.label }}
                </li>
              </ol>
            </div>
          </Transition>

          <!-- Step 6: the same idea on a real codebase. -->
          <Transition name="cv-fade">
            <MapCanvas v-if="showReal" class="cv-real" />
          </Transition>

          <!-- Steps 4 and 5: the map Cartograph produces. -->
          <Transition name="cv-fade">
            <div v-if="showMap" class="cv-map">
              <ol class="cv-chain">
                <template v-for="(n, i) in nodes" :key="n.id">
                  <li class="cv-node" :class="{ 'is-lit': lit(n.id), 'is-table': n.id === 3 }">
                    <span class="cv-node-kind">{{ n.kind }}</span>
                    <span class="cv-node-name">{{ n.name }}</span>
                    <span class="cv-node-where">{{ n.where }}</span>
                  </li>
                  <li v-if="i < edges.length" class="cv-edge-slot">
                    <button
                      type="button"
                      class="cv-edge"
                      :class="{ 'is-selected': step === 3 && selected === i, 'is-lit': lit(edges[i].from) && lit(edges[i].to) }"
                      :aria-pressed="step === 3 && selected === i"
                      @click="pickEdge(i)"
                    >
                      <span>{{ edges[i].name }}</span>
                      <i aria-hidden="true" />
                    </button>
                  </li>
                </template>
              </ol>

              <div v-if="step === 3" class="cv-proof">
                <p class="cv-proof-sentence">{{ edges[selected].sentence }}</p>
                <dl>
                  <div>
                    <dt>Cartograph’s evidence</dt>
                    <dd><code>{{ edges[selected].evidence }}</code></dd>
                  </div>
                  <div>
                    <dt>Found at</dt>
                    <dd>{{ edges[selected].at }}</dd>
                  </div>
                  <div>
                    <dt>How it knows</dt>
                    <dd>{{ edges[selected].how }}</dd>
                  </div>
                </dl>
              </div>

              <div v-else class="cv-ask">
                <div class="cv-questions">
                  <button type="button" class="cv-q" :class="{ 'is-on': question === 'trace' }" @click="stopPlay(); ask('trace')">
                    Where does loadOrders end up?
                  </button>
                  <button type="button" class="cv-q" :class="{ 'is-on': question === 'blast' }" @click="stopPlay(); ask('blast')">
                    What depends on the orders table?
                  </button>
                </div>
                <p class="cv-answer">{{ answer || 'Pick a question to see Cartograph answer it on this map.' }}</p>
              </div>
            </div>
          </Transition>
        </div>

        <nav class="cv-nav" aria-label="Walkthrough">
          <button type="button" class="cv-btn" :disabled="step === 0" @click="stopPlay(); go(step - 1)">Back</button>
          <span class="cv-count" aria-hidden="true">{{ step + 1 }} / {{ steps.length }}</span>
          <button v-if="step < steps.length - 1" type="button" class="cv-btn cv-btn-primary" @click="stopPlay(); go(step + 1)">
            Next
          </button>
          <a v-else class="cv-btn cv-btn-primary" :href="page('/releases/v0.1.0')">Try it on your code</a>
        </nav>
      </section>
    </div>

    <footer class="cv-foot">
      <p>
        The walkthrough uses a real three-file example from Cartograph’s test suite, and the last
        step a real open-source project. Every connection and every line of evidence is Cartograph’s
        actual output.
      </p>
      <a :href="page('/writeup/technical-writeup')">How it works in detail</a>
    </footer>
  </div>
</template>

<style scoped>
.cv {
  --black: #222222;
  --ink: #1a1a1a;
  --panel: #262626;
  --pink: #cd8dbd;
  --pink-soft: rgba(205, 141, 189, 0.16);
  --text: #eddfee;
  --muted: rgba(237, 223, 238, 0.68);
  --faint: rgba(237, 223, 238, 0.42);
  --rule: rgba(237, 223, 238, 0.12);
  --mono: 'Geist Mono Variable', 'Geist Mono', ui-monospace, monospace;
  --sans: 'Geist Variable', 'Geist', ui-sans-serif, system-ui, sans-serif;
  --ease: cubic-bezier(0.22, 1, 0.36, 1);
  display: grid;
  grid-template-rows: auto 1fr auto;
  min-height: 100dvh;
  background: var(--black);
  color: var(--text);
  font-family: var(--sans);
  -webkit-font-smoothing: antialiased;
}
.cv ::selection { background: var(--pink); color: var(--black); }

/* Header */
.cv-top {
  display: flex; align-items: center; justify-content: space-between; gap: 16px;
  padding: 18px clamp(16px, 4vw, 40px); border-bottom: 1px solid var(--rule);
}
.cv-brand { display: flex; align-items: center; gap: 12px; font-weight: 500; font-size: 15px; letter-spacing: 0.01em; }
.cv-mark { width: 26px; height: 26px; color: var(--pink); }
.cv-top-actions { display: flex; gap: 10px; }
.cv-play, .cv-close, .cv-btn {
  display: inline-flex; align-items: center; gap: 10px; height: 38px; padding: 0 14px;
  border: 1px solid rgba(237, 223, 238, 0.3); border-radius: 6px; background: transparent; color: var(--text);
  font: 500 12px var(--mono); letter-spacing: 0.06em; text-transform: uppercase; cursor: pointer; text-decoration: none;
  transition: border-color 0.25s var(--ease), color 0.25s var(--ease), transform 0.15s var(--ease);
}
.cv-play:hover, .cv-close:hover, .cv-btn:hover:not(:disabled) { border-color: var(--pink); color: var(--pink); }
.cv-play:active, .cv-close:active, .cv-btn:active:not(:disabled) { transform: translateY(1px); }
.cv-play i { font-style: normal; font-size: 10px; }
.cv-x { position: relative; width: 12px; height: 12px; }
.cv-x::before, .cv-x::after { content: ''; position: absolute; left: 50%; top: 0; width: 1.5px; height: 100%; background: currentColor; }
.cv-x::before { transform: rotate(45deg); }
.cv-x::after { transform: rotate(-45deg); }
:is(.cv-play, .cv-close, .cv-btn, .cv-step, .cv-edge, .cv-q):focus-visible { outline: 2px solid var(--pink); outline-offset: 3px; }

/* Body: steps beside the stage */
.cv-body {
  display: grid; grid-template-columns: 240px minmax(0, 1fr); gap: clamp(20px, 3vw, 48px);
  padding: clamp(20px, 3vw, 40px) clamp(16px, 4vw, 40px); max-width: 1440px; width: 100%; margin: 0 auto; box-sizing: border-box;
}
.cv-steps { list-style: none; margin: 0; padding: 0; display: grid; align-content: start; gap: 2px; }
.cv-step {
  display: grid; grid-template-columns: 28px 1fr; align-items: center; gap: 10px; width: 100%;
  padding: 10px 12px; border: 0; border-radius: 6px; background: transparent; color: var(--muted);
  font: 500 15px var(--sans); text-align: left; cursor: pointer; transition: color 0.25s var(--ease), background 0.25s var(--ease);
}
.cv-step:hover { color: var(--text); background: rgba(237, 223, 238, 0.05); }
.cv-step-n {
  display: grid; place-items: center; width: 26px; height: 26px; border-radius: 50%;
  border: 1px solid rgba(237, 223, 238, 0.3); font: 500 11px var(--mono);
}
.cv-step.is-done .cv-step-n { border-color: var(--pink); color: var(--pink); }
.cv-step.is-current { color: var(--text); background: var(--pink-soft); }
.cv-step.is-current .cv-step-n { background: var(--pink); border-color: var(--pink); color: var(--black); }

.cv-main { display: grid; grid-template-rows: auto minmax(0, 1fr) auto; gap: 22px; min-width: 0; }
.cv-caption h2 { margin: 0 0 8px; font: 500 clamp(1.7rem, 1.2rem + 1.6vw, 2.6rem)/1.05 var(--sans); letter-spacing: -0.025em; }
.cv-caption p { margin: 0; max-width: 62ch; color: var(--muted); font-size: 16px; line-height: 1.55; }

.cv-stage { position: relative; min-height: 380px; container-type: inline-size; }

/* The code view */
.cv-code {
  position: relative; display: grid; grid-template-columns: 1fr 1.25fr 1.1fr 0.7fr; gap: clamp(28px, 4vw, 64px); align-items: start;
}
.cv-file { background: var(--ink); border: 1px solid var(--rule); border-radius: 14px; overflow: hidden; min-width: 0; }
.cv-file header { display: flex; flex-wrap: wrap; align-items: baseline; gap: 4px 10px; padding: 12px 14px; border-bottom: 1px solid var(--rule); }
.cv-file-role { font-weight: 600; font-size: 14px; }
.cv-file-path { font: 12px var(--mono); color: var(--muted); }
.cv-file-lang { margin-left: auto; font: 500 10.5px var(--mono); letter-spacing: 0.06em; text-transform: uppercase; color: var(--pink); }
.cv-file pre { margin: 0; padding: 10px 0 12px; overflow: visible; }
.cv-file code { display: grid; font: 12.5px/1.75 var(--mono); }
.cv-line { position: relative; display: grid; grid-template-columns: 30px 1fr; padding-right: 12px; transition: background 0.4s var(--ease); }
.cv-ln { color: rgba(237, 223, 238, 0.28); text-align: right; padding-right: 12px; user-select: none; }
/* Code wraps rather than being cut: the demo is about proof, so every character shows. */
.cv-lt { white-space: pre-wrap; overflow-wrap: anywhere; }
.cv-line.is-marked { background: var(--pink-soft); box-shadow: inset 2px 0 0 var(--pink); }
.cv-note {
  grid-column: 2; justify-self: start; margin: 2px 0 6px; padding: 3px 8px; border-radius: 4px;
  background: var(--pink); color: var(--black); font: 600 11px/1.3 var(--sans); white-space: normal;
  animation: cv-note-in 0.5s var(--ease) backwards;
}
.cv-code:not(.is-step-1) .cv-note { animation: none; }

.cv-db { opacity: 0.45; transition: opacity 0.5s var(--ease); }
.cv-db.is-on { opacity: 1; }
.cv-db-table { display: grid; justify-items: center; gap: 8px; padding: 20px 12px 22px; font: 500 13px var(--mono); }
.cv-db-table svg { width: 40px; height: 44px; fill: none; stroke: var(--pink); stroke-width: 1.6; }

.cv-links { position: absolute; inset: 0; width: 100%; height: 100%; overflow: visible; pointer-events: none; }
.cv-link {
  fill: none; stroke: var(--pink); stroke-width: 2; stroke-dasharray: 1; stroke-dashoffset: 1;
  animation: cv-draw 0.9s var(--ease) forwards; animation-delay: calc(var(--i) * 0.45s + 0.2s);
}
/* Each connection is numbered where it runs, and named in the key below the code. */
.cv-link-marks { position: absolute; inset: 0; margin: 0; padding: 0; list-style: none; pointer-events: none; }
.cv-link-marks li, .cv-key-n {
  display: grid; place-items: center; width: 22px; height: 22px; border-radius: 50%;
  background: var(--pink); color: var(--black); font: 600 11px var(--mono);
}
.cv-link-marks li {
  position: absolute; transform: translate(-50%, -50%); box-shadow: 0 0 0 4px var(--black);
  animation: cv-label-in 0.4s var(--ease) backwards; animation-delay: calc(var(--i) * 0.45s + 0.7s);
}
.cv-link-key {
  grid-column: 1 / -1; display: flex; flex-wrap: wrap; gap: 10px 26px; margin: 4px 0 0; padding: 0; list-style: none;
  color: var(--muted); font-size: 14px;
}
.cv-link-key li { display: flex; align-items: center; gap: 10px; animation: cv-label-in 0.4s var(--ease) backwards; animation-delay: calc(var(--i) * 0.45s + 0.7s); }

/* The map view */
.cv-map { display: grid; gap: 26px; }
.cv-chain { list-style: none; margin: 0; padding: 0; display: grid; grid-template-columns: 1fr auto 1fr auto 1fr auto 1fr; align-items: center; gap: 0; }
.cv-node {
  display: grid; gap: 4px; padding: 18px 16px; min-width: 0; border: 1px solid var(--rule); border-radius: 14px; background: var(--ink);
  transition: border-color 0.4s var(--ease), background 0.4s var(--ease), transform 0.4s var(--ease);
  animation: cv-rise 0.6s var(--ease) backwards;
}
.cv-node:nth-child(3) { animation-delay: 0.1s; }
.cv-node:nth-child(5) { animation-delay: 0.2s; }
.cv-node:nth-child(7) { animation-delay: 0.3s; }
.cv-node-kind { font: 500 10.5px var(--mono); letter-spacing: 0.06em; text-transform: uppercase; color: var(--pink); }
.cv-node-name { font: 500 clamp(15px, 1.3vw, 19px)/1.2 var(--mono); letter-spacing: -0.01em; }
.cv-node-where { font-size: 12.5px; color: var(--muted); }
.cv-node.is-lit { border-color: var(--pink); background: var(--pink-soft); transform: translateY(-3px); }
.cv-edge-slot { display: grid; place-items: center; padding: 0 6px; }
.cv-edge {
  display: grid; justify-items: center; gap: 6px; padding: 6px 4px; border: 0; background: none; color: var(--muted);
  font: 500 10.5px var(--mono); letter-spacing: 0.05em; text-transform: uppercase; cursor: pointer; transition: color 0.25s var(--ease);
}
.cv-edge i { position: relative; display: block; width: clamp(36px, 4vw, 64px); height: 2px; background: currentColor; }
.cv-edge i::after {
  content: ''; position: absolute; right: -1px; top: -4px; width: 8px; height: 8px;
  border-top: 2px solid currentColor; border-right: 2px solid currentColor; transform: rotate(45deg);
}
.cv-edge:hover, .cv-edge.is-selected, .cv-edge.is-lit { color: var(--pink); }

.cv-proof { max-width: 860px; padding: 20px 22px; border-radius: 14px; background: var(--ink); border-left: 2px solid var(--pink); }
.cv-proof-sentence { margin: 0 0 14px; font-size: 18px; line-height: 1.45; }
.cv-proof dl { display: grid; gap: 10px; margin: 0; }
.cv-proof dl div { display: grid; grid-template-columns: 170px minmax(0, 1fr); gap: 12px; }
.cv-proof dt { font: 500 10.5px/1.9 var(--mono); letter-spacing: 0.06em; text-transform: uppercase; color: var(--faint); }
.cv-proof dd { margin: 0; color: var(--muted); font-size: 14px; line-height: 1.55; }
.cv-proof code { font: 12.5px/1.6 var(--mono); color: var(--text); overflow-wrap: anywhere; }

.cv-ask { display: grid; gap: 16px; }
.cv-questions { display: flex; flex-wrap: wrap; gap: 10px; }
.cv-q {
  padding: 12px 16px; border: 1px solid rgba(237, 223, 238, 0.3); border-radius: 6px; background: transparent; color: var(--text);
  font: 500 15px var(--sans); cursor: pointer; transition: border-color 0.25s var(--ease), background 0.25s var(--ease);
}
.cv-q:hover, .cv-q.is-on { border-color: var(--pink); background: var(--pink-soft); }
.cv-answer { margin: 0; max-width: 70ch; color: var(--muted); font-size: 16px; line-height: 1.55; min-height: 3em; }

/* Walkthrough navigation */
.cv-nav { display: flex; align-items: center; gap: 14px; }
.cv-count { font: 500 12px var(--mono); color: var(--faint); }
.cv-btn:disabled { opacity: 0.35; cursor: default; }
.cv-btn-primary { background: var(--pink); border-color: var(--pink); color: var(--black); }
.cv-btn-primary:hover:not(:disabled) { background: #dcaad0; border-color: #dcaad0; color: var(--black); }

.cv-foot {
  display: flex; flex-wrap: wrap; align-items: baseline; justify-content: space-between; gap: 8px 24px;
  padding: 16px clamp(16px, 4vw, 40px) 22px; border-top: 1px solid var(--rule); color: var(--faint); font-size: 13px; line-height: 1.5;
}
.cv-foot p { margin: 0; max-width: 80ch; }
.cv-foot a { color: var(--pink); text-underline-offset: 3px; }

/* Transitions between the code and the map */
.cv-fade-enter-active, .cv-fade-leave-active { transition: opacity 0.45s var(--ease), transform 0.45s var(--ease); }
.cv-fade-leave-active { position: absolute; inset: 0; }
.cv-fade-enter-from { opacity: 0; transform: translateY(12px); }
.cv-fade-leave-to { opacity: 0; transform: scale(0.97); }

/* The stage's own width decides its columns, so the steps list beside it is allowed for. */
@container (max-width: 1080px) {
  .cv-code { grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 56px 40px; }
}
@container (max-width: 560px) {
  .cv-code { grid-template-columns: minmax(0, 1fr); gap: 44px; }
}
/* The map reads top to bottom when there is no room for four parts in a row;
   where there is room beside it, its proof or questions sit to the right. */
@container (max-width: 940px) and (min-width: 561px) {
  .cv-map { grid-template-columns: minmax(200px, 280px) minmax(0, 1fr); align-items: start; }
  .cv-node { padding: 12px 14px; }
}
@container (max-width: 940px) {
  .cv-chain { grid-template-columns: minmax(0, 1fr); max-width: 520px; }
  .cv-edge-slot { justify-items: start; padding: 4px 0 4px 22px; }
  .cv-edge { grid-template-columns: auto auto; align-items: center; gap: 12px; }
  .cv-edge i { width: 2px; height: 30px; order: -1; }
  .cv-edge i::after { right: -4px; top: auto; bottom: -1px; transform: rotate(135deg); }
}

@keyframes cv-draw { to { stroke-dashoffset: 0; } }
@keyframes cv-note-in { from { opacity: 0; transform: translateY(4px); } }
@keyframes cv-label-in { from { opacity: 0; } }
@keyframes cv-rise { from { opacity: 0; transform: translateY(14px); } }

/* Reduced motion: every state, no movement. */
.cv-reduced *, .cv-reduced *::before, .cv-reduced *::after { animation: none !important; transition: none !important; }
.cv-reduced .cv-link { stroke-dashoffset: 0; }

/* Narrower screens */
@media (max-width: 1100px) {
  .cv-body { grid-template-columns: minmax(0, 1fr); }
  .cv-steps { grid-auto-flow: column; grid-auto-columns: max-content; overflow-x: auto; padding-bottom: 4px; }
}
@media (max-width: 720px) {
  .cv-top { flex-wrap: wrap; }
  .cv-play span { display: none; }
  .cv-step-title { white-space: nowrap; }
  .cv-proof dl div { grid-template-columns: minmax(0, 1fr); gap: 2px; }
}
</style>
