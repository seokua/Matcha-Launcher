<script lang="ts">
  // 设置页「启动器」：启动游戏后窗口怎么办、关闭按钮和开机自启。
  import { onMount } from 'svelte';
  import Toggle from '../components/Toggle.svelte';
  import { desktop } from '../api/bridge';
  import { launcherApi, type LauncherBehavior } from '../api/launcher';
  import { prefs } from '../stores/prefs.svelte';
  import { app } from '../stores/app.svelte';
  import { settingsEpoch } from '../stores/settings-sync.svelte';

  let behavior = $state<LauncherBehavior | null>(null);
  let saving = $state(false);
  async function load() {
    if (!desktop) return;
    const r = await launcherApi.behavior();
    if (r.ok) behavior = r.value; else app.toast(r.error);
  }
  onMount(load);
  // 启动器设置发生变化后重读一次
  let seenEpoch = settingsEpoch['launcher-behavior'];
  $effect(() => { const e = settingsEpoch['launcher-behavior']; if (e !== seenEpoch) { seenEpoch = e; void load(); } });
  async function set(patch: Partial<LauncherBehavior>) {
    if (!behavior || saving) return;
    saving = true;
    const r = await launcherApi.setBehavior(patch);
    saving = false;
    if (r.ok) behavior = r.value; else app.toast(r.error);
  }
</script>

<section id="set-launcher">
  <h2>启动器</h2>
  <div class="card">
    <div class="line">
      <div class="lt"><b>启动游戏后</b>{#if prefs.afterLaunch === 'minimize'}<span class="sub">游戏退出后恢复窗口</span>{/if}</div>
      <div class="seg" role="radiogroup" aria-label="启动游戏后">
        <button role="radio" aria-checked={prefs.afterLaunch === 'keep'} class:on={prefs.afterLaunch === 'keep'} onclick={() => (prefs.afterLaunch = 'keep')}>保持窗口</button>
        <button role="radio" aria-checked={prefs.afterLaunch === 'minimize'} class:on={prefs.afterLaunch === 'minimize'} disabled={!desktop} onclick={() => (prefs.afterLaunch = 'minimize')}>最小化</button>
      </div>
    </div>
    <div class="line">
      <div class="lt"><b>关闭窗口时收起到托盘</b><span class="sub">单击托盘图标恢复窗口，右键选择「退出」结束 Matcha。</span></div>
    </div>
    <div class="line">
      <div class="lt"><b>开机时启动</b><span class="sub">登录 Windows 后在托盘里待命</span></div>
      <Toggle on={!!behavior?.autostart} disabled={!behavior || saving} label="开机时启动" onchange={() => void set({ autostart: !behavior?.autostart })} />
    </div>
  </div>
</section>
