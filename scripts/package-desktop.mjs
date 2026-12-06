import fs from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';

const project = fileURLToPath(new URL('../', import.meta.url));
if (process.argv.includes('--check')) {
  execFileSync(process.execPath, [path.join(project, 'scripts/prepare-desktop.mjs'), '--check'], { stdio: 'inherit', windowsHide: true });
} else {
  const config = JSON.parse(await fs.readFile(path.join(project, 'src-tauri/tauri.conf.json'), 'utf8'));
  const name = `Matcha_${config.version}_x64-setup.exe`;
  const target = path.resolve(project, process.env.CARGO_TARGET_DIR ?? 'src-tauri/target', 'release/bundle/nsis', name);
  const header = Buffer.alloc(2);
  const file = await fs.open(target, 'r');
  try { await file.read(header, 0, 2, 0); } finally { await file.close(); }
  if (header.toString() !== 'MZ') throw Error('Installer is not a Windows executable');
  await fs.mkdir(path.join(project, 'release'), { recursive: true });
  const output = path.join(project, 'release', name);
  await fs.copyFile(target, output);
  const sha256 = createHash('sha256').update(await fs.readFile(output)).digest('hex');
  console.log(JSON.stringify({ installer: output, bytes: (await fs.stat(output)).size, sha256 }));
}
