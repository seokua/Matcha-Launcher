import { onBridgeEvent } from '../api/bridge';
import { gameSettings } from './game-settings.svelte';
import { downloads } from './downloads.svelte';

export const SCOPES = ['game-settings', 'download-settings', 'launcher-behavior', 'ui-prefs'] as const;
export type SettingsScope = (typeof SCOPES)[number];
export const settingsEpoch = $state<Record<SettingsScope, number>>(
  Object.fromEntries(SCOPES.map(s => [s, 0])) as Record<SettingsScope, number>);
export function initSettingsSync(): () => void {
  return onBridgeEvent(event => {
    if (event.type !== 'settings_changed') return;
    const scopes: string[] = Array.isArray(event.scopes) ? event.scopes : [event.scope];
    for (const scope of SCOPES) {
      if (!scopes.includes(scope)) continue;
      settingsEpoch[scope]++;
      if (scope === 'game-settings') void gameSettings.load();
      if (scope === 'download-settings') void downloads.loadLimits();
    }
  });
}
