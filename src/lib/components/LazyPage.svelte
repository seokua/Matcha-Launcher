<script lang="ts">
  import type { Component } from 'svelte';
  import LoaderCircle from '@lucide/svelte/icons/loader-circle';
  let { load }: { load: () => Promise<{ default: Component }> } = $props();
  let attempt = $state(0);
  const page = $derived.by(() => { attempt; return load(); });
</script>

{#await page}
  <div class="pending" role="status" aria-label="加载页面"><LoaderCircle size={20} class="spin" /></div>
{:then module}
  <module.default />
{:catch}
  <div class="pending"><button class="btn" onclick={() => attempt++}>重新加载</button></div>
{/await}

<style>
  .pending { display: grid; place-items: center; height: 100%; color: var(--fg-3); }
</style>
