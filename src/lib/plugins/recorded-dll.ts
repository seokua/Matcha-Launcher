import type { L4nPluginsState, PlatformPlugin, PlatformRuntime } from '../types';
/** Count enabled player-facing mods for the selected mode, once per mod, not once per DLL file. */
export function enabledDllMods(clean: boolean, runtime: PlatformRuntime | null, plugins: PlatformPlugin[], subs: L4nPluginsState | undefined) {
  const l4n = !clean && !!subs?.hostEnabled;
  const sdk = !clean && runtime?.installed && runtime.status !== 'restored' && (runtime.host !== 'l4n' || l4n);
  const matcha = sdk ? plugins.filter(p => p.installed !== false && p.enabled && p.loadRole !== 'dependency' && (p.host ?? 'flare') === 'flare').length : 0;
  const children = l4n ? subs!.plugins.filter(p => p.enabled).length : 0;
  return { total: matcha + children, matcha, children };
}
