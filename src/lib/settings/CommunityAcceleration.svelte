<script lang="ts">
  import { onMount } from 'svelte';
  import LoaderCircle from '@lucide/svelte/icons/loader-circle';
  import RefreshCw from '@lucide/svelte/icons/refresh-cw';
  import Toggle from '../components/Toggle.svelte';
  import { call, desktop, errorText } from '../api/bridge';

  interface Config {
    enabled: boolean;
    apiLine: 'primary' | 'backup';
    ipMode: 'auto' | 'manual';
    fixedIp: string;
    dnsMode: 'dnspod' | 'alidns' | 'system' | 'custom';
    customDns: string;
  }
  interface Status {
    config: Config;
    selection: { ip: string; category: string; bytesPerSecond: number; warning: string } | null;
    selecting: boolean;
  }
  const defaults: Config = { enabled: false, apiLine: 'primary', ipMode: 'auto', fixedIp: '', dnsMode: 'dnspod', customDns: '' };
  let config = $state<Config>({ ...defaults });
  let saved = $state<Config>({ ...defaults });
  let info = $state<Status>();
  let ready = $state(!desktop);
  let working = $state(false);
  let selecting = $state(false);
  let checking = $state(false);
  let loadingIps = $state(false);
  let options = $state<{ ip: string; category: string }[]>([]);
  let problem = $state('');
  let probe = $state('');
  const dirty = $derived(JSON.stringify(config) !== JSON.stringify(saved));
  const disabled = $derived(!desktop || !ready || working);

  function apply(status: Status) {
    info = status;
    config = { ...status.config };
    saved = { ...status.config };
    ready = true;
  }
  async function refresh() {
    try { apply(await call<Status>('community-status')); problem = ''; }
    catch (error) { problem = errorText(error); }
  }
  onMount(() => { if (desktop) void refresh(); });

  async function save(next = config) {
    if (disabled) return;
    working = true; problem = ''; probe = '';
    let accepted = false;
    try {
      apply(await call<Status>('community-set', { ...next }));
      accepted = true;
      options = [];
    } catch (error) { problem = errorText(error); }
    finally { working = false; }
    if (accepted && saved.enabled && saved.ipMode === 'auto' && !info?.selection) void select();
  }
  async function select() {
    if (selecting || dirty || disabled) return;
    selecting = true; problem = '';
    try {
      const result = await call<Status>('community-select', { refresh: true });
      if (JSON.stringify(result.config) === JSON.stringify(saved)) info = result;
    } catch (error) { problem = errorText(error); }
    finally { selecting = false; }
  }
  async function candidates() {
    if (loadingIps || disabled) return;
    loadingIps = true; problem = '';
    try {
      const result = await call<{ items: typeof options; warning: string }>('community-candidates', { config: { ...config, ipMode: 'auto', fixedIp: '' } });
      options = result.items; problem = result.warning;
    } catch (error) { problem = errorText(error); }
    finally { loadingIps = false; }
  }
  async function check() {
    if (checking || dirty || disabled) return;
    checking = true; problem = ''; probe = '';
    try {
      const result = await call<{ elapsedMs: number; route: string }>('community-check');
      probe = `工坊已连通 · ${(result.elapsedMs / 1000).toFixed(1)} 秒`;
    } catch (error) { problem = errorText(error); }
    finally { checking = false; }
  }
</script>

