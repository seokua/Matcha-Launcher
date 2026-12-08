<script lang="ts">
  import { untrack } from 'svelte';
  import Package from '@lucide/svelte/icons/package';
  import FolderOpen from '@lucide/svelte/icons/folder-open';
  import LoaderCircle from '@lucide/svelte/icons/loader-circle';
  import WorkDialog from './WorkDialog.svelte';
  import { app, mib } from '../stores/app.svelte';
  import { api } from '../api';
  import { errorText, pickDirectory } from '../api/bridge';
  import type { ModExportPreview } from '../types';
  let { ids, onclose }: { ids: string[]; onclose: () => void } = $props();
  const chosen = untrack(() => [...ids]);
  const root = untrack(() => app.game.root);
  let name = $state(untrack(() => (app.mod(chosen[0])?.title ?? 'Mod').replace(/\s*\(?Part\s*\d+(?:\s*(?:of|\/)\s*\d+)?\)?/i, '').trim().slice(0, 60)));
  let mode = $state<'distribution' | 'server'>('distribution');
  let phase = $state<'edit' | 'reading' | 'preview' | 'sending'>('edit');
  let preview = $state<ModExportPreview | null>(null);
  let error = $state('');
  let acknowledge = $state(false);
  let target = $state(untrack(() => { try { return localStorage.getItem('matcha.mod-export-target') ?? ''; } catch { return ''; } }));
  const locked = $derived(phase === 'reading' || phase === 'sending');
  async function readPreview() {
    phase = 'reading'; error = '';
    try { preview = await api.modExportPreview(chosen, name, mode, root); acknowledge = false; phase = 'preview'; }
    catch (e) { error = errorText(e); phase = 'edit'; }
  }
  async function chooseDirectory() {
    try { const dir = await pickDirectory('选择打包导出的输出目录'); if (dir) target = dir; }
    catch (e) { error = errorText(e); }
  }
  async function start() {
    if (!preview || !target) return;
    phase = 'sending'; error = '';
    try {
      await api.modExportStart(preview, target, acknowledge);
      try { localStorage.setItem('matcha.mod-export-target', target); } catch { /* session only */ }
      app.toast('开始打包导出，进度和成品在「下载」页'); onclose(); app.route = 'downloads';
    } catch (e) { error = errorText(e); phase = 'preview'; }
  }
</script>

<WorkDialog title="命名打包导出" lead="从所选 VPK 生成独立副本，本地文件、分类、收藏和方案保持。" wide {locked} {onclose}>
  {#snippet symbol()}<Package size={22}/>{/snippet}
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if phase === 'edit' || phase === 'reading'}
    <label class="name">导出名称<input bind:value={name} maxlength="60" disabled={locked}/></label>
    <div class="modes">
      <label><input type="radio" bind:group={mode} value="distribution" disabled={locked}/><span><strong>完整分发包</strong><small>保留全部原始 VPK 内容，便于分享和客户端安装。</small></span></label>
      <label><input type="radio" bind:group={mode} value="server" disabled={locked}/><span><strong>服务器精简包</strong><small>删除客户端贴图、声音和部分模型数据，保留 BSP、NAV、脚本与碰撞资源；检查并提示字典缺失。</small></span></label>
    </div>
    <div class="files">{#each chosen as id}<p>{app.mod(id)?.title ?? id}</p>{/each}</div>
  {:else if preview}
    <p><strong>{name}</strong> · {mode === 'server' ? '服务器精简' : '完整分发'} · {preview.files.length} 个文件</p>
    <div class="files">
      {#each preview.files as file}
        <div class="file"><span>{file.title}<small>{file.originalName}</small></span><strong class="mono">{file.name}</strong>
          <small>{mib(file.bytes)}{file.server ? ` · 将删除 ${file.server.removedFiles} 个资源，约 ${mib(file.server.removedBytes)}` : ''}</small>
          {#if file.server}{#each file.server.dictionaries as chapter}<small class:error={chapter.status !== 'present'}>{chapter.path} · {chapter.status === 'present' ? '字典存在' : chapter.status === 'missing' ? '字典缺失，本次不修复' : '字典无法核实'}{chapter.message ? `：${chapter.message}` : ''}</small>{/each}{/if}
        </div>
      {/each}
    </div>
    {#each preview.warnings as warning}<p class="error">{warning}</p>{/each}
    {#if preview.needsAcknowledgment}<label class="ack"><input type="checkbox" bind:checked={acknowledge}/>已核对提示，按当前所选文件导出</label>{/if}
    <p class="note">ZIP 直接保存到所选目录，包内仅包含命名后的 VPK 文件。</p>
    {#if mode === 'server'}<p class="note">服务器 ZIP 每包不超过 2 GiB，必要时生成多个独立包，需要全部上传。缺失字典只提示，不自动修复。</p>{/if}
    <div class="target"><span class="mono">{target || '请选择输出目录'}</span><button class="btn sm" disabled={locked} onclick={chooseDirectory}><FolderOpen size={14}/>选择目录</button></div>
  {/if}
  {#snippet footer()}
    {#if phase === 'edit' || phase === 'reading'}
      <button class="btn ghost" disabled={locked} onclick={onclose}>取消</button>
      <button class="btn primary" disabled={locked || !name.trim()} onclick={readPreview}>{#if locked}<LoaderCircle size={14} class="spin"/>{/if}预览导出</button>
    {:else}
      <button class="btn ghost" disabled={locked} onclick={() => { phase = 'edit'; preview = null; }}>修改选项</button>
      <button class="btn primary" disabled={locked || !target || (preview?.needsAcknowledgment && !acknowledge)} onclick={start}>开始导出</button>
    {/if}
  {/snippet}
</WorkDialog>

<style>
  .name { display: grid; gap: 7px; }
  .name input { padding: 9px; background: var(--md-surface-container-low); border: 1px solid var(--line); border-radius: 8px; }
  .modes, .files { display: grid; gap: 8px; margin: 12px 0; }
  .modes label { display: flex; align-items: center; gap: 9px; padding: 12px; border: 1px solid var(--line); border-radius: 10px; cursor: pointer; }
  .modes span { display: grid; gap: 5px; }
  .file { display: grid; gap: 5px; padding: 10px; border-radius: 9px; background: var(--md-surface-container-low); overflow-wrap: anywhere; }
  .file span small { display: block; }
  small, .note { color: var(--fg-2); font-size: 12px; }
  .error { color: var(--danger); overflow-wrap: anywhere; }
  .target { display: flex; gap: 12px; align-items: center; margin-top: 12px; }
  .ack { display: flex; align-items: center; gap: 6px; }
  .target span { flex: 1; overflow-wrap: anywhere; }
</style>
