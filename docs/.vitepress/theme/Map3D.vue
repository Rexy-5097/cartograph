<script setup lang="ts">
// A real Cartograph map in layers: the visualizer's last step ("A real project").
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
// browser only, after the component mounts.
import { onBeforeUnmount, onMounted, ref } from 'vue'
import { withBase } from 'vitepress'

type MapData = {
  repository: string
  commit?: string
  files: number
  totals: { nodes: number; edges: number; refused: number }
  nodes: unknown[]
}

const host = ref<HTMLElement | null>(null)
const data = ref<MapData | null>(null)
const failed = ref(false)
let map: { destroy(): void } | null = null
const n = (v: number) => v.toLocaleString('en-GB')

onMounted(async () => {
  try {
    const [res, mod] = await Promise.all([fetch(withBase('/visualizer/flagsmith-map.json')), import('./map3d/map3d.js')])
    if (!res.ok) throw new Error(String(res.status))
    data.value = await res.json()
    if (host.value && data.value) map = mod.createMap3D(host.value, data.value, {})
  } catch {
    failed.value = true
  }
})
onBeforeUnmount(() => map?.destroy())
</script>

<template>
  <div class="m3d">
    <div ref="host" class="m3d-host">
      <p class="m3d-state">{{ failed ? 'The map could not be loaded.' : 'Loading the map…' }}</p>
    </div>
    <p v-if="data" class="m3d-caption">
      Cartograph’s real map of {{ data.repository }} (open source<template v-if="data.commit">, commit {{ data.commit }}</template>):
      {{ n(data.files) }} files, {{ n(data.totals.nodes) }} parts, {{ n(data.totals.edges) }} proven links. Each dot sits where
      Cartograph’s own layout puts it, drawn to fit; the floors and colours group code by its place in the stack. Drag to turn,
      scroll to zoom, click a dot to follow its links, or switch to Flat for the map seen from above.
    </p>
  </div>
</template>

<style scoped>
.m3d { display: grid; gap: 12px; }
.m3d-host { height: clamp(480px, 72vh, 760px); }
.m3d-state { display: grid; place-items: center; height: 100%; margin: 0; border: 1px solid rgba(237, 223, 238, 0.1); border-radius: 14px; color: rgba(237, 223, 238, 0.6); }
.m3d-caption { margin: 0; max-width: 90ch; color: rgba(237, 223, 238, 0.5); font-size: 13px; line-height: 1.5; }
@media (max-width: 760px) {
  .m3d-host { height: auto; }
}
</style>
