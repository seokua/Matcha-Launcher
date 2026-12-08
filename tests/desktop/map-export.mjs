import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import path from 'node:path';
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { vpkFixture, addonInfo, zipFixture } from './fixtures.mjs';

// Read the actual archive using Windows' ZIP implementation, independent of the app.
function zipEntries(file) {
  return JSON.parse(execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', `
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $archive = [IO.Compression.ZipFile]::OpenRead($env:MATCHA_TEST_ZIP)
    $hash = [Security.Cryptography.SHA256]::Create()
    try {
      $entries = @(foreach ($entry in $archive.Entries) {
        $stream = $entry.Open()
        try { [PSCustomObject]@{ name = $entry.FullName; bytes = $entry.Length; sha256 = [BitConverter]::ToString($hash.ComputeHash($stream)).Replace('-', '').ToLowerInvariant() } }
        finally { $stream.Dispose() }
      })
      ConvertTo-Json -InputObject $entries -Compress
    } finally { $hash.Dispose(); $archive.Dispose() }
  `], { encoding: 'utf8', windowsHide: true, env: { ...process.env, MATCHA_TEST_ZIP: file } }));
}

export async function verifyMapExport({ ipc, evaluate, base, gameRoot }) {
  const sources = [];
  const map = () => { const zip = zipFixture({ 'stringtable_dictionary.dct': 'fixture dictionary' }); const header = Buffer.alloc(1036); header.write('VBSP'); header.writeUInt32LE(20, 4); header.writeUInt32LE(1036, 8 + 40 * 16); header.writeUInt32LE(zip.length, 12 + 40 * 16); return Buffer.concat([header, zip]); };
  for (const number of [1, 2, 3]) {
    const title = number === 3 ? '测试地图 Audio' : `测试地图 Part ${number} of 2`;
    const name = `export-fixture-${number}.vpk`, file = path.join(gameRoot, 'left4dead2/addons', name);
    const contents = { 'addoninfo.txt': addonInfo(title), ...(number === 3 ? { 'sound/fixture.wav': Buffer.alloc(4096, number) } : { [`maps/fixture${number}.bsp`]: map(), [`materials/fixture${number}.vtf`]: Buffer.alloc(4096, number), [`maps/fixture${number}.nav`]: 'navigation' }) };
    await vpkFixture(file, contents); sources.push({ name, file, title });
  }
  const hash = async file => createHash('sha256').update(await fs.readFile(file)).digest('hex');
  const originals = await Promise.all(sources.map(s => hash(s.file)));
  const before = await fs.readFile(path.join(base, 'data/settings.json'), 'utf8').then(JSON.parse);
  const output = path.join(base, 'mod-exports'); await fs.mkdir(output);
  const ids = sources.map(s => s.name);
  async function until(read, label) { for (let i = 0; i < 300; i++) { const result = await read(); if (result) return result; await new Promise(resolve => setTimeout(resolve, 100)); } throw Error('Timed out: ' + label); }
  const preview = await ipc('mod-export-preview', { ids, name: 'test_map', mode: 'distribution' });
  assert.equal(preview.ok, true, JSON.stringify(preview)); assert.equal(preview.result.files.length, 3);
  const unsafe = await ipc('mod-export-start', { ids, name: 'test_map', mode: 'distribution', signature: preview.result.signature, target: path.join(gameRoot, 'left4dead2/addons') }, true);
  assert.equal(unsafe.error?.code, 'unsafe_export_target');
  for (const mode of ['distribution', 'server']) {
    await evaluate(`(async()=>{localStorage.setItem('matcha.mod-export-target',${JSON.stringify(output)});const {app}=await import('/src/lib/stores/app.svelte.ts');await app.refresh();app.modFilter.category='all';app.route='mods';})()`);
    await until(() => evaluate(`!!document.querySelector('[data-mod="${ids[0]}"] input[type="checkbox"]')`), 'Mod cards');
    assert.equal(await evaluate(`!!document.querySelector('[aria-label="地图组"]')`), false);
    await evaluate(`${JSON.stringify(ids)}.forEach(id=>document.querySelector('[data-mod="'+id+'"] input[type="checkbox"]').click())`);
    await until(() => evaluate(`Array.from(document.querySelectorAll('button')).some(b=>b.textContent.includes('打包导出…'))`), 'selection toolbar');
    await evaluate(`Array.from(document.querySelectorAll('button')).find(b=>b.textContent.includes('打包导出…')).click()`);
    await until(() => evaluate(`!!document.querySelector('dialog[open] .name input')`), 'export dialog');
    await evaluate(`(()=>{const input=document.querySelector('dialog[open] .name input');input.value='test_map';input.dispatchEvent(new Event('input',{bubbles:true}));document.querySelector('dialog[open] input[value="${mode}"]').click()})()`);
    await evaluate(`Array.from(document.querySelectorAll('dialog[open] button')).find(b=>b.textContent.includes('预览导出')).click()`);
    await until(() => evaluate(`Array.from(document.querySelectorAll('dialog[open] button')).some(b=>b.textContent==='开始导出'&&!b.disabled)`), 'preview');
    if (mode === 'server') assert.ok(await evaluate(`document.querySelector('dialog[open]').textContent.includes('字典存在')`));
    await evaluate(`Array.from(document.querySelectorAll('dialog[open] button')).find(b=>b.textContent==='开始导出').click()`);
    const task = await until(async () => (await ipc('task-list')).result.find(t => t.kind === 'export' && t.exportMode === mode && ['done', 'failed'].includes(t.state)), mode + ' export');
    assert.equal(task.state, 'done', JSON.stringify(task));
    assert.equal(task.fileCount, 3); assert.equal(task.outputs.length, 1);
    const entries = zipEntries(task.outputs[0]);
    assert.equal(entries.length, 3);
    assert.ok(entries.every(f => f.name.endsWith('.vpk') && !/[\\/]/.test(f.name)));
    assert.equal(path.resolve(task.dir).toLowerCase(), path.resolve(output).toLowerCase());
    assert.ok((await fs.readdir(output, { withFileTypes: true })).every(f => f.isFile() && f.name.endsWith('.zip')));
    assert.ok(entries.every(f => f.name.includes(mode === 'server' ? '__server__' : '__client__')));
    if (mode === 'distribution') assert.deepEqual(entries.map(f => f.sha256), originals);
    else { for (const [i, entry] of entries.entries()) assert.ok(entry.bytes < (await fs.stat(sources[i].file)).size); }
    for (const zip of task.outputs) { assert.equal(path.dirname(zip).toLowerCase(), output.toLowerCase()); await fs.unlink(zip); }
    assert.deepEqual(await Promise.all(sources.map(s => hash(s.file))), originals);
  }
  assert.deepEqual(await fs.readFile(path.join(base, 'data/settings.json'), 'utf8').then(JSON.parse), before);
  await ipc('community-set', { enabled: true, apiLine: 'primary', ipMode: 'auto', fixedIp: '', dnsMode: 'system', customDns: '' });
  const collection = await ipc('workshop-resolve', { ids: ['122131588'] }); assert.equal(collection.ok, true, JSON.stringify(collection)); assert.equal(collection.result.groups[0].memberIds.length, 7);
  const incomplete = await ipc('workshop-resolve', { ids: ['121121759'] }); assert.equal(incomplete.ok, true); assert.equal(incomplete.result.groups[0].relationStatus, 'unverified');
  // A debug-only native fixture supplies text without reading or changing the real clipboard.
  await evaluate(`import('/src/lib/stores/app.svelte.ts').then(({app})=>app.route='workshop')`);
  await until(() => evaluate(`!!document.querySelector('.workshop button.paste')`), 'paste button');
  await evaluate(`document.querySelector('.workshop button.paste').click()`);
  await until(() => evaluate(`document.querySelector('dialog[open] textarea')?.value.includes('121121759') || document.querySelector('dialog[open] .source-group')?.textContent.includes('Deathcraft')`), 'clipboard filled');
  await until(() => evaluate(`!!document.querySelector('dialog[open] .source-group')`), 'clipboard parsed');
  assert.ok(await evaluate(`Array.from(document.querySelectorAll('dialog[open] footer button')).some(b=>b.textContent.includes('下载 1')&&!b.disabled)`));
  await evaluate(`document.querySelector('dialog[open] .list input[type="checkbox"]').click()`);
  assert.ok(await evaluate(`Array.from(document.querySelectorAll('dialog[open] footer button')).some(b=>b.textContent.includes('下载 0')&&b.disabled)`));
  await evaluate(`document.querySelector('dialog[open] button[aria-label="关闭"]').click()`);
  console.log(JSON.stringify({ selectedModExport: true, fullPackage: true, serverTrim: true, localOriginalsPreserved: true, clipboardPaste: true, dependencyMembers: 7, undeclaredPartWarning: true }));
}
