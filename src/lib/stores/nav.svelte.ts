// 跨页跳转到设置页的某一节（首页「启动设置」、助手面板齿轮等）
import { app } from './app.svelte';

export const nav = $state({ settings: '' });

export function openSettings(section = '') {
  // 助手独立窗口里没有设置页：让主窗口去打开
  nav.settings = section;
  app.route = 'settings';
}
