// 主页玩家卡片用的 Steam 账号资料。只在主页打开时读一次，头像是 data URL，不放进 5 秒轮询的快照里。
import { api } from '../api';
import type { SteamProfile } from '../types';

export const steam = $state<{
  profile: SteamProfile | null;
  /** none：本机找不到 Steam 账号 */
  status: 'idle' | 'loading' | 'ready' | 'none' | 'error';
}>({ profile: null, status: 'idle' });

let pending: Promise<void> | null = null;

export function loadSteamProfile(force = false): Promise<void> {
  if (pending) return pending;
  if (!force && (steam.status === 'ready' || steam.status === 'none')) return Promise.resolve();
  steam.status = 'loading';
  pending = api.steamProfile()
    .then((r) => {
      steam.profile = r.profile;
      steam.status = r.profile ? 'ready' : 'none';
    })
    .catch(() => { steam.status = 'error'; })
    .finally(() => { pending = null; });
  return pending;
}
