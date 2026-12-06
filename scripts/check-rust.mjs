import { readFileSync } from 'node:fs';
import { spawnSync } from 'node:child_process';

const config = readFileSync(new URL('../src-tauri/tauri.dev.conf.json', import.meta.url), 'utf8');
const manifest = 'src-tauri/Cargo.toml';
const commands = process.argv.includes('--test')
  ? [['test','--locked','--manifest-path',manifest,'--all-targets']]
  : [['fmt','--manifest-path',manifest,'--all','--','--check'],
     ['clippy','--locked','--manifest-path',manifest,'--all-targets','--','-D','warnings']];
for (const args of commands) {
  const result = spawnSync('cargo', args, {
    stdio: 'inherit',
    windowsHide: true,
    env: { ...process.env, TAURI_CONFIG: config },
  });
  if (result.error) throw result.error;
  if (result.status !== 0) process.exit(result.status ?? 1);
}
