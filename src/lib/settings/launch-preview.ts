export type DisplayMode = 'default' | 'fullscreen' | 'windowed' | 'noborder';
export interface LaunchPreferences {
  display: { mode: DisplayMode; width: number | null; height: number | null; refreshHz: number | null };
  fpsMax: number | null; novid: boolean; console: boolean; lowViolence?: boolean;
  consoleLog: boolean; highPriority: boolean; extraArgs: string;
}
export const baseLaunchArgv = (mode: string, extraArgs = ''): string[] => mode === 'development' ? ['-insecure']
  : mode === 'clean' ? ['-steam', '-novid', '-hide_neko', ...(/(?:^|\s)-vulkan(?=\s|$)/i.test(extraArgs) ? ['-vulkan'] : [])]
  : ['-steam', '-novid'];
const aliases = new Map(Object.entries({ '-freq': '-refresh', '-width': '-w', '-height': '-h', '-full': '-fullscreen', '-sw': '-windowed', '-window': '-windowed', '-win': '-windowed', '-startwindowed': '-windowed' }));
/** Immediate draft preview; Rust validates and builds the actual launch request. */
export function buildLaunchArgv(base: readonly string[], v: LaunchPreferences, extra: string[]): string[] {
  const groups = new Map<string, string[]>();
  let screenRate: string[] | undefined;
  const add = (...group: string[]) => {
    const raw = group[0].toLowerCase(), key = aliases.get(raw) ?? raw;
    if (key === '-fullscreen') { groups.delete('-windowed'); groups.delete('-noborder'); }
    if (key === '-windowed' || key === '-noborder') { groups.delete('-fullscreen'); if (screenRate && groups.get('-refresh') === screenRate) groups.delete('-refresh'); }
    groups.delete(key); groups.set(key, group); return group;
  };
  for (const token of base) if (token !== '-novid' || v.novid) add(token);
  const d = v.display;
  if (d.mode === 'fullscreen') { add('-fullscreen'); if (d.refreshHz !== null) screenRate = add('-refresh', String(d.refreshHz)); }
  if (d.mode === 'windowed' || d.mode === 'noborder') add('-windowed');
  if (d.mode === 'noborder') add('-noborder');
  if (d.width !== null && d.height !== null) { add('-w', String(d.width)); add('-h', String(d.height)); }
  if (v.novid && !groups.has('-novid')) add('-novid');
  if (v.console) add('-console');
  if (v.lowViolence) add('-lv');
  if (v.consoleLog) add('-condebug');
  if (v.highPriority) add('-high');
  if (v.fpsMax !== null) add('+fps_max', String(v.fpsMax));
  let group: string[] = [];
  for (const token of extra) { if (/^[+-][a-z_]/i.test(token) && group.length) { add(...group); group = []; } group.push(token); }
  if (group.length) add(...group);
  return [...groups.values()].flat();
}
export function setL4nLaunch(extra: string, enabled: boolean): string {
  const on = !/(?:^|\s)-hide_neko(?=\s|$)/i.test(extra);
  if (enabled === on) return extra;
  return enabled ? extra.replace(/(^|\s)-hide_neko(?=\s|$)/gi, '').trim() : [extra.trimEnd(), '-hide_neko'].filter(Boolean).join(' ');
}
