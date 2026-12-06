<script lang="ts">
  import { onMount } from 'svelte';
  import { app } from './lib/stores/app.svelte';
  import TitleBar from './lib/components/TitleBar.svelte';
  import Toasts from './lib/components/Toasts.svelte';
  import Home from './lib/pages/Home.svelte';
  import Discover from './lib/pages/Discover.svelte';
  import LazyPage from './lib/components/LazyPage.svelte';
  import { sfx, type SfxName } from './lib/sound/sfx.svelte';
  import Confirmation from './lib/components/Confirmation.svelte';
  import PendingFeature from './lib/components/PendingFeature.svelte';
  import SupportPrompt from './lib/components/SupportPrompt.svelte';
  import Backdrop from './lib/components/Backdrop.svelte';
  import Welcome from './lib/components/Welcome.svelte';
  import { welcome, finishWelcome } from './lib/stores/welcome.svelte';
  import { initTheme } from './lib/theme/theme.svelte';
  import { initCarousel } from './lib/theme/carousel.svelte';
  import { desktop, errorText } from './lib/api/bridge';
  import { watchShortcutDrops } from './lib/api/vpk-shell';
  import { initSettingsSync } from './lib/stores/settings-sync.svelte';
  const pages = {
    mods: () => import('./lib/pages/Mods.svelte'),
    downloads: () => import('./lib/pages/Downloads.svelte'),
    settings: () => import('./lib/pages/Settings.svelte'),
    plugins: () => import('./lib/pages/Plugins.svelte'),
    servers: () => import('./lib/pages/Servers.svelte'),
  };

  // 尽早套上配色，避免首帧闪默认色
  void initTheme();
  void initCarousel();

  // 背景音乐只在主窗口放，切页面不断；游戏运行、窗口收起或最小化时暂停
  let pageHidden = $state(document.hidden);
  $effect(() => sfx.holdMusic(!!app.game?.running || pageHidden));

  onMount(() => {
    sfx.setMusicHost(true);
    const onVisibility = () => (pageHidden = document.hidden);
    document.addEventListener('visibilitychange', onVisibility);
    let dispose: (() => void) | undefined, offVpk: (() => void) | undefined, stopped = false;
    void app.init().then(fn => {
      if (stopped) { fn(); return; }
      dispose = fn;
      if (desktop) void watchShortcutDrops(paths => app.vpkDrop(paths), e => app.toast(errorText(e)))
        .then(off => { if (stopped) off(); else offVpk = off; }).catch(e => app.toast(errorText(e)));
    });
    // 本机设置变化（启动项、CFG、下载、界面偏好…）时，让对应的页面和存储跟上
    const offSync = initSettingsSync();
    const focus = () => { if (app.ready && !app.busy && !app.confirmation) void app.refresh(); };
    window.addEventListener('focus', focus);
    const timer = setInterval(() => {
      if (!app.busy && !app.confirmation && (!document.hidden || app.launchState !== 'idle')) void app.refreshGame().catch(() => {});
    }, 5000);
    return () => { stopped = true; dispose?.(); offVpk?.(); offSync(); clearInterval(timer); window.removeEventListener('focus', focus); sfx.setMusicHost(false); document.removeEventListener('visibilitychange', onVisibility); };
  });

  // 全局音效：点击按 data-sfx 取音色（默认 click，"none" 静音）。
  // 用捕获阶段监听，组件内 stopPropagation 也不影响。
  const INTERACTIVE = 'button, [role="button"], [role="switch"], select, a';
  let hovered: Element | null = null;
  function onOver(e: PointerEvent) {
    const el = (e.target as Element).closest?.(INTERACTIVE) ?? null;
    if (el === hovered) return;
    hovered = el;
    if (el && !(el as HTMLButtonElement).disabled && el.getAttribute('data-sfx') !== 'none') sfx.play('hover');
  }
  function onClickCapture(e: MouseEvent) {
    const el = (e.target as Element).closest?.(`[data-sfx], ${INTERACTIVE}`);
    if (!el || (el as HTMLButtonElement).disabled || el.tagName === 'SELECT') return;
    sfx.play((el.getAttribute('data-sfx') as SfxName | null) ?? 'click');
  }

</script>

<svelte:window
  onpointerover={onOver}
  onpointerdowncapture={() => sfx.unlock()}
  onkeydowncapture={() => sfx.unlock()}
  onclickcapture={onClickCapture}
/>

<Backdrop />
<!-- 欢迎引导盖在上面时，下面的主界面照常加载但不接收焦点和点击 -->
<div class="shell" inert={welcome.open}>
  <TitleBar />
  {#if app.error}<div class="connection-error" role="alert">{app.error} <button class="btn sm" onclick={() => { app.error = ''; void app.refresh(); }}>重新检查</button></div>{/if}
  <div class="body">
    <main class:home={app.route === 'home' && app.ready}>
      {#if app.ready}
        {#if app.route === 'home'}<Home />
        {:else if app.route === 'mods'}
          {#if app.capabilities.mods}<LazyPage load={pages.mods} />{:else}<PendingFeature title="VPK 管理" detail="VPK 扫描、覆盖路径分析和方案应用正在接入。当前可先管理 Matcha DLL 模组。" />{/if}
        {:else if app.route === 'downloads'}<LazyPage load={pages.downloads} />
        {:else if app.route === 'settings'}<LazyPage load={pages.settings} />
        {:else if app.route === 'plugins'}<LazyPage load={pages.plugins} />
        {:else if app.route === 'servers'}
          {#if app.capabilities.servers}<LazyPage load={pages.servers} />{:else}<PendingFeature title="服务器探测" detail="A2S 服务器探测与收藏功能待接入，实时人数和延迟将在收到探测结果后显示。" />{/if}
        {/if}
        <Discover />
        <SupportPrompt />
      {:else}
        <div class="loading" role="status">{app.error ? '连接本地平台后继续' : '正在检测 Steam 与游戏安装…'}</div>
      {/if}
    </main>
  </div>
  <Confirmation />
</div>
{#if welcome.open}<Welcome />{/if}
<!-- 提示放在主界面外面，欢迎引导里也看得到 -->
<Toasts />

<style>
  /* 悬浮岛布局：标题栏、导航、内容区、助手面板各自是一块圆角岛，岛之间露出壁纸 */
  .shell { position: relative; z-index: 1; display: flex; flex-direction: column; gap: 4px; height: 100%; padding: 4px 8px 8px; }
  .body { position: relative; flex: 1; display: flex; gap: 8px; min-height: 0; }
  main {
    flex: 1; min-width: 0; position: relative; overflow: hidden;
    border-radius: var(--r-island); background: var(--island); border: 1px solid var(--island-line);
    transition: background 480ms var(--ease-out), border-color 480ms var(--ease-out);
  }
  /* 主页：内容区透明，直接压在清晰壁纸上 */
  main.home { background: transparent; border-color: transparent; }
  .connection-error { padding: 8px 16px; color: var(--md-on-error-container); background: var(--md-error-container); border-radius: var(--r); font-size: 13px; overflow-wrap: anywhere; }
  .connection-error button { margin-left: 12px; }
  .loading { padding: 48px 36px; color: var(--fg-2); }
</style>
