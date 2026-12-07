<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { appIcon } from '../resources';
  import { app } from '../stores/app.svelte';
  import { finishWelcome } from '../stores/welcome.svelte';
  import { steam, loadSteamProfile } from '../stores/steam.svelte';
  import { theme, setWallpaper } from '../theme/theme.svelte';
  import { desktop, errorText, windowAction } from '../api/bridge';
  import GameRoot from '../settings/GameRoot.svelte';
  import WindowLooks from '../settings/WindowLooks.svelte';
  import SavedGameSettings from '../settings/SavedGameSettings.svelte';
  import '../settings/settings.css';
  import LocalRender from './LocalRender.svelte';
  import ArrowRight from '@lucide/svelte/icons/arrow-right';
  import ChevronLeft from '@lucide/svelte/icons/chevron-left';
  import Puzzle from '@lucide/svelte/icons/puzzle';
  import Compass from '@lucide/svelte/icons/compass';
  import Plug from '@lucide/svelte/icons/plug';
  import Server from '@lucide/svelte/icons/server';
  import Check from '@lucide/svelte/icons/check';
  import ImageUp from '@lucide/svelte/icons/image-up';
  import LoaderCircle from '@lucide/svelte/icons/loader-circle';
  import Minus from '@lucide/svelte/icons/minus';
  import Square from '@lucide/svelte/icons/square';
  import X from '@lucide/svelte/icons/x';

  const steps = ['你好', '游戏目录', '配色', '出发'];
  const last = steps.length - 1;
  const features = [
    { icon: Puzzle, title: 'Mod 与方案', note: 'VPK 启停与资源冲突' },
    { icon: Compass, title: '发现', note: '创意工坊、B站、GameMaps' },
    { icon: Plug, title: 'DLL 模组', note: 'L4N 与游戏增强模组' },
    { icon: Server, title: '服务器', note: '收藏、延迟与连接' },
  ];
  const lookNames = { 'matcha-dark': '墨绿深色', 'matcha-light': '薄荷浅色', wallpaper: '随壁纸' };
  let step = $state(0);
  let primary = $state<HTMLButtonElement>();
  let surface = $state<HTMLDivElement>();
  let wallpaperInput = $state<HTMLInputElement>();
  const found = $derived(app.ready && !!app.game?.installed);
  const name = $derived(steam.status === 'ready' ? steam.profile?.personaName?.trim() ?? '' : '');
  const nextLabel = $derived(step === 0 ? '开始设置' : step === last ? '进入 Matcha' : step === 1 && app.ready && !found ? '先跳过' : '下一步');

  async function go(to: number) {
    if (to < 0 || to > last || app.busy || theme.busy) return;
    step = to;
    await tick();
    primary?.focus({ preventScroll: true });
  }
  function next() {
    if (app.busy || theme.busy) return;
    if (step === last) finishWelcome();
    else void go(step + 1);
  }
  async function pickWallpaper(event: Event) {
    const input = event.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    input.value = '';
    if (!file) return;
    try { await setWallpaper(file); }
    catch (error) { app.toast(`这张图片读不了：${errorText(error)}`); }
  }
  function onKey(event: KeyboardEvent) {
    if (event.defaultPrevented || event.isComposing) return;
    const target = event.target as HTMLElement;
    if (event.key === 'Enter' && !target.closest?.('button, input, textarea, select, a, label, summary')) {
      event.preventDefault(); next();
    } else if (event.key === 'Tab' && surface) {
      const controls = [...surface.querySelectorAll<HTMLElement>('button:not(:disabled), input:not(:disabled), select:not(:disabled), a[href], summary')]
        .filter(control => control.getClientRects().length);
      const first = controls[0], last = controls.at(-1);
      if (first && last && (event.shiftKey ? document.activeElement === first : document.activeElement === last)) {
        event.preventDefault(); (event.shiftKey ? last : first).focus();
      }
    }
  }
  onMount(() => { void loadSteamProfile(); primary?.focus({ preventScroll: true }); });
</script>

<svelte:window onkeydown={onKey} />

