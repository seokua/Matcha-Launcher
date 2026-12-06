/** Preserve draft comments, semicolon commands and line endings while editing direct assignments. */
function scan(text: string) {
  const parts = text.split(/(\r\n|\r|\n)/);
  const found: { line: number; start: number; end: number; key: string; value: string; quoted: boolean }[] = [];
  for (let n = 0; n < parts.length; n += 2) {
    const line = parts[n]; let quoted = false, start = 0;
    for (let i = 0; i <= line.length; i++) {
      const c = line[i];
      if (c === '"') { quoted = !quoted; continue; }
      const comment = !quoted && c === '/' && line[i + 1] === '/';
      if (i < line.length && !comment && (quoted || c !== ';')) continue;
      if (quoted) break;
      const raw = line.slice(start, i), lead = raw.length - raw.trimStart().length, body = raw.trim();
      const part = /^(?:"(\w+)"|(\w+))\s+(.+)$/.exec(body);
      if (part) { const q = /^"([^"]*)"$/.exec(part[3]); found.push({ line: n, start: start + lead, end: start + lead + body.length, key: (part[1] ?? part[2]).toLowerCase(), value: q?.[1] ?? part[3], quoted: !!q }); }
      if (comment) break;
      start = i + 1;
    }
  }
  return { parts, found };
}
export const assignments = (text: string) => new Map(scan(text).found.map(a => [a.key, a.value]));
export function replaceAssignment(text: string, key: string, value: string): string {
  const { parts, found } = scan(text);
  const hit = [...found].reverse().find(a => a.key === key.toLowerCase());
  if (!hit) return text;
  const line = parts[hit.line], name = /^("?\w+"?)/.exec(line.slice(hit.start, hit.end))![1];
  parts[hit.line] = line.slice(0, hit.start) + `${name} ${hit.quoted ? `"${value}"` : value}` + line.slice(hit.end);
  return parts.join('');
}
export function appendSection(text: string, title: string, lines: string[]): string {
  const eol = /\r\n|\r|\n/.exec(text)?.[0] ?? '\n';
  const gap = !text || text.endsWith(eol + eol) ? '' : text.endsWith(eol) ? eol : eol + eol;
  return text + gap + [`// ${title}`, ...lines].join(eol);
}
