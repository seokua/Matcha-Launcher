<script lang="ts">
  import { untrack } from 'svelte';
  import Layers from '@lucide/svelte/icons/layers';
  import FolderSearch from '@lucide/svelte/icons/folder-search';
  import { app } from '../stores/app.svelte';
  import { api } from '../api';
  import type { ModCollection } from '../types';
  import WorkDialog from './WorkDialog.svelte';
  let { collection, ids = [], edit = false, gameRoot, onclose, onfile }: { collection?: ModCollection; ids?: string[]; edit?: boolean; gameRoot: string; onclose: () => void; onfile: (id: string) => void } = $props();
  let editing = $state(untrack(() => edit || !collection));
  let name = $state(untrack(() => collection?.name ?? (app.mod(ids[0])?.sourceTitle ?? '地图合集').replace(/\s*\[?part\s*\d+(?:\s*(?:of|\/)\s*\d+)?\]?\s*$/i, '').trim()));
  let chosen = $state<string[]>(untrack(() => [...(collection?.modIds ?? ids)]));
  let query = $state('');
  let error = $state('');
  const locked = $derived(!!app.busy);
  const members = $derived((collection?.modIds ?? chosen).map(id => ({ id, mod: app.mod(id) })));
  const missing = $derived(members.filter(m => !m.mod).length);
  const size = $derived(members.reduce((n,m) => n + (m.mod?.sizeMB ?? 0),0));
  const options = $derived(app.mods.filter(m => m.kind !== 'platform-package' && (!query.trim() || `${m.title} ${m.file}`.toLowerCase().includes(query.trim().toLowerCase()))));
  const invalid = $derived(!name.trim() || chosen.length < 2);
  function choose(id: string) { chosen = chosen.includes(id) ? chosen.filter(value => value !== id) : [...chosen,id]; }
  async function save() {
    if (locked || invalid) return;
    const saved = await app.perform('保存地图合集', () => api.saveModCollection({ ...(collection ? { id: collection.id } : {}),name,modIds:chosen },gameRoot),'地图合集已保存');
    if (saved) onclose(); else error = app.error || '保存失败，请重试。';
  }
  async function dissolve() {
    if (!collection || locked) return;
    if (!await app.confirm('解散地图合集？',`「${collection.name}」的文件恢复为单独卡片，VPK 和方案成员保留。`,'解散合集')) return;
    const saved = await app.perform('解散地图合集',() => api.dissolveModCollection(collection!.id,gameRoot),'地图合集已解散');
    if (saved) onclose(); else error = app.error || '解散失败，请重试。';
  }
</script>

<WorkDialog title={collection ? '地图合集' : '创建地图合集'} lead="一张卡片管理多个 VPK，文件独立保留。" wide {locked} {onclose}>
  {#snippet symbol()}<Layers size={23}/>{/snippet}
  {#if editing}
    <label class="field">地图名称<input bind:value={name} maxlength="200" disabled={locked}/></label>
    <label class="field">成员搜索<input bind:value={query} placeholder="搜索 Mod 名称或文件名" disabled={locked}/></label>
    <p class="note">已选 {chosen.length} 个 VPK；保存后保留手动选择，后续下载不会覆盖本次调整。</p>
    <div class="members">
      {#each options as mod (mod.id)}
        <label class="option"><input type="checkbox" checked={chosen.includes(mod.id)} disabled={locked} onchange={() => choose(mod.id)}/><span><strong>{mod.title}</strong><small>{mod.file}</small></span><small>{mod.sizeMB.toFixed(1)} MiB</small></label>
      {/each}
      {#each chosen.filter(id => !app.mod(id)) as id (id)}<label class="option"><input type="checkbox" checked disabled={locked} onchange={() => choose(id)}/><span>{id}<small>文件缺失</small></span></label>{/each}
    </div>
  {:else}
    <h3>{collection?.name}</h3><p class="note">{members.length} 个 VPK · {size.toFixed(1)} MiB{collection?.automatic ? ' · 自动归组' : ' · 手动合集'}</p>
    {#if missing}<p class="error">缺少 {missing} 个文件，下载完整后再启用地图。</p>{/if}
    <div class="members">
      {#each members as { id, mod } (id)}
        {@const shared = app.modCollections.filter(g => g.id !== collection?.id && g.modIds.includes(id)).length}
        <div class="member"><span><strong>{mod?.title ?? id}</strong><small>{mod?.file ?? '文件尚未下载或已移除'}</small>
          {#if shared}<small>另有 {shared} 个地图合集引用此文件</small>{/if}
          {#if mod?.error}<small class="error">{mod.error}</small>{/if}
        </span>
          {#if mod}<button class="btn sm ghost" onclick={() => { onclose(); onfile(id); }}>查看 VPK</button>
            {#if mod.absolutePath}<button class="icon-btn" title="在资源管理器中显示" onclick={() => app.reveal(mod.absolutePath!)}><FolderSearch size={15}/></button>{/if}{/if}
        </div>
      {/each}
    </div>
  {/if}
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#snippet footer()}
    {#if collection}<button class="btn ghost" disabled={locked} onclick={dissolve}>解散合集</button>{/if}
    <button class="btn ghost" disabled={locked} onclick={onclose}>关闭</button>
    {#if editing}<button class="btn primary" disabled={locked || invalid} onclick={save}>保存合集</button>
    {:else}<button class="btn primary" disabled={locked} onclick={() => editing = true}>调整名称与成员</button>{/if}
  {/snippet}
</WorkDialog>

<style>
  .field { display: grid; gap: 7px; margin-bottom: 12px; font-weight: 600; }
  .field input { min-height: 40px; padding: 8px 12px; }
  .members { display: grid; gap: 6px; max-height: 390px; overflow: auto; }
  .member, .option { display: flex; align-items: center; gap: 10px; padding: 12px; border-radius: 9px; background: var(--md-surface-container-low); }
  .member > span, .option > span { flex: 1; min-width: 0; display: grid; gap: 4px; overflow-wrap: anywhere; }
  .option { cursor: pointer; }
  small, .note { font-size: 12px; color: var(--fg-2); }
  .error { color: var(--danger); overflow-wrap: anywhere; }
  h3 { margin: 0 0 8px; }
</style>
