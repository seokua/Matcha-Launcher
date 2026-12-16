import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import path from 'node:path';
import { vpkFixture, addonInfo } from './fixtures.mjs';

export const collectionFixtureIds = ['810001', '810002', '810003'];
export function collectionFixtureSettings(gameRoot) {
  const key = gameRoot.replaceAll('/', '\\').toLowerCase();
  return {
    modSources: { [key]: Object.fromEntries(collectionFixtureIds.map(id => [`${id}.vpk`, { source: 'workshop', workshopId: id, author: 'fixture' }])) },
    mapDownloadGroups: { [key]: [{ rootId: collectionFixtureIds[0], kind: 'item', title: 'Fixture campaign', memberIds: collectionFixtureIds }] },
  };
}

export async function verifyMapCollections({ ipc, evaluate, gameRoot }) {
  const addons = path.join(gameRoot, 'left4dead2/addons');
  const ids = collectionFixtureIds.map(id => `${id}.vpk`);
  for (const [i, id] of ids.entries()) {
    await vpkFixture(path.join(addons, id), { 'addoninfo.txt': addonInfo(i === 2 ? 'Fixture campaign Audio' : `Fixture campaign Part ${i + 1} of 2`), [i === 2 ? 'sound/fixture.wav' : `maps/fixture${i}.bsp`]: `fixture ${i}` });
  }
  const snapshot = await ipc('snapshot'); assert.equal(snapshot.ok, true, JSON.stringify(snapshot));
  const group = snapshot.result.modCollections.find(g => g.name === 'Fixture campaign');
  assert.ok(group); assert.deepEqual(group.modIds, ids);
  const until = async (read, label) => { for (let n = 0; n < 150; n++) { const value = await read(); if (value) return value; await new Promise(resolve => setTimeout(resolve, 100)); } throw Error('Timed out: ' + label); };
  await evaluate(`(async()=>{const {app}=await import('/src/lib/stores/app.svelte.ts');await app.refresh();app.modFilter.category='all';app.modFilter.status='all';app.route='mods';})()`);
  await until(() => evaluate(`document.querySelectorAll('[data-mod-collection]').length === 1`), 'one collection card');
  assert.equal(await evaluate(`${JSON.stringify(ids)}.some(id=>document.querySelector('[data-mod="'+id+'"]'))`), false);
  await evaluate(`document.querySelector('[data-mod-collection] [role="switch"]').click()`);
  await until(async () => { const s = await ipc('snapshot'); return ids.every(id => !s.result.profiles[0].modIds.includes(id)); }, 'disable whole map');
  await until(() => evaluate(`(()=>{const b=document.querySelector('[data-mod-collection] [role="switch"]');return b && !b.disabled && b.getAttribute('aria-checked')==='false'})()`), 'disabled map UI ready');
  await evaluate(`document.querySelector('[data-mod-collection] [role="switch"]').click()`);
  await until(async () => { const s = await ipc('snapshot'); return ids.every(id => s.result.profiles[0].modIds.includes(id)); }, 'enable whole map');
  await until(() => evaluate(`import('/src/lib/stores/app.svelte.ts').then(({app})=>!app.busy)`), 'profile refresh completed');
  await evaluate(`document.querySelector('[data-mod-collection]').click()`);
  await until(() => evaluate(`document.querySelectorAll('dialog[open] .member').length === 3`), 'member details');
  await evaluate(`document.querySelector('dialog[open] button[aria-label="关闭"]').click()`);
  const other = await ipc('save-mod-collection', { collection: { name: 'Other campaign', modIds: ['smoke.vpk', ids[2]] }, gameRoot }, true);
  assert.equal(other.ok, true, JSON.stringify(other));
  await evaluate(`import('/src/lib/stores/app.svelte.ts').then(({app})=>app.refresh())`);
  await evaluate(`document.querySelector('[data-mod-collection="${group.id}"] [role="switch"]').click()`);
  await until(async () => { const s = await ipc('snapshot'); return !s.result.profiles[0].modIds.includes(ids[0]) && !s.result.profiles[0].modIds.includes(ids[1]) && s.result.profiles[0].modIds.includes(ids[2]); }, 'shared audio retained');
  await until(() => evaluate(`(()=>{const b=document.querySelector('[data-mod-collection="${group.id}"] [role="switch"]');return b&&!b.disabled&&b.getAttribute('aria-checked')==='false'})()`), 'shared map UI ready');
  await evaluate(`document.querySelector('[data-mod-collection="${group.id}"] [role="switch"]').click()`);
  await until(() => evaluate(`import('/src/lib/stores/app.svelte.ts').then(({app})=>!app.busy)`), 'shared profile saved');
  assert.equal((await ipc('dissolve-mod-collection', { id: other.result.id, gameRoot }, true)).ok, true);
  const request = { ids: [ids[0]], automatic: false, name: 'renamed-map', gameRoot };
  const plan = await ipc('mod-rename-preview', request); assert.equal(plan.ok, true);
  const rename = await ipc('mod-rename-apply', { ...request, signature: plan.result.signature }, true); assert.equal(rename.ok, true, JSON.stringify(rename));
  const renamed = 'renamed-map.vpk';
  const updated = (await ipc('snapshot')).result.modCollections.find(g => g.id === group.id);
  assert.ok(updated.modIds.includes(renamed)); assert.ok(!updated.modIds.includes(ids[0]));
  const save = await ipc('save-mod-collection', { collection: { id: group.id, name: 'Edited campaign', modIds: [renamed, ids[2]] }, gameRoot }, true);
  assert.equal(save.ok, true, JSON.stringify(save));
  const edited = (await ipc('snapshot')).result.modCollections.find(g => g.id === group.id);
  assert.deepEqual(edited.modIds, [renamed, ids[2]]); assert.equal(edited.automatic, false);
  await evaluate(`import('/src/lib/stores/app.svelte.ts').then(({app})=>app.refresh())`);
  await until(() => evaluate(`!!document.querySelector('[data-mod="${ids[1]}"]')`), 'removed member becomes its own card');
  const dissolve = await ipc('dissolve-mod-collection', { id: group.id, gameRoot }, true); assert.equal(dissolve.ok, true, JSON.stringify(dissolve));
  assert.equal((await ipc('snapshot')).result.modCollections.length, 0);
  for (const id of [renamed, ids[1], ids[2]]) assert.ok((await fs.stat(path.join(addons, id))).isFile());
  console.log(JSON.stringify({ automaticMapCollections: true, oneCard: true, groupEnableDisable: true, sharedAudioRetained: true, memberDetails: true, renameMembership: true, manualAdjustment: true, dissolvePreservesFiles: true }));
}
