// 只存在本机的界面偏好（设置页的下载、外观、启动器几节）。和后端无关的选项都放这里。
export const PREFS_KEY = 'flare.prefs';
const KEY = PREFS_KEY;

export interface Prefs {
  /** 下载完成后提醒去给作者点赞 */
  likePrompt: boolean;
  /** 窗口在后台时，下载完成 / 失败发 Windows 系统通知 */
  systemNotify: boolean;
  /** 从 Matcha 启动游戏、检测到游戏进程后：保持窗口 / 最小化（游戏退出时恢复窗口） */
  afterLaunch: 'keep' | 'minimize';
  /** 界面缩放（桌面版 WebView 缩放） */
  zoom: number;
  /** 减弱动效：关掉大部分过渡和动画；系统开了「减少动画」时总是生效 */
  reduceMotion: boolean;
}

const defaults: Prefs = { likePrompt: true, systemNotify: true, afterLaunch: 'keep', zoom: 1, reduceMotion: false };

function load(): Prefs {
  try { const saved = JSON.parse(localStorage.getItem(KEY) || '{}'); return Object.fromEntries(Object.entries(defaults).map(([key, value]) => [key, saved?.[key] ?? value])) as unknown as Prefs; } catch { return { ...defaults }; }
}

export const prefs = $state<Prefs>(load());

$effect.root(() => {
  $effect(() => {
    const raw = JSON.stringify(prefs);
    try { localStorage.setItem(KEY, raw); } catch { /* 只在本次会话有效 */ }
  });
});