<div class="welcome" bind:this={surface} role="dialog" aria-modal="true" aria-labelledby="welcome-title">
  <div class="drag" data-tauri-drag-region>
    <div class="window-controls">
      <button disabled={!desktop} aria-label="最小化" onclick={() => windowAction('minimize')}><Minus size={14} /></button>
      <button disabled={!desktop} aria-label="最大化" onclick={() => windowAction('maximize')}><Square size={12} /></button>
      <button class="close" disabled={!desktop} aria-label="关闭" onclick={() => windowAction('close')}><X size={15} /></button>
    </div>
  </div>
  <div class="welcome-card">
    <aside class="art" aria-hidden="true">
      <img src={appIcon} width="168" height="168" alt="" draggable="false" />
      <b>Matcha</b><span>求生之路 2 启动器</span>
    </aside>
    <section class="pane">
      <header>
        <ol class="progress" aria-label="设置进度">
          {#each steps as label, index}
            <li class:on={index === step} class:done={index < step}>
              <button disabled={index > step || !!app.busy || theme.busy} aria-current={index === step ? 'step' : undefined} onclick={() => go(index)}><i></i>{label}</button>
            </li>
          {/each}
        </ol>
        <button class="btn ghost skip" onclick={finishWelcome}>跳过</button>
      </header>
      <div class="page">
        {#if step === 0}
          <p class="eyebrow">欢迎来到</p>
          <h1 id="welcome-title">Matcha</h1>
          <p class="lede">{name ? `${name}，你好！` : '你好！'}花一分钟，把求生之路 2 的启动器配好。</p>
          <ul class="features">
            {#each features as feature (feature.title)}
              <li><span class="feature-icon"><feature.icon size={20} /></span><span><b>{feature.title}</b><small>{feature.note}</small></span></li>
            {/each}
          </ul>
        {:else if step === 1}
          <h2 id="welcome-title">先找到你的游戏</h2>
          {#if !app.ready}
            <div class="loading" role="status">
              {#if app.error}<span>{app.error}</span><button class="btn" onclick={() => app.refresh()}>重新检测</button>
              {:else}<LoaderCircle size={20} class="spin" />正在查找 Left 4 Dead 2…{/if}
            </div>
          {:else}
            <div class="settings setup"><GameRoot /></div>
            {#if found}
              <div class="environment">
                <div><b>L4N</b><span>{app.nativeLibraries?.l4n.version ?? (app.nativeLibraries?.l4n.installed ? '版本待识别' : '未检测到')}</span></div>
                <div><b>DXVK</b><LocalRender entries={app.nativeLibraries?.dxvk.entries} /></div>
                <SavedGameSettings compact />
              </div>
            {/if}
          {/if}
        {:else if step === 2}
          <h2 id="welcome-title">挑一个配色</h2>
          <div class="looks"><WindowLooks /></div>
          <div class="wallpaper">
            <span class="preview" style={theme.wallpaper ? `background-image:url(${theme.wallpaper})` : ''}></span>
            <span><b>主页壁纸</b><small>{theme.wallpaper ? '已设置' : '尚未设置'}</small></span>
            <input type="file" accept="image/*" hidden bind:this={wallpaperInput} onchange={pickWallpaper} />
            <button class="btn" disabled={theme.busy} onclick={() => wallpaperInput?.click()}>{#if theme.busy}<LoaderCircle size={14} class="spin" />{:else}<ImageUp size={14} />{/if}{theme.wallpaper ? '更换…' : '导入…'}</button>
          </div>
        {:else}
          <h2 id="welcome-title">{found ? '准备好啦' : '先逛逛 Matcha'}</h2>
          <dl class="summary">
            <div><dt>游戏目录</dt><dd>{#if found}<Check size={14} />{/if}<span class="path" title={app.game?.root}>{found ? app.game.root : '尚未选择'}</span><button class="btn ghost" onclick={() => go(1)}>{found ? '更换' : '选择'}</button></dd></div>
            <div><dt>配色</dt><dd><Check size={14} /><span>{lookNames[theme.look]}{theme.wallpaper ? ' · 有壁纸' : ''}</span><button class="btn ghost" onclick={() => go(2)}>更换</button></dd></div>
            <div><dt>Steam 账号</dt><dd><span>{name || (steam.status === 'loading' || steam.status === 'idle' ? '正在读取…' : '未读取到本机账号')}</span></dd></div>
            <div><dt>Mod 方案</dt><dd><span>{app.activeProfile?.name ?? '待检测'}</span></dd></div>
          </dl>
        {/if}
      </div>
      <footer>
        {#if step > 0}<button class="btn ghost" disabled={!!app.busy || theme.busy} onclick={() => go(step - 1)}><ChevronLeft size={16} />上一步</button>{:else}<span></span>{/if}
        <button bind:this={primary} class="btn primary" disabled={!!app.busy || theme.busy} onclick={next}>{nextLabel}<ArrowRight size={16} /></button>
      </footer>
    </section>
  </div>
</div>

<style>
  .welcome { position: fixed; z-index: 40; inset: 0; display: grid; place-items: center; padding: 46px 32px 32px; background: radial-gradient(ellipse at 85% 15%, var(--md-tertiary-container), transparent 65%), linear-gradient(145deg, var(--md-primary-container), var(--md-surface)); }
  .drag { position: absolute; top: 0; inset-inline: 0; height: 38px; display: flex; justify-content: flex-end; align-items: center; padding-right: 8px; }
  .window-controls { display: flex; gap: 2px; }
  .window-controls button { display: grid; place-items: center; width: 40px; height: 30px; border-radius: 10px; color: var(--fg-2); }
  .window-controls button:hover:not(:disabled) { background: var(--hover); }
  .window-controls .close:hover:not(:disabled) { background: var(--md-error); color: var(--md-on-error); }
  .welcome-card { display: grid; grid-template-columns: 260px minmax(0, 1fr); width: min(960px, 100%); height: min(650px, 100%); min-height: 0; overflow: hidden; background: var(--md-surface); border: 1px solid var(--island-line); border-radius: 28px; box-shadow: 0 35px 80px -35px rgb(0 0 0 / .5); }
  .art { display: flex; flex-direction: column; justify-content: center; align-items: center; gap: 8px; background: radial-gradient(ellipse at 50% 35%, var(--md-surface-container-high), transparent 75%), linear-gradient(160deg, var(--md-primary-container), var(--md-tertiary-container)); color: var(--md-on-primary-container); }
  .art img { object-fit: contain; margin-bottom: 20px; filter: drop-shadow(0 12px 20px rgb(0 0 0 / .2)); }
  .art b { font-size: 25px; letter-spacing: .04em; }
  .art > span { font-size: 13px; opacity: .75; }
  .pane { display: flex; flex-direction: column; min-width: 0; min-height: 0; padding: 26px 32px 24px; }
  header { display: flex; align-items: flex-start; gap: 12px; }
  .progress { flex: 1; display: flex; gap: 9px; padding: 0; margin: 0; list-style: none; }
  .progress li { flex: 1; min-width: 0; }
  .progress button { width: 100%; display: flex; flex-direction: column; gap: 7px; color: var(--fg-3); text-align: left; font-size: 12px; }
  .progress i { width: 100%; height: 4px; border-radius: 4px; background: var(--line); }
  .progress .on i, .progress .done i { background: var(--accent); }
  .progress .on button { color: var(--fg); font-weight: 600; }
  .skip { margin-top: -5px; }
  .page { flex: 1; min-height: 0; overflow: auto; margin: 24px -4px 0; padding: 4px; }
  .eyebrow { margin: 16px 0 0; color: var(--fg-2); font-size: 15px; }
  h1 { margin: 0; font-size: 54px; line-height: 1.2; color: var(--md-primary); }
  h2 { margin: 2px 0 20px; font-size: 26px; font-weight: 600; }
  .lede { font-size: 14px; line-height: 1.8; color: var(--fg-2); margin: 12px 0 24px; }
  .features { display: grid; grid-template-columns: 1fr 1fr; gap: 12px; list-style: none; padding: 0; margin: 0; }
  .features li { display: flex; align-items: center; gap: 12px; padding: 16px 12px; border-radius: 15px; background: var(--md-surface-container-high); }
  .feature-icon { flex: none; display: grid; place-items: center; width: 36px; height: 36px; border-radius: 12px; background: var(--md-secondary-container); color: var(--md-on-secondary-container); }
  small { display: block; color: var(--fg-3); font-size: 12px; margin-top: 3px; }
  .loading { display: flex; align-items: center; gap: 12px; padding: 18px 0; color: var(--fg-2); }
  .setup { display: block; height: auto; }
  .setup :global(#set-root) { padding-bottom: 0; }
  .setup :global(#set-root h2) { font-size: 15px; }
  .setup :global(.line) { gap: 12px; padding-inline: 12px; }
  .environment { display: grid; gap: 10px; margin-top: 18px; padding: 14px; border-radius: 14px; background: var(--md-surface-container); font-size: 12px; color: var(--fg-2); }
  .environment > div { display: flex; align-items: baseline; gap: 14px; }
  .environment b { min-width: 40px; color: var(--fg); }
  .looks { margin-bottom: 22px; }
  .wallpaper { display: flex; align-items: center; gap: 14px; padding: 14px; border-radius: 15px; background: var(--md-surface-container-high); }
  .wallpaper > span:nth-child(2) { flex: 1; }
  .preview { flex: none; width: 70px; height: 48px; border-radius: 9px; background: var(--md-primary-container) center / cover; }
  .summary { margin: 0; }
  .summary > div { display: flex; align-items: center; gap: 16px; min-height: 65px; padding-block: 10px; border-bottom: 1px solid var(--line-soft); }
  dt { flex: none; width: 72px; color: var(--fg-3); }
  dd { flex: 1; min-width: 0; display: flex; align-items: center; gap: 7px; margin: 0; }
  dd > span { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  dd :global(svg) { flex: none; color: var(--md-primary); }
  .path { font: 11px var(--font-mono); }
  footer { display: flex; justify-content: space-between; align-items: center; gap: 12px; margin-top: 24px; }
  @media (max-width: 850px) { .welcome-card { grid-template-columns: 190px minmax(0, 1fr); } .art img { width: 130px; height: 130px; } .pane { padding-inline: 22px; } }
</style>
