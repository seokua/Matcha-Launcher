<script lang="ts">
  // 设置页：所有设置集中在这里。左侧目录（可搜索），右侧按节排列；各节样式见 src/lib/settings/settings.css。
  import { tick } from 'svelte';
  import HardDrive from '@lucide/svelte/icons/hard-drive';
  import Rocket from '@lucide/svelte/icons/rocket';
  import FileCode from '@lucide/svelte/icons/file-code';
  import Globe from '@lucide/svelte/icons/globe';
  import Download from '@lucide/svelte/icons/download';
  import ListFilter from '@lucide/svelte/icons/list-filter';
  import Palette from '@lucide/svelte/icons/palette';
  import Volume2 from '@lucide/svelte/icons/volume-2';
  import VolumeX from '@lucide/svelte/icons/volume-x';
  import AppWindow from '@lucide/svelte/icons/app-window';
  import Database from '@lucide/svelte/icons/database';
  import Info from '@lucide/svelte/icons/info';
  import Search from '@lucide/svelte/icons/search';
  import X from '@lucide/svelte/icons/x';
  import HardDriveDownload from '@lucide/svelte/icons/hard-drive-download';

  import Toggle from '../components/Toggle.svelte';
  import KeywordInput from '../components/KeywordInput.svelte';
  import GameRoot from '../settings/GameRoot.svelte';
  import GameSettings from '../settings/GameSettings.svelte';
  import CommunityAcceleration from '../settings/CommunityAcceleration.svelte';
  import DownloadSettings from '../settings/DownloadSettings.svelte';
  import Storage from '../settings/Storage.svelte';
  import Appearance from '../settings/Appearance.svelte';
  import LauncherBehavior from '../settings/LauncherBehavior.svelte';
  import DataReset from '../settings/DataReset.svelte';
  import About from '../settings/About.svelte';
  import '../settings/settings.css';
  import { prefs } from '../stores/prefs.svelte';
  import { biliFilter } from '../stores/bili-filter.svelte';
  import { nav } from '../stores/nav.svelte';
  import { sfx } from '../sound/sfx.svelte';
  import { app } from '../stores/app.svelte';
  import { errorText } from '../api/bridge';

  // ---------- 目录：分组 + 搜索关键词 ----------
  const toc = [
    { title: '游戏', items: [
      { id: 'root', label: '游戏目录', icon: HardDrive, keys: '路径 安装 steam 版本 文件夹' },
      { id: 'game', label: '启动项', icon: Rocket, keys: '启动方式 参数 帧率 fps 分辨率 窗口 无边框 控制台 novid 刷新率' },
      { id: 'cfg', label: '游戏配置', icon: FileCode, keys: 'cfg autoexec 准星 轮廓 net_graph 网络 画面' },
    ] },
    { title: '下载与发现', items: [
      { id: 'network', label: '社区加速', icon: Globe, keys: '工坊 steam 网络 线路 cdn ip 优选 dns' },
      { id: 'downloads', label: '下载', icon: Download, keys: '并发 同时 限速 通知 点赞 作者' },
      { id: 'storage', label: '存储', icon: HardDriveDownload, keys: 'c盘 系统盘 空间 磁盘 硬盘 位置 下载位置 缓存 清理 回收站 硬链接 压缩包 内存' },
      { id: 'bili', label: 'B站过滤', icon: ListFilter, keys: 'b站 bilibili 过滤 关键词 屏蔽 正则' },
    ] },
    { title: '通用', items: [
      { id: 'look', label: '外观', icon: Palette, keys: '配色 主题 壁纸 深色 浅色 字体 缩放 动效 动画' },
      { id: 'sound', label: '声音', icon: Volume2, keys: '音量 静音 音效 音乐' },
      { id: 'launcher', label: '启动器', icon: AppWindow, keys: '最小化 托盘 关闭 开机 自启' },
      { id: 'data', label: '数据与重置', icon: Database, keys: '数据 目录 日志 缓存 清理 导出 导入 恢复 默认 重置' },
      { id: 'about', label: '关于', icon: Info, keys: '版本 更新 快捷键 开源 许可' },
    ] },
  ];
  const all = toc.flatMap(g => g.items);
  let active = $state('root');
  let query = $state('');
  let scroller = $state<HTMLDivElement>();
  let storagePanel: ReturnType<typeof Storage>;
  const q = $derived(query.trim().toLowerCase());
  const hits = $derived(q ? all.filter(s => `${s.label} ${s.keys}`.toLowerCase().includes(q)) : []);

  // 点目录跳转：平滑滚动期间不让滚动监听把高亮带跑
  let lockUntil = 0;
  function go(id: string, smooth = true) {
    active = id;
    lockUntil = Date.now() + (smooth ? 700 : 80);
    document.getElementById(`set-${id}`)?.scrollIntoView({ behavior: smooth ? 'smooth' : 'auto', block: 'start' });
  }
  function onFind(e: KeyboardEvent) {
    if (e.key === 'Enter' && hits[0]) { go(hits[0].id); }
    else if (e.key === 'Escape' && query) { e.preventDefault(); e.stopPropagation(); query = ''; }
  }
  // 滚动高亮：取顶部之下第一个已经露头的节；滚到底时高亮最后一节。只读 15 个位置，直接算
  function spy() {
    const el = scroller;
    if (!el || Date.now() < lockUntil) return;
    if (el.scrollTop + el.clientHeight >= el.scrollHeight - 4) { active = all[all.length - 1].id; return; }
    const top = el.getBoundingClientRect().top;
    let cur = all[0].id;
    for (const s of all) {
      const node = document.getElementById(`set-${s.id}`);
      if (node && node.getBoundingClientRect().top - top <= 96) cur = s.id;
    }
    active = cur;
  }
  // 从首页「启动设置」、助手齿轮等处跳过来时定位到对应一节
  $effect(() => {
    const target = nav.settings;
    if (!target) return;
    nav.settings = '';
    void tick().then(() => go(target, false));
  });

  const s = sfx.settings;
  let musicInput: HTMLInputElement;
  let changingMusic = $state(false);
  async function chooseMusic(file?: File) {
    changingMusic = true;
    try { await sfx.chooseMusic(file); }
    catch (e) { app.toast(errorText(e)); }
    finally { changingMusic = false; }
  }
