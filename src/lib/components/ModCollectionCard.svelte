<script lang="ts">
  import Layers from '@lucide/svelte/icons/layers';
  import ChevronRight from '@lucide/svelte/icons/chevron-right';
  import type { Mod, ModCollection, Profile } from '../types';
  import ModThumb from './ModThumb.svelte';
  import Toggle from './Toggle.svelte';
  import { app } from '../stores/app.svelte';
  let { collection, members, profile, selected, view, lib = false, onopen, onselect, onmenu, ontoggle }: {
    collection: ModCollection; members: Mod[]; profile: Profile; selected: string[]; view: 'grid' | 'list'; lib?: boolean;
    onopen: () => void; onselect: () => void; onmenu: (e: MouseEvent) => void; ontoggle: (enabled: boolean) => void;
  } = $props();
  const cover = $derived(members.find(m => m.hasThumbnail) ?? members[0]);
  const picked = $derived(members.length > 0 && members.every(m => selected.includes(m.id)));
  const enabled = $derived(members.filter(m => profile.modIds.includes(m.id)).length);
  const missing = $derived(collection.modIds.length - members.length);
  const on = $derived(!missing && enabled === members.length && members.length > 0);
  const size = $derived(members.reduce((n, m) => n + m.sizeMB, 0));
  const broken = $derived(members.some(m => m.error));
  function click(e: MouseEvent) { if (e.ctrlKey || e.metaKey || e.shiftKey) onselect(); else onopen(); }
</script>

<div class="collection" class:tile={view === 'grid'} class:line={view === 'list'} class:picked data-mod-collection={collection.id}
  role="button" tabindex="0" aria-label={`地图合集 ${collection.name}`} onclick={click} oncontextmenu={onmenu}
  onkeydown={(e) => { if (e.target !== e.currentTarget) return; if (e.key === 'Enter') onopen(); if (e.key === ' ') { e.preventDefault(); onselect(); } }}>
  <div class="cover">{#if cover}<ModThumb mod={cover}/>{:else}<Layers size={30}/>{/if}
    <input type="checkbox" checked={picked} aria-label={`选择地图合集 ${collection.name}`} onclick={(e) => e.stopPropagation()} onchange={onselect}/>
    <span class="tag"><Layers size={12}/>地图合集</span>
  </div>
  <div class="body"><strong title={collection.name}>{collection.name}</strong>
    <span class="summary">{collection.modIds.length} 个 VPK · {size.toFixed(1)} MiB</span>
    {#if missing}<span class="warn">缺少 {missing} 个文件</span>{:else if broken}<span class="warn">有文件无法解析</span>{/if}
  </div>
  <div class="state"><span>{lib ? '展开查看文件' : enabled === members.length && !missing ? '全部启用' : enabled ? `已启用 ${enabled}/${collection.modIds.length}` : '已停用'}</span>
    {#if !lib}<span onclick={(e) => e.stopPropagation()} role="presentation"><Toggle {on} disabled={!!app.busy || (!on && (!!missing || broken))} onchange={() => ontoggle(!on)} label={`方案启用地图合集 ${collection.name}`}/></span>{:else}<ChevronRight size={15}/>{/if}
  </div>
</div>

<style>
  .collection { border: 1px solid var(--line); background: var(--md-surface-container-low); border-radius: 12px; cursor: pointer; min-width: 0; overflow: hidden; }
  .collection:hover { border-color: var(--md-primary); }
  .collection:focus-visible { outline: 2px solid var(--md-primary); outline-offset: 2px; }
  .picked { border-color: var(--md-primary); background: var(--md-secondary-container); }
  .tile { padding: 8px; }
  .cover { position: relative; overflow: hidden; border-radius: 8px; aspect-ratio: 16/10; background: var(--bg-2); }
  input { position: absolute; top: 8px; left: 8px; z-index: 2; width: 16px; height: 16px; }
  .tag { position: absolute; bottom: 7px; left: 7px; display: flex; gap: 4px; align-items: center; padding: 4px 6px; border-radius: 6px; background: var(--md-surface-container); font-size: 11px; }
  .body { display: grid; gap: 5px; min-width: 0; padding: 10px 3px 4px; }
  strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .summary, .state { font-size: 12px; color: var(--fg-2); }
  .state { display: flex; justify-content: space-between; align-items: center; padding: 7px 3px 3px; gap: 8px; }
  .warn { font-size: 12px; color: var(--danger); }
  .line { display: grid; grid-template-columns: 80px minmax(100px,1fr) auto; align-items: center; gap: 12px; border-radius: 8px; padding: 7px 10px; }
  .line .cover { width: 80px; }
  .line .tag { font-size: 9px; padding: 2px; bottom: 2px; left: 2px; }
  .line .tag :global(svg) { display: none; }
  .line .state { min-width: 150px; }
</style>
