import { mount } from 'svelte';
import './fonts.css';
import './app.css';
import App from './App.svelte';
import { initDisplay } from './lib/theme/display.svelte';

// 界面缩放、减弱动效：在启动时应用
initDisplay();

// Matcha 主窗口


let instance;
try {
  instance = mount(App, { target: document.getElementById('app')! });
  document.getElementById('boot-status')?.remove();
} catch (error) {
  const message = document.querySelector('#boot-status p');
  if (message) message.textContent = `页面加载失败：${error instanceof Error ? error.message : String(error)}\n请关闭后重新打开 Matcha。`;
  console.error(error);
}
export default instance;
