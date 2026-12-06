// 关于与数据页面共用应用信息。
import { launcherApi, type AppInfo } from '../api/launcher';

export const appInfo = $state<{ info: AppInfo | null; version: string; error: string; loaded: boolean }>({
  info: null, version: __APP_VERSION__, error: '', loaded: false,
});

let pending: Promise<void> | null = null;
export function loadAppInfo(): Promise<void> {
  if (appInfo.loaded) return Promise.resolve();
  pending ??= (async () => {
    const r = await launcherApi.appInfo();
    if (r.ok) { appInfo.info = r.value; appInfo.version = r.value.version || appInfo.version; }
    else appInfo.error = r.error;
    appInfo.loaded = true;
  })().finally(() => { pending = null; });
  return pending;
}
