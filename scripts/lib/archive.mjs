import { execFileSync } from 'node:child_process';
export function safeResourcePath(value) {
  if (!value || value.startsWith('/') || value.includes('\\') || value.split('/').some(p => !p || p === '.' || p === '..' || /[<>:"|?*\x00-\x1f]/.test(p) || /[ .]$/.test(p) || /^(?:con|prn|aux|nul|com\d|lpt\d)(?:\.|$)/i.test(p))) throw new Error('Unsafe archive path: '+value);
  return value;
}
export async function withZip(file, work) {
  const tar = (args, limit) => execFileSync('tar.exe', args, {windowsHide:true,maxBuffer:limit});
  const names=tar(['-tf',file],4*1024*1024).toString('utf8').trim().split(/\r?\n/);
  const entries=new Map();
  if (names.length>4096) throw new Error('Too many archive entries');
  for (const name of names) { safeResourcePath(name.replace(/\/$/,'')); if(entries.has(name))throw new Error('Duplicate archive entry'); entries.set(name,{}); }
  if(tar(['-tvf',file],4*1024*1024).toString('utf8').trim().split(/\r?\n/).some(line=>!/^[-d]/.test(line)))throw new Error('Linked or special archive entry');
  return work({entries,read:async(name,limit)=>{if(!entries.has(name)||name.endsWith('/'))throw new Error('Archive file missing');return tar(['-xOf',file,name],limit);}});
}
