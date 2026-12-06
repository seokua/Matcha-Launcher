<script lang="ts">
  import { appIcon } from '../resources';
  import { app } from '../stores/app.svelte';
  import { finishWelcome } from '../stores/welcome.svelte';
  import GameRoot from '../settings/GameRoot.svelte';
  import WindowLooks from '../settings/WindowLooks.svelte';
  import SavedGameSettings from '../settings/SavedGameSettings.svelte';
  import ArrowRight from '@lucide/svelte/icons/arrow-right';
  import ChevronLeft from '@lucide/svelte/icons/chevron-left';
  let step = $state(0);
</script>

<div class="welcome">
  <div class="welcome-card">
    <header><img src={appIcon} width="48" height="48" alt="" /><span>Matcha</span><button class="btn ghost" onclick={finishWelcome}>跳过</button></header>
    <div class="progress" aria-label="设置进度">{#each [0, 1, 2] as n}<i class:on={n <= step}></i>{/each}</div>
    <div class="content">
      {#if step === 0}<GameRoot />
      {:else if step === 1}<WindowLooks />
      {:else}<SavedGameSettings />{/if}
    </div>
    <footer>
      <button class="btn ghost" disabled={step === 0} onclick={() => step--}><ChevronLeft size={16} />上一步</button>
      <button class="btn primary" disabled={!app.ready} onclick={() => step === 2 ? finishWelcome() : step++}>{step === 2 ? '进入 Matcha' : '下一步'}<ArrowRight size={16} /></button>
    </footer>
  </div>
</div>

<style>
  .welcome { position: fixed; z-index: 40; inset: 0; display: grid; place-items: center; background: color-mix(in srgb, var(--bg) 85%, transparent); }
  .welcome-card { width: min(760px, 90vw); max-height: 90vh; overflow: auto; background: var(--island); border: 1px solid var(--island-line); border-radius: var(--r-island); padding: 28px; }
  header { display: flex; align-items: center; gap: 14px; font-size: 28px; }
  header button { margin-left: auto; }
  .progress { display: flex; gap: 8px; margin: 24px 0; }
  .progress i { height: 3px; flex: 1; border-radius: 4px; background: var(--line); }
  .progress i.on { background: var(--accent); }
  .content { min-height: 270px; }
  footer { display: flex; justify-content: space-between; margin-top: 24px; }
</style>
