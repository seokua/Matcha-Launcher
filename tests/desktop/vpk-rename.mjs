import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import path from 'node:path';
import { createHash } from 'node:crypto';
import { vpkFixture, addonInfo } from './fixtures.mjs';

export async function verifyVpkRename({ ipc, evaluate, gameRoot, base }) {
  const addons = path.join(gameRoot, 'left4dead2/addons');
  const files = ['rename-fixture-1.vpk', 'rename-fixture-2.vpk'];
  for (const [i, name] of files.entries()) {
    await vpkFixture(path.join(addons, name), { 'addoninfo.txt': addonInfo('测试地图'), [`maps/rename-${i}.bsp`]: `map data ${i}` });
  }
  const hash = async file => createHash('sha256').update(await fs.readFile(file)).digest('hex');
  const before = await Promise.all(files.map(name => hash(path.join(addons, name))));
  const bookmark = await ipc('bookmark-files', { paths: [path.join(addons, files[0])] }, true);
  assert.equal(bookmark.ok, true, JSON.stringify(bookmark));
  await assert.rejects(fs.stat(path.join(base, 'data/favorite-files')), { code: 'ENOENT' });
  async function until(read, label) {
    for (let i = 0; i < 150; i++) { const result = await read(); if (result) return result; await new Promise(resolve => setTimeout(resolve, 100)); }
    throw Error('Timed out: ' + label);
  }
  const request = { ids: files, automatic: true, gameRoot };
  const preview = await ipc('mod-rename-preview', request);
  assert.equal(preview.ok, true, JSON.stringify(preview));
  assert.deepEqual(preview.result.changes.map(c => c.newName), ['测试地图.vpk', '测试地图 (2).vpk']);
  const unsupported = await ipc('mod-export-preview', {});
  assert.equal(unsupported.ok, false);
  await evaluate(`(async()=>{const {app}=await import('/src/lib/stores/app.svelte.ts');await app.refresh();app.modFilter.category='all';app.route='mods';})()`);
  await until(() => evaluate(`!!document.querySelector('[data-mod="${files[0]}"] input[type="checkbox"]')`), 'Mod cards');
  await evaluate(`${JSON.stringify(files)}.forEach(id=>document.querySelector('[data-mod="'+id+'"] input[type="checkbox"]').click())`);
  assert.equal(await evaluate(`Array.from(document.querySelectorAll('button')).some(b=>b.textContent.includes('打包导出'))`), false);
  await evaluate(`Array.from(document.querySelectorAll('button')).find(b=>b.textContent.includes('一键命名…')).click()`);
  await until(() => evaluate(`Array.from(document.querySelectorAll('dialog[open] button')).some(b=>b.textContent.includes('确认命名 2')&&!b.disabled)`), 'batch preview');
  await evaluate(`Array.from(document.querySelectorAll('dialog[open] button')).find(b=>b.textContent.includes('确认命名 2')).click()`);
  await until(() => evaluate(`!document.querySelector('dialog[open]')`), 'rename completed');
  const renamed = preview.result.changes.map(c => c.newName);
  assert.deepEqual(await Promise.all(renamed.map(name => hash(path.join(addons, name)))), before);
  for (const name of files) await assert.rejects(fs.stat(path.join(addons, name)), { code: 'ENOENT' });
  const id = preview.result.changes[0].newId;
  const manual = await ipc('mod-rename-preview', { ids: [id], automatic: false, name: '手动命名', gameRoot });
  assert.equal(manual.ok, true, JSON.stringify(manual));
  const apply = await ipc('mod-rename-apply', { ids: [id], automatic: false, name: '手动命名', signature: manual.result.signature, gameRoot }, true);
  assert.equal(apply.ok, true, JSON.stringify(apply));
  assert.equal(await hash(path.join(addons, '手动命名.vpk')), before[0]);
  const snapshot = await ipc('snapshot');
  assert.equal(snapshot.ok, true, JSON.stringify(snapshot));
  const ref = snapshot.result.favoriteRefs['手动命名.vpk'];
  assert.equal(path.resolve(ref.absolutePath).toLowerCase(), path.resolve(addons, '手动命名.vpk').toLowerCase());
  assert.equal(ref.missing, false);
  await fs.unlink(path.join(addons, '手动命名.vpk'));
  assert.equal((await ipc('snapshot')).result.favoriteRefs['手动命名.vpk'].missing, true);
  console.log(JSON.stringify({ vpkRename: true, batchTitles: true, duplicateTitles: true, manualRename: true, unchangedVpkBytes: true, removedExport: true, favoriteReferences: true, noFavoriteCopies: true, missingSource: true }));
}