<section id="set-network">
  <h2>社区加速</h2>
  <div class="card">
    <div class="line">
      <div class="lt"><b>工坊加速 <span class="state" class:active={saved.enabled} role="status">
        {#if selecting || info?.selecting}<LoaderCircle size={11} class="spin" />优选中
        {:else}<i></i>{!desktop ? '桌面版可用' : !ready ? '读取中' : saved.enabled ? '已启用' : '已关闭'}{/if}
      </span></b></div>
      <Toggle on={saved.enabled} disabled={disabled} label="工坊加速" onchange={() => void save(saved.enabled ? { ...saved, enabled: false } : { ...config, enabled: true })} />
    </div>
    <div class="line">
      <div class="lt"><b>数据线路</b></div>
      <div class="seg" role="group" aria-label="工坊数据线路">
        <button class:on={config.apiLine === 'primary'} aria-pressed={config.apiLine === 'primary'} disabled={disabled} onclick={() => (config.apiLine = 'primary')}>主线路</button>
        <button class:on={config.apiLine === 'backup'} aria-pressed={config.apiLine === 'backup'} disabled={disabled} onclick={() => (config.apiLine = 'backup')}>备用线路</button>
      </div>
    </div>
    <div class="line">
      <div class="lt"><b>CDN IP</b></div>
      <div class="seg" role="group" aria-label="CDN IP 模式">
        <button class:on={config.ipMode === 'auto'} aria-pressed={config.ipMode === 'auto'} disabled={disabled} onclick={() => (config.ipMode = 'auto')}>自动优选</button>
        <button class:on={config.ipMode === 'manual'} aria-pressed={config.ipMode === 'manual'} disabled={disabled} onclick={() => (config.ipMode = 'manual')}>手动指定</button>
      </div>
    </div>
    {#if config.ipMode === 'manual'}
      <div class="line">
        <div class="lt"><b>加速 IP</b></div>
        <div class="address">
          <input aria-label="加速 IP" placeholder="IPv4 / IPv6" spellcheck="false" list="community-ips" disabled={disabled} bind:value={config.fixedIp} />
          <datalist id="community-ips">{#each options as option (option.ip)}<option value={option.ip}>{option.category}</option>{/each}</datalist>
          <button class="icon-btn" aria-label="获取候选 IP" title="获取候选 IP" disabled={disabled || loadingIps} onclick={() => void candidates()}>
            {#if loadingIps}<LoaderCircle size={14} class="spin" />{:else}<RefreshCw size={14} />{/if}
          </button>
        </div>
      </div>
    {/if}
    <div class="line">
      <div class="lt"><b>工坊 DNS</b></div>
      <select aria-label="工坊 DNS" disabled={disabled} bind:value={config.dnsMode}>
        <option value="dnspod">腾讯 DNS</option><option value="alidns">阿里 DNS</option>
        <option value="system">系统 DNS</option><option value="custom">自定义 DNS</option>
      </select>
    </div>
    {#if config.dnsMode === 'custom'}
      <div class="line"><div class="lt"><b>DNS 地址</b></div>
        <input class="dns-address" aria-label="DNS 地址" placeholder="IPv4 / IPv6" spellcheck="false" disabled={disabled} bind:value={config.customDns} />
      </div>
    {/if}
    <div class="line">
      <div class="lt">
        {#if problem}<span class="sub err" role="alert">{problem}</span>
        {:else if probe}<span class="sub" role="status">{probe}</span>
        {:else if saved.enabled && info?.selection}<span class="sub path">{info.selection.ip} · {info.selection.category}{#if info.selection.bytesPerSecond > 0} · {(info.selection.bytesPerSecond / 1048576).toFixed(1)} MiB/s{/if}</span>
          {#if info.selection.warning}<span class="sub" role="status">{info.selection.warning}</span>{/if}
        {/if}
      </div>
      <div class="row">
        {#if desktop && !ready && problem}<button class="btn" onclick={() => void refresh()}>重试</button>
        {:else if dirty}<button class="btn primary" disabled={disabled} onclick={() => void save()}>保存</button>
        {:else}
          {#if saved.enabled && saved.ipMode === 'auto'}<button class="btn" disabled={disabled || selecting} onclick={() => void select()}>{#if selecting}<LoaderCircle size={13} class="spin" />{/if}重新优选</button>{/if}
          <button class="btn" disabled={disabled || checking} onclick={() => void check()}>{#if checking}<LoaderCircle size={13} class="spin" />{/if}检测连接</button>
        {/if}
      </div>
    </div>
  </div>
</section>

<style>
  .state { display: inline-flex; align-items: center; gap: 5px; font-size: 11.5px; font-weight: 400; color: var(--fg-3); }
  .state i { width: 6px; height: 6px; border-radius: 50%; background: var(--fg-4); }
  .state.active { color: var(--md-primary); }
  .state.active i { background: var(--md-primary); }
  .address { display: flex; align-items: center; gap: 7px; }
  .address input, .dns-address { width: 220px; font-family: var(--font-mono); font-size: 12px; }
  .err { color: var(--danger); }
</style>
