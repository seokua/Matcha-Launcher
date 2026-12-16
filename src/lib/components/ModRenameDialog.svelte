<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import WandSparkles from '@lucide/svelte/icons/wand-sparkles';
  import { api } from '../api';
  import { errorText } from '../api/bridge';
  import { app } from '../stores/app.svelte';
  import type { ModRenamePreview } from '../types';
  import WorkDialog from './WorkDialog.svelte';

  let { ids, gameRoot, onclose, onrenamed }: { ids: string[]; gameRoot: string; onclose: () => void; onrenamed?: (changes: { id: string; newId: string }[]) => void } = $props();
  const single = $derived(ids.length === 1);
  let draft = $state(untrack(() => app.mod(ids[0])?.file.split(/[\\/]/).pop() ?? ''));
  let plan = $state<ModRenamePreview | null>(null);
  let loading = $state(false);
  let error = $state('');
  const locked = $derived(loading || !!app.busy);
  const count = $derived(plan?.changes.filter(c => c.changed).length ?? 0);

  onMount(() => { if (!single) void preview(true); });
  async function preview(automatic: boolean) {
    if (locked) return;
    loading = true; error = ''; plan = null;
    try {
      const result = await api.previewModRename(ids, gameRoot, automatic, draft);
      plan = result;
      if (single && automatic) draft = result.changes[0].newName;
    } catch (e) { error = errorText(e); }
    finally { loading = false; }
  }
  async function save() {
    if (!plan || locked || !count) return;
    error = '';
    const result = await app.perform('重命名 VPK', () => api.applyModRename(plan!), 'VPK 文件名已更新');
    if (result) { onrenamed?.(result.changes); onclose(); }
    else { error = app.error || '重命名失败，请重新预览。'; plan = null; }
  }
</script>

<WorkDialog title={single ? '重命名 VPK' : '一键命名 VPK'} lead="修改实际文件名，同时更新方案、分类、收藏和下载记录。" wide {locked} {onclose}>
  {#snippet symbol()}<WandSparkles size={24} />{/snippet}
  {#if single}
    <label class="field">文件名
      <input bind:value={draft} disabled={locked} autocomplete="off" spellcheck="false" oninput={() => { plan = null; error = ''; }} />
    </label>
    <div class="actions">
      <button class="btn tonal" disabled={locked} onclick={() => preview(true)}><WandSparkles size={14} />使用 Mod 标题命名</button>
      <button class="btn" disabled={locked || !draft.trim()} onclick={() => preview(false)}>预览文件名</button>
    </div>
  {:else}
    <p class="note">按各自的 Mod 标题命名，自动处理非法字符和同名文件。</p>
  {/if}
  {#if plan}
    <div class="files">
      {#each plan.changes as change (change.id)}
        <div class="file"><span>{change.oldName}</span><strong>→ {change.newName}</strong><small>{change.changed ? `${change.files.length} 个文件一起更新` : '文件名相同，无需修改'}</small></div>
      {/each}
    </div>
  {/if}
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#snippet footer()}
    <button class="btn ghost" disabled={locked} onclick={onclose}>取消</button>
    {#if !single}<button class="btn" disabled={locked} onclick={() => preview(true)}>重新预览</button>{/if}
    <button class="btn primary" disabled={locked || !plan || !count} onclick={save}>{locked ? '处理中…' : `确认命名${single ? '' : ` ${count} 个 VPK`}`}</button>
  {/snippet}
</WorkDialog>

<style>
  .field { display: grid; gap: 8px; font-weight: 600; }
  input { width: 100%; min-height: 42px; padding: 8px 12px; }
  .actions { display: flex; gap: 8px; flex-wrap: wrap; margin-block: 12px; }
  .files { display: grid; gap: 8px; max-height: 350px; overflow: auto; margin-top: 12px; }
  .file { display: grid; gap: 5px; padding: 12px; border-radius: 10px; background: var(--md-surface-container-low); overflow-wrap: anywhere; }
  small, .note { color: var(--fg-2); font-size: 12px; }
  .error { color: var(--danger); overflow-wrap: anywhere; }
</style>
