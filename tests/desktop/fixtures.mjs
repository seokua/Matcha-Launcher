import fs from 'node:fs/promises';
import path from 'node:path';
function crc32Update(crc, bytes) { for (const byte of bytes) { crc ^= byte; for (let i=0;i<8;i++) crc = (crc >>> 1) ^ ((crc & 1) ? 0xedb88320 : 0); } return crc >>> 0; }
// Deliberately non-executable PE fixtures: only metadata parsing is exercised.
export function peFixture(names = [], { architecture = 'x86', dll = true } = {}) {
  const b = Buffer.alloc(4096); b.writeUInt16LE(0x5a4d, 0); b.writeUInt32LE(0x80, 0x3c);
  const pe = 0x80, optional = pe + 24;
  b.writeUInt32LE(0x4550, pe); b.writeUInt16LE(architecture === 'x86' ? 0x14c : 0x8664, pe + 4);
  b.writeUInt16LE(1, pe + 6); b.writeUInt16LE(0xe0, pe + 20); b.writeUInt16LE(dll ? 0x2000 : 0x0002, pe + 22);
  b.writeUInt16LE(0x10b, optional); b.writeUInt32LE(0x200, optional + 60); b.writeUInt32LE(16, optional + 92);
  b.writeUInt32LE(0x1000, optional + 96); b.writeUInt32LE(0x800, optional + 100);
  const section = optional + 0xe0; b.write('.edata', section, 'ascii');
  b.writeUInt32LE(0x800, section + 8); b.writeUInt32LE(0x1000, section + 12); b.writeUInt32LE(0x800, section + 16); b.writeUInt32LE(0x200, section + 20);
  b.writeUInt32LE(names.length, 0x200 + 24); b.writeUInt32LE(0x1040, 0x200 + 32);
  let stringOffset = 0x400;
  names.forEach((name, index) => {
    b.writeUInt32LE(stringOffset - 0x200 + 0x1000, 0x240 + index * 4);
    b.write(`${name}\0`, stringOffset, 'ascii'); stringOffset += name.length + 1;
  });
  return b;
}
export async function vpkFixture(file, resources, { version = 1, preload = 3, split = false } = {}) {
  const groups = new Map(); let embeddedOffset = 0, externalOffset = 0;
  const embedded = [], external = [];
  for (const [name, content] of Object.entries(resources)) {
    const ext = path.posix.extname(name).slice(1) || ' ', dir = path.posix.dirname(name) === '.' ? ' ' : path.posix.dirname(name);
    const stem = path.posix.basename(name, ext === ' ' ? '' : '.' + ext), data = Buffer.from(content);
    const inline = data.subarray(0, preload), rest = data.subarray(preload), shard = split && name !== 'addoninfo.txt';
    const record = Buffer.alloc(18); record.writeUInt32LE((crc32Update(0xffffffff, data) ^ 0xffffffff) >>> 0, 0); record.writeUInt16LE(inline.length, 4);
    record.writeUInt16LE(shard ? 0 : 0x7fff, 6); record.writeUInt32LE(shard ? externalOffset : embeddedOffset, 8);
    record.writeUInt32LE(rest.length, 12); record.writeUInt16LE(0xffff, 16);
    if (shard) { external.push(rest); externalOffset += rest.length; } else { embedded.push(rest); embeddedOffset += rest.length; }
    if (!groups.has(ext)) groups.set(ext, new Map());
    const dirs = groups.get(ext); if (!dirs.has(dir)) dirs.set(dir, []);
    dirs.get(dir).push(Buffer.concat([Buffer.from(stem + '\0'), record, inline]));
  }
  const chunks = [];
  for (const [ext, dirs] of groups) {
    chunks.push(Buffer.from(ext + '\0'));
    for (const [dir, records] of dirs) chunks.push(Buffer.from(dir + '\0'), ...records, Buffer.from([0]));
    chunks.push(Buffer.from([0]));
  }
  chunks.push(Buffer.from([0])); const tree = Buffer.concat(chunks), header = Buffer.alloc(version === 1 ? 12 : 28);
  header.writeUInt32LE(0x55aa1234, 0); header.writeUInt32LE(version, 4); header.writeUInt32LE(tree.length, 8);
  if (version === 2) header.writeUInt32LE(embeddedOffset, 12);
  await fs.mkdir(path.dirname(file), { recursive: true });
  await fs.writeFile(file, Buffer.concat([header, tree, ...embedded]));
  if (split) await fs.writeFile(file.replace(/_dir\.vpk$/, '_000.vpk'), Buffer.concat(external));
  return file;
}
export const addonInfo = title => `"AddonInfo" { "addontitle" "${title}" "addonauthor" "Flare 离线夹具" "addonversion" "1.0" }`;
// Small uncompressed ZIP fixture writer; no production extraction code is reused.
export function zipFixture(files) {
  const local = [], central = []; let offset = 0;
  for (const [name, value] of Object.entries(files)) {
    const n = Buffer.from(name), data = Buffer.from(value), crc = (crc32Update(0xffffffff, data) ^ 0xffffffff) >>> 0;
    const h = Buffer.alloc(30); h.writeUInt32LE(0x04034b50); h.writeUInt16LE(20, 4); h.writeUInt32LE(crc, 14); h.writeUInt32LE(data.length, 18); h.writeUInt32LE(data.length, 22); h.writeUInt16LE(n.length, 26);
    const c = Buffer.alloc(46); c.writeUInt32LE(0x02014b50); c.writeUInt16LE(20, 4); c.writeUInt16LE(20, 6); c.writeUInt32LE(crc, 16); c.writeUInt32LE(data.length, 20); c.writeUInt32LE(data.length, 24); c.writeUInt16LE(n.length, 28); c.writeUInt32LE(offset, 42);
    local.push(h, n, data); central.push(c, n); offset += h.length + n.length + data.length;
  }
  const cd = Buffer.concat(central), end = Buffer.alloc(22); end.writeUInt32LE(0x06054b50); end.writeUInt16LE(Object.keys(files).length, 8); end.writeUInt16LE(Object.keys(files).length, 10); end.writeUInt32LE(cd.length, 12); end.writeUInt32LE(offset, 16);
  return Buffer.concat([...local, cd, end]);
}
export async function createFixture(base) {
  const gameRoot=path.join(base,'game');
  for (const sub of ['bin','left4dead2/addons','left4dead2/cfg']) await fs.mkdir(path.join(gameRoot,sub),{recursive:true});
  await fs.writeFile(path.join(gameRoot,'left4dead2.exe'),peFixture([],{dll:false}));
  return {gameRoot};
}
