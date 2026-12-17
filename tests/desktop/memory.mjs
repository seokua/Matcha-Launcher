import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import fs from 'node:fs/promises';
import path from 'node:path';

const execute = promisify(execFile);
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));

async function processMemory(pid) {
  assert.ok(Number.isInteger(pid) && pid > 0);
  const { stdout } = await execute('powershell.exe', ['-NoProfile', '-Command',
    `$p=Get-Process -Id ${pid}; [pscustomobject]@{privateBytes=$p.PrivateMemorySize64;handles=$p.HandleCount;threads=$p.Threads.Count}|ConvertTo-Json -Compress`,
  ], { windowsHide: true });
  return JSON.parse(stdout.trim());
}

// Use the real Steam client, but keep launcher settings and game files isolated.
export async function verifyMemory({ evaluate, ipc, pid, project }) {
  await evaluate("Array.from(document.querySelectorAll('button')).find(b=>b.textContent.trim()==='跳过')?.click()");
  await evaluate("import('/src/lib/stores/app.svelte.ts').then(m=>m.app.route='downloads')");
  await sleep(1000);
  const read = async (concurrency = 1) => {
    const replies = await Promise.all(Array.from({ length: concurrency }, () => ipc('friend-servers')));
    for (const reply of replies) assert.equal(reply.ok, true,
      'Steam must be open and signed in for this check: ' + JSON.stringify(reply.error));
  };
  for (let n = 0; n < 3; n++) await read();
  const before = await processMemory(pid);
  for (let n = 0; n < 30; n++) await read();
  const after = await processMemory(pid);
  // Warm Tauri's blocking worker pool before measuring concurrent calls; new thread
  // stacks are intentional allocations, so compare the same concurrency level.
  await read(10);
  const concurrentBefore = await processMemory(pid);
  for (let batch = 0; batch < 3; batch++) await read(10);
  const concurrentAfter = await processMemory(pid);
  const growth = (before, after) => ({ before, after,
    privateGrowthMiB: (after.privateBytes - before.privateBytes) / 1024 ** 2,
    handleGrowth: after.handles - before.handles,
  });
  const metrics = { sequential: growth(before, after), concurrent: growth(concurrentBefore, concurrentAfter) };
  await fs.writeFile(path.join(project, '.tools', 'memory.json'), JSON.stringify(metrics, null, 2));
  console.log(JSON.stringify(metrics));
  for (const [mode, result] of Object.entries(metrics)) {
    assert.ok(result.privateGrowthMiB < 16, `${mode} Steam friend reads retain native memory`);
    assert.ok(result.handleGrowth < 12, `${mode} Steam friend reads retain native handles`);
  }
}