</script>

<div class="settings">
  <nav class="toc" aria-label="设置目录">
    <h1>设置</h1>
    <label class="find">
      <Search size={14} />
      <input aria-label="搜索设置" placeholder="搜索设置" spellcheck="false" bind:value={query} onkeydown={onFind} />
      {#if query}<button class="clear" aria-label="清空搜索" onclick={() => (query = '')}><X size={13} /></button>{/if}
    </label>
    {#if q}
      {#each hits as sec (sec.id)}
        <button class:on={active === sec.id} onclick={() => go(sec.id)}><sec.icon size={15} />{sec.label}</button>
      {:else}
        <p class="none">没有找到「{query.trim()}」</p>
      {/each}
    {:else}
      {#each toc as grp (grp.title)}
        <div class="tg">{grp.title}</div>
        {#each grp.items as sec (sec.id)}
          <button class:on={active === sec.id} aria-current={active === sec.id ? 'true' : undefined} onclick={() => go(sec.id)}><sec.icon size={15} />{sec.label}</button>
        {/each}
      {/each}
    {/if}
  </nav>

  <div class="scroll" bind:this={scroller} onscroll={spy}>
    <div class="inner">
      <GameRoot />
      <GameSettings />
      <CommunityAcceleration />
      <DownloadSettings />
      <Storage bind:this={storagePanel} />

      <!-- ================= B站过滤 ================= -->
      <section id="set-bili">
        <h2>B站过滤</h2>
        <p class="lead">关键词匹配标题、简介、标签和 UP 主名，忽略大小写。</p>
        <div class="card">
          <div class="line"><div class="lt"><b>只看 Mod 发布</b></div><Toggle on={biliFilter.mode === 'mod'} onchange={() => (biliFilter.mode = biliFilter.mode === 'mod' ? 'all' : 'mod')} label="只看 Mod 发布" /></div>
          <div class="line"><div class="lt"><b>只看有下载链接的</b></div><Toggle on={biliFilter.onlyRes} onchange={() => (biliFilter.onlyRes = !biliFilter.onlyRes)} label="只看有下载链接的" /></div>
          <div class="line kw">
            <div class="lt"><b>必须包含{#if biliFilter.include.length}<span class="w">{biliFilter.include.length}</span>{/if}</b><span class="sub">匹配任一词；支持正则，如 <code>/第.+期/</code></span></div>
            <KeywordInput bind:words={biliFilter.include} label="必须包含的关键词" placeholder="例如：武器、贴皮、人物 —— 回车添加" />
          </div>
          <div class="line kw">
            <div class="lt"><b>屏蔽词{#if biliFilter.exclude.length}<span class="w">{biliFilter.exclude.length}</span>{/if}</b><span class="sub">屏蔽词优先</span></div>
            <KeywordInput bind:words={biliFilter.exclude} label="屏蔽词" placeholder="例如：原神、三角洲 —— 回车添加" />
          </div>
        </div>
      </section>

      <Appearance />

      <!-- ================= 声音 ================= -->
      <section id="set-sound">
        <h2>声音</h2>
        <div class="card">
          <div class="line">
            <div class="lt"><b>音量</b>{#if s.muted}<span class="sub">已静音</span>{/if}</div>
            <div class="vol">
              <button class="icon-btn" aria-pressed={s.muted} title={s.muted ? '取消静音' : '静音'} aria-label={s.muted ? '取消静音' : '静音'} onclick={() => (s.muted = !s.muted)}>{#if s.muted || s.volume === 0}<VolumeX size={15} />{:else}<Volume2 size={15} />{/if}</button>
              <input type="range" min="0" max="1" step="0.05" bind:value={s.volume} class:muted={s.muted} aria-label="音量" />
              <span class="val">{Math.round(s.volume * 100)}</span>
            </div>
          </div>
          <div class="line"><div class="lt"><b>界面音效</b></div><Toggle on={s.ui} onchange={() => (s.ui = !s.ui)} label="界面音效" /></div>
          <div class="line"><div class="lt"><b>背景音乐</b><span class="sub">游戏运行或窗口收起时暂停</span></div><Toggle on={s.ambient} onchange={() => (s.ambient = !s.ambient)} label="主页音乐" /></div>
          <div class="line"><div class="lt"><b>播放曲目</b><span class="sub music-name" title={sfx.musicName}>{sfx.musicName || '内置音乐'}</span></div>
            <div class="music-actions">
              <input bind:this={musicInput} type="file" hidden accept=".mp3,.m4a,.wav,.ogg,.flac" onchange={() => { const file = musicInput.files?.[0]; musicInput.value = ''; if (file) void chooseMusic(file); }} />
              {#if sfx.musicName}<button class="btn sm ghost" disabled={changingMusic} onclick={() => chooseMusic()}>恢复内置</button>{/if}
              <button class="btn sm" disabled={changingMusic} onclick={() => musicInput.click()}>选择音乐…</button>
            </div>
          </div>
        </div>
      </section>

      <LauncherBehavior />
      <DataReset changeStorage={() => storagePanel.browse()} />
      <About />
    </div>
  </div>
</div>

<style>
  .music-name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .music-actions { display: flex; align-items: center; gap: 6px; flex-shrink: 0; }
  /* 目录搜索 */
  .find { position: relative; display: flex; align-items: center; gap: 8px; height: 34px; margin: 0 2px 6px; padding: 0 10px; border-radius: 10px; color: var(--fg-3);
    background: color-mix(in srgb, var(--md-on-surface) 6%, transparent); border: 1px solid transparent; transition: border-color var(--dur), background var(--dur); }
  .find:focus-within { border-color: color-mix(in srgb, var(--md-primary) 55%, transparent); background: var(--bg-1); color: var(--fg-2); }
  .find input { flex: 1; min-width: 0; height: 100%; padding: 0; border: 0; background: none; font-size: 13px; }
  .find .clear { display: grid; place-items: center; width: 20px; height: 20px; border-radius: 6px; color: var(--fg-3); }
  .find .clear:hover { background: var(--hover); color: var(--fg); }
  .none { margin: 10px 10px 0; font-size: 12px; color: var(--fg-3); }

  /* 声音 */
  .vol input.muted { opacity: .45; }

</style>
