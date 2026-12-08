<script setup lang="ts">
// A real Cartograph map in layers: the visualizer's last step ("A real
// project") and the home page's product section.
//
// The data is Cartograph's actual output for Flagsmith at 899aa38, exported
// from the browser explorer's API (docs/public/visualizer/flagsmith-map.json):
// every dot is a node, every line a proven relationship, and each dot's place
// on its floor comes from Cartograph's own layout (ADR-0015), drawn to fit.
// The floors (screens, API, server code, tables) and the colours are a
// presentation choice, and the caption says so.
//
// The drawing is the shared module in ./map3d (cartograph-tui's browser map
// uses the same one). It needs WebGL and the window, so it loads in the
// browser only, after the component mounts; with `lazy`, only once the map
// comes near the screen. `still` stops its travelling packets (the home
// page's Pause motion). `scroll-zoom="click"` keeps the wheel scrolling the page
// until the reader clicks into the map.
import { onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { withBase } from 'vitepress'

export type MapData = {
  repository: string
  commit?: string
  files: number
  totals: { nodes: number; edges: number; refused: number }
  nodes: unknown[]
}

const props = withDefaults(defineProps<{ lazy?: boolean; still?: boolean; caption?: boolean; scrollZoom?: 'always' | 'click' }>(), {
  lazy: false,
  scrollZoom: 'always',
  still: false,
  caption: true,
})
const emit = defineEmits<{ data: [MapData] }>()

const host = ref<HTMLElement | null>(null)
const data = ref<MapData | null>(null)
const failed = ref(false)
let map: { destroy(): void; setMotion(on: boolean): void } | null = null
let io: IntersectionObserver | null = null
const n = (v: number) => v.toLocaleString('en-GB')

async function build() {
  try {
    const mod = await import('./map3d/map3d.js')
    if (host.value && data.value && !map) map = mod.createMap3D(host.value, data.value, { still: props.still, scrollZoom: props.scrollZoom })
  } catch {
    failed.value = true
  }
}

onMounted(async () => {
  try {
    const res = await fetch(withBase('/visualizer/flagsmith-map.json'))
    if (!res.ok) throw new Error(String(res.status))
    data.value = await res.json()
    emit('data', data.value as MapData)
  } catch {
    failed.value = true
    return
  }
  if (!props.lazy || !('IntersectionObserver' in window)) return build()
  io = new IntersectionObserver(
    (entries) => {
      if (!entries.some((e) => e.isIntersecting)) return
      io?.disconnect()
      io = null
      build()
    },
    { rootMargin: '300px 0px' },
  )
  if (host.value) io.observe(host.value)
})
watch(
  () => props.still,
  (s) => map?.setMotion(!s),
)
onBeforeUnmount(() => {
  io?.disconnect()
  map?.destroy()
})
</script>

<template>
  <div class="m3d">
    <div ref="host" class="m3d-host">
      <p class="m3d-state">{{ failed ? 'The map could not be loaded.' : 'Loading the map…' }}</p>
    </div>
    <p v-if="data && caption" class="m3d-caption">
      Cartograph’s real map of {{ data.repository }} (open source<template v-if="data.commit">, commit {{ data.commit }}</template>):
      {{ n(data.files) }} files, {{ n(data.totals.nodes) }} parts, {{ n(data.totals.edges) }} proven links. Each dot keeps the
      direction and order from the centre that Cartograph’s own layout gives it, drawn to fit, and dots that would cover each
      other are nudged a little apart; the floors and colours group code by its place in the stack. Drag to turn,
      {{ scrollZoom === 'click' ? 'click the map, then scroll to zoom' : 'scroll to zoom' }}, click a dot to follow its links, or
      switch to Flat for the map seen from above.
    </p>
  </div>
</template>

<style scoped>
.m3d { display: grid; gap: 12px; }
.m3d-host { height: clamp(480px, 72vh, 760px); }
.m3d-state { display: grid; place-items: center; height: 100%; margin: 0; border: 1px solid rgba(237, 223, 238, 0.1); border-radius: 14px; color: rgba(237, 223, 238, 0.6); }
.m3d-caption { margin: 0; max-width: 90ch; color: rgba(237, 223, 238, 0.66); font-size: 13px; line-height: 1.5; }
@media (max-width: 760px) {
  .m3d-host { height: auto; }
  .m3d-state { min-height: 62vh; }
}
</style>
