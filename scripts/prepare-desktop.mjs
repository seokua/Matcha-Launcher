import fs from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { execFileSync } from 'node:child_process';
import { bundleDocs, writeBundleDocs } from './lib/bundle-docs.mjs';
import { checkBundleSources } from './lib/check-bundle-sources.mjs';

const project = fileURLToPath(new URL('../', import.meta.url));
const config = JSON.parse(await fs.readFile(path.join(project, 'src-tauri/tauri.conf.json'), 'utf8'));
const resources = new Map(Object.entries(config.bundle.resources).filter(([source]) => source !== '../build/desktop-resources/')
  .map(([source, dest]) => [dest, path.resolve(project, 'src-tauri', source)]));
const docs = await bundleDocs(project, { appName: config.productName });
const checked = await checkBundleSources(resources, docs);
if (process.argv.includes('--check')) {
  console.log(JSON.stringify(checked));
} else {
  const build = path.join(project, 'build');
  await fs.mkdir(build, { recursive: true });
  const parent = await fs.realpath(build);
  const root = await fs.realpath(project);
  if (!parent.startsWith(root + path.sep)) throw Error('Resource directory is outside the repository');
  const target = path.join(parent, 'desktop-resources');
  await fs.rm(target, { recursive: true, force: true });
  await fs.mkdir(target);
  await writeBundleDocs(target, docs);
  const licenses = new Map([
    ['Maiyuan-OFL.txt', 'assets/web/fonts/maiyuan/OFL.txt'],
    ['DSH-Browser-LICENSE.txt', 'docs/licenses/DSH-Browser-LICENSE.txt'],
    ['DSH-Browser-SOURCE.md', 'src/lib/browser/dsh/SOURCE.md'],
    ['dr_wav-SOURCE.txt', 'native/vendor/dr_wav/SOURCE.txt'],
    ['dr_wav-LICENSE.txt', 'native/vendor/dr_wav/LICENSE.txt'],
  ]);
  await fs.mkdir(path.join(target, 'licenses'));
  for (const [name, source] of licenses) await fs.copyFile(path.join(project, source), path.join(target, 'licenses', name));
  await fs.writeFile(path.join(target, 'release.json'), JSON.stringify({
    version: config.version, identifier: config.identifier, builtAt: new Date().toISOString(),
    commit: execFileSync('git', ['rev-parse', 'HEAD'], { cwd: project, encoding: 'utf8', windowsHide: true }).trim(),
    platform: 'windows', architecture: 'x64', format: 'nsis',
  }, null, 2));
  console.log(JSON.stringify({ resources: target, ...checked }));
}
