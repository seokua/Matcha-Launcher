import { isTauri, invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { open } from '@tauri-apps/plugin-dialog';

export interface BridgeEvent { type: string; [key: string]: any }
type Envelope<T> = { ok: true; result: T } | { ok: false; error: { code: string; message: string; details?: unknown } };
const listeners = new Set<(event: BridgeEvent) => void>();
let events: Promise<void> | undefined;
const emit = (event: BridgeEvent) => listeners.forEach(fn => fn(event));

export const desktop = isTauri();
export async function readClipboardText(): Promise<string> {
  return desktop ? invoke<string>('clipboard_text_read') : navigator.clipboard.readText();
}
export function errorText(error: unknown): string {
  if (error instanceof Error) return error.message;
  return typeof error === 'string' ? error : '操作失败，请刷新状态后重试。';
}
export async function call<T>(command: string, params: Record<string, unknown> = {}, approved = false): Promise<T> {
  const confirmation = approved ? { approved: true, source: 'user' } : undefined;
  let reply: Envelope<T>;
  if (desktop) reply = await invoke('beacon_call', { command, params, confirmation });
  else throw new Error('浏览器仅预览界面，请使用 Matcha 桌面版。');
  if (!reply.ok) throw Object.assign(new Error(`${reply.error.message} [${reply.error.code}]`), { code: reply.error.code, details: reply.error.details });
  return reply.result;
}
export function onBridgeEvent(listener: (event: BridgeEvent) => void) { listeners.add(listener); return () => { listeners.delete(listener); }; }
export function connectEvents(): Promise<void> {
  events ??= (async () => {
    if (desktop) {
      await listen<BridgeEvent>('beacon-event', e => emit(e.payload));
    }
  })().catch(e => { events = undefined; throw e; });
  return events;
}
export async function pickDirectory(title: string): Promise<string | null> {
  if (!desktop) return null;
  return await open({ title, directory: true, multiple: false }) as string | null;
}
export async function pickVpk(title = '导入 VPK Mod（分卷包请选择 _dir.vpk）'): Promise<string | null> {
  if (!desktop) return null;
  return await open({ title, multiple: false, filters: [{ name: 'Source VPK', extensions: ['vpk'] }] }) as string | null;
}
export async function pickDll(): Promise<string | null> {
  if (!desktop) return null;
  return await open({ title: '选择本地 x86 DLL', multiple: false, filters: [{ name: 'Windows DLL', extensions: ['dll'] }] }) as string | null;
}
/** 本地 DLL 来源：标准 SDK 压缩包或 DLL 文件检查 */
export async function pickDllPackage(): Promise<string | null> {
  if (!desktop) return null;
  return await open({ title: '选择 Matcha SDK 压缩包或 DLL', multiple: false, filters: [
    { name: 'SDK 压缩包或 DLL', extensions: ['zip', 'dll'] }, { name: 'SDK 压缩包', extensions: ['zip'] }, { name: 'Windows DLL', extensions: ['dll'] },
  ] }) as string | null;
}
export type FileDrop = { type: 'enter' | 'drop'; paths: string[] } | { type: 'over' | 'leave' };
/** 正在把文件拖出窗口：拖回自己身上时不当作导入 */
let draggingOut = false;
/**
 * 桌面版：按住鼠标时把本机文件交给系统拖放（复制到桌面 / 资源管理器）。松手后返回目标是否接收了复制。
 * 浏览器预览没有原生拖放，直接返回 false。
 */
export async function dragFilesOut(paths: string[]): Promise<boolean> {
  if (!desktop || !paths.length) return false;
  draggingOut = true;
  try { return await invoke<boolean>('mod_drag_out', { paths }); }
  finally { setTimeout(() => { draggingOut = false; }, 400); }
}
/** Dispatch only to the surface under the pointer, including in split view. */
export async function onFileDrop(handler: (event: FileDrop, hit?: Element | null) => void, target?: () => Element | null | undefined): Promise<() => void> {
  if (!desktop) return () => {};
  const { getCurrentWebview } = await import('@tauri-apps/api/webview');
  return getCurrentWebview().onDragDropEvent(({ payload }) => {
    if (payload.type === 'leave') return handler({ type: 'leave' });
    if (draggingOut) return;
    const hit = document.elementFromPoint(payload.position.x / window.devicePixelRatio, payload.position.y / window.devicePixelRatio);
    if (target && (!hit || !target()?.contains(hit))) return handler({ type: 'leave' });
    if (payload.type === 'over') handler({ type: 'over' }, hit);
    else handler({ type: payload.type, paths: payload.paths }, hit);
  });
}
export async function windowAction(action: 'minimize' | 'maximize' | 'close') {
  if (!desktop) return;
  const win = getCurrentWindow();
  if (action === 'maximize' && await win.isFullscreen()) await invoke('browser_call', { action: 'exit-fullscreen' });
  else if (action === 'maximize') await win.toggleMaximize();
  else await win[action]();
}
/** 游戏退出后把最小化的主窗口叫回前台（需要壳放行 unminimize；没放行时退而求其次 show + focus） */
export async function restoreWindow() {
  if (!desktop) return;
  const win = getCurrentWindow();
  try { await win.unminimize(); } catch { try { await win.show(); } catch { /* 壳没放行 */ } }
  try { await win.setFocus(); } catch { /* 壳没放行 */ }
}
