<script lang="ts">
  import { app } from '../stores/app.svelte';
  import LazyPage from '../components/LazyPage.svelte';
  import Browser from './Browser.svelte';

  const web = $derived(app.route === 'browser');
  const source = $derived(web ? app.browserOrigin : app.route);
  const pages = {
    workshop: () => import('./Workshop.svelte'),
    bilibili: () => import('./Bilibili.svelte'),
    gamemaps: () => import('./GameMaps.svelte'),
  };
</script>

{#if source === 'workshop' || source === 'bilibili' || source === 'gamemaps'}
  <!-- Keep just the source being browsed, including its detail, filters and scroll position. -->
  <div class="source" class:covered={web} inert={web}>
    <LazyPage load={pages[source]} />
  </div>
{/if}
<Browser />

<style>
  .source { height: 100%; }
  .covered { visibility: hidden; }
</style>
