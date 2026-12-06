import fs from 'node:fs/promises';
import path from 'node:path';
import { localGuideLinks } from './bundle-docs.mjs';

function mappedSource(files, destination, from) {
  const exact = files.get(destination);
  if (exact) return exact;
  for (const [prefix, directory] of files) {
    if (prefix.endsWith('/') && destination.startsWith(prefix)) return path.join(directory, destination.slice(prefix.length));
  }
  throw new Error(`安装包资源缺少 ${destination}${from ? '（' + from + ' 引用）' : ''}`);
}
export async function checkBundleSources(resources, { copies, generated }) {
  for (const [destination, source] of resources) {
    if (/^(?:backend|runtime)\//.test(destination)) throw new Error('桌面包不得携带 JavaScript 服务或脚本运行时');
    await fs.access(source);
  }
  const docs = new Map([...resources, ...copies]);
  const checked = new Set();
  async function visitGuide(file, from) {
    if (checked.has(file)) return;
    checked.add(file);
    let markdown = generated.get(file);
    if (markdown === undefined) {
      const source = mappedSource(docs, file, from);
      if (!file.endsWith('.md')) { await fs.access(source); return; }
      markdown = await fs.readFile(source, 'utf8');
    }
    for (const reference of localGuideLinks(markdown)) {
      if (reference.startsWith('/')) throw new Error(`随包手册请用相对链接：${file} → ${reference}`);
      await visitGuide(path.posix.join(path.posix.dirname(file), decodeURI(reference)), file);
    }
  }
  for (const file of [...generated.keys(), ...[...copies.keys()].filter(file => file.endsWith('.md'))]) await visitGuide(file);
  return { resourceRoots: resources.size, guideTargets: checked.size, runtime: 'tauri-rust' };
}
