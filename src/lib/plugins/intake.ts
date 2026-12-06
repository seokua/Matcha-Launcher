import type { FieldOrigin, PlatformPlugin, PluginSource, ProvenanceField } from '../types';

export type SourceKind = PluginSource['type'];
export const SOURCE_LABEL: Record<SourceKind, string> = { github: 'GitHub', workshop: '创意工坊', local: '本地文件' };

export function parseGithub(input: string): { repo: string; url: string } | null {
  const m = /^(?:https?:\/\/)?(?:www\.)?github\.com\/([A-Za-z0-9-]{1,39})\/([A-Za-z0-9._-]{1,100})(?:[/?#].*)?$/i.exec(input.trim());
  if (!m || m[2] === '.' || m[2] === '..') return null;
  const repo = `${m[1]}/${m[2].replace(/\.git$/i, '')}`;
  return { repo, url: input.trim().startsWith('http') ? input.trim() : `https://${input.trim()}` };
}
export function parseWorkshop(input: string): { id: string; url: string } | null {
  const s = input.trim();
  const id = /^\d{6,12}$/.test(s) ? s : /^(?:https?:\/\/)?steamcommunity\.com\/(?:sharedfiles|workshop)\/filedetails\/?\?(?:[^#]*&)?id=(\d{6,12})/i.exec(s)?.[1];
  return id ? { id, url: `https://steamcommunity.com/sharedfiles/filedetails/?id=${id}` } : null;
}

export const originOf = (p: PlatformPlugin, field: ProvenanceField): FieldOrigin => p.provenance?.fields[field] ?? 'developer';
export function provenanceSummary(p: PlatformPlugin): { kind: 'developer' | 'user'; label: string; hasUser: boolean } {
  const hasUser = Object.values(p.provenance?.fields ?? {}).includes('user');
  return { kind: hasUser ? 'user' : 'developer', label: hasUser ? '手动修改' : '开发者提供', hasUser };
}

// 宽松的版本比较：v1.6.0 / 1.6 / 1.6.0-beta.1
export function newerVersion(latest: string | undefined, current: string): boolean {
  if (!latest) return false;
  const parse = (v: string) => v.replace(/^v/i, '').split(/[.-]/).map(x => /^\d+$/.test(x) ? Number(x) : x);
  const a = parse(latest), b = parse(current);
  for (let i = 0; i < Math.max(a.length, b.length); i++) {
    const x = a[i] ?? 0, y = b[i] ?? 0;
    if (x === y) continue;
    if (typeof x === 'number' && typeof y === 'number') return x > y;
    return typeof x === 'number'; // 1.6.0 > 1.6.0-beta
  }
  return false;
}
// GitHub 比版本号；创意工坊没有版本号，比接入时记录的更新时间（ISO 字符串）
export function sourceHasUpdate(p: PlatformPlugin): boolean {
  const latest = p.source?.latest;
  if (!latest) return false;
  if (latest.version) return newerVersion(latest.version, p.source?.version ?? p.version);
  return !!latest.publishedAt && !!p.source?.version && latest.publishedAt > p.source.version;
}
