import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import path from 'node:path';
import os from 'node:os';
import net from 'node:net';
import http from 'node:http';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { createFixture, peFixture, vpkFixture, addonInfo, zipFixture } from './fixtures.mjs';
import { verifyServerControls } from './servers.mjs';
import { verifyWelcome, verifyL4nToggle } from './welcome.mjs';
import { verifyVpkRename } from './vpk-rename.mjs';
import { verifyGameWindow } from './game-window.mjs';
import { verifyMapCollections, collectionFixtureSettings } from './map-collections.mjs';
import { verifyMemory } from './memory.mjs';

const project=fileURLToPath(new URL('../../',import.meta.url));
const workshopNetwork=process.argv.includes('--workshop-network');
const performanceOnly=process.argv.includes('--performance');
const memoryOnly=process.argv.includes('--memory');
const revealOnly=process.argv.includes('--reveal');
const workshopDownload=process.argv.includes('--workshop-download');
const serverConnect=process.argv.includes('--server-connect');
const welcomeOnly=process.argv.includes('--welcome');
const vpkRenameOnly=process.argv.includes('--vpk-rename');
const mapCollectionsOnly=process.argv.includes('--map-collections');
const gameWindowOnly=process.argv.includes('--game-window');
assert.ok(process.versions.bun,'Run this check with Bun');
const base=await fs.mkdtemp(path.join(os.tmpdir(),'matcha-desktop-smoke-'));
const identifier='com.seokua.matcha.smoke'+randomUUID().replaceAll('-','');
const sleep=ms=>new Promise(resolve=>setTimeout(resolve,ms));
async function port() {
  const server=net.createServer();
  await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));
  const value=server.address().port;
  await new Promise(resolve=>server.close(resolve));return value;
}
async function run(program,args,env) {
  const child=spawn(program,args,{cwd:project,windowsHide:true,env,stdio:['ignore','ignore','pipe']});
  let errors='';child.stderr.on('data',chunk=>{errors+=chunk;});
  await new Promise((resolve,reject)=>{
    child.once('error',reject);
    child.once('exit',code=>code===0?resolve():reject(new Error(program+' failed: '+errors)));
  });
}
let app,vite,socket,site;
const requests=[];
let appErrors = '';
const config=await fs.readFile(path.join(project,'src-tauri/tauri.dev.conf.json'),'utf8');
const shellConfig=JSON.parse(await fs.readFile(path.join(project,'src-tauri/tauri.conf.json'),'utf8'));
try {
  const game=await createFixture(base);
  if(welcomeOnly) {
    await fs.writeFile(path.join(game.gameRoot,'left4dead2.exe'),Buffer.concat([peFixture([],{dll:false}),Buffer.from('left4neko.dll\0-hide_neko\0')]));
    await fs.writeFile(path.join(game.gameRoot,'bin/left4neko.dll'),peFixture());
  }
  await vpkFixture(path.join(game.gameRoot,'left4dead2/addons/smoke.vpk'),{'addoninfo.txt':addonInfo('Native smoke'),'materials/smoke.vmt':'fixture'});
  const data=path.join(base,'data');await fs.mkdir(data);
  await fs.writeFile(path.join(data,'settings.json'),JSON.stringify({
    version:1,gameRoot:game.gameRoot,profiles:[{id:'default',name:'默认方案',modIds:[],pluginIds:[]}],
    ...(mapCollectionsOnly ? collectionFixtureSettings(game.gameRoot) : {}),
    activeProfileId:'default',categories:[{id:'cat-none',name:'未分类',builtin:true}],assignments:{},modMeta:{},favoriteCollections:[],
  }));
  const vitePort=await port(),debugPort=await port();
  const debugArguments='--remote-debugging-port='+debugPort+' --remote-allow-origins=*';
  const override=JSON.stringify({...JSON.parse(config),identifier,build:{devUrl:'http://localhost:'+vitePort},
    app:{windows:shellConfig.app.windows.map(window=>({...window,additionalBrowserArgs:debugArguments}))}});
  console.log('Building isolated Tauri fixture');
  await run('cargo',['build','--manifest-path','src-tauri/Cargo.toml','--bin','matcha'],
    {...process.env,TAURI_CONFIG:override});
  vite=spawn(process.env.MATCHA_SMOKE_VITE_RUNTIME ?? process.execPath,['node_modules/vite/bin/vite.js','--host','127.0.0.1','--port',String(vitePort),'--strictPort'],
    {cwd:project,windowsHide:true,env:{...process.env,MATCHA_VITE_DESKTOP:'1'},stdio:['ignore','pipe','pipe']});
  vite.stdout.on('data',chunk=>{appErrors+='Vite: '+chunk;});
  vite.stderr.on('data',chunk=>{appErrors+='Vite: '+chunk;});
  console.log('Waiting for Vite fixture on port '+vitePort);
  let ready=false;
  for(let n=0;n<600;n++) {
    if(vite.exitCode!==null)throw Error('Vite fixture exited: '+vite.exitCode);
    ready=await fetch('http://127.0.0.1:'+vitePort,{signal:AbortSignal.timeout(1000)}).then(r=>r.ok).catch(()=>false);
    if(ready)break;await sleep(100);
  }
  assert.ok(ready,'Vite did not start');
  const binary=path.resolve(project,process.env.CARGO_TARGET_DIR??'src-tauri/target','debug','matcha.exe');
  app=spawn(binary,['--tray'],{cwd:project,windowsHide:true,stdio:['ignore','ignore','pipe'],
    env:{...process.env,BEACON_DATA_DIR:data,WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS:debugArguments}});
  app.stderr.on('data',chunk=>{appErrors+=chunk;});
  console.log('Waiting for Tauri fixture');
  let target;
  for(let n=0;n<200;n++) {
    const pages=await fetch('http://127.0.0.1:'+debugPort+'/json',{signal:AbortSignal.timeout(1000)}).then(r=>r.json()).catch(()=>[]);
    target=pages.find(p=>p.url?.includes(':'+vitePort));
    if(target)break;await sleep(100);
  }
  assert.ok(target,'Tauri WebView2 did not expose its local test view');
  socket=new WebSocket(target.webSocketDebuggerUrl);
  await new Promise((resolve,reject)=>{socket.addEventListener('open',resolve,{once:true});socket.addEventListener('error',reject,{once:true});});
  const pending=new Map();let sequence=0;
  socket.addEventListener('message',event=>{
    const message=JSON.parse(event.data);pending.get(message.id)?.(message);pending.delete(message.id);
  });
  const send=(method,params)=>new Promise((resolve,reject)=>{const id=++sequence;const timeout=setTimeout(()=>{pending.delete(id);reject(Error('WebView2 request timed out: '+method));},45000);pending.set(id,message=>{clearTimeout(timeout);resolve(message);});socket.send(JSON.stringify({id,method,params}));});
  let ipcReady=false;
  for(let n=0;n<200;n++) {
    const response=await send('Runtime.evaluate',{returnByValue:true,expression:"typeof window.__TAURI_INTERNALS__?.invoke==='function'"});
    if(response.result?.result?.value===true){ipcReady=true;break;}
    await sleep(100);
  }
  if(!ipcReady){const debug=await send('Runtime.evaluate',{returnByValue:true,expression:"({url:location.href,title:document.title,html:document.documentElement.outerHTML.slice(0,1600)})"});throw Error('Tauri IPC did not initialize: '+JSON.stringify(debug));}
  if(!workshopDownload&&!serverConnect&&!welcomeOnly&&!gameWindowOnly&&!memoryOnly) {
  const probe=await send('Runtime.evaluate',{awaitPromise:true,returnByValue:true,expression:
    "(async()=>{const call=(command,params={})=>window.__TAURI_INTERNALS__.invoke('beacon_call',{command,params});const r=await call('snapshot');const config=await call('game-settings-set',{display:{mode:'default',width:null,height:null,refreshHz:null},fpsMax:144,novid:true,console:false,highPriority:false,extraArgs:'',autoexec:{enabled:true,values:{volume:'0.35'},extra:''}});const rejected=await call('nonexistent-command');const removed=!rejected.ok&&rejected.error?.code==='unsupported_capability';const bili=await call('bilibili-search',{keyword:''});const nativeBilibili=!bili.ok&&bili.error?.code==='invalid_argument';return {ok:r.ok,fixture:r.result?.mods?.some(m=>m.title==='Native smoke'),config:config.ok&&config.result?.effective?.modded?.includes('144'),removed,nativeBilibili,errors:{snapshot:r.error,config:config.error,rejected:rejected.error,bilibili:bili.error}}})()"});
  const value=probe.result?.result?.value;
  assert.deepEqual(value && {ok:value.ok,fixture:value.fixture,config:value.config,removed:value.removed,nativeBilibili:value.nativeBilibili},
    {ok:true,fixture:true,config:true,removed:true,nativeBilibili:true},JSON.stringify(probe));
  assert.match(await fs.readFile(path.join(game.gameRoot,'left4dead2','cfg','autoexec.cfg'),'utf8'),/volume "0.35"/);
  }
  const evaluate=async expression=>{const r=await send('Runtime.evaluate',{awaitPromise:true,returnByValue:true,expression});if(r.result?.exceptionDetails)throw Error(JSON.stringify(r));return r.result?.result?.value;};
  const ipc=(command,params={},approved=false)=>evaluate(`window.__TAURI_INTERNALS__.invoke('beacon_call',${JSON.stringify({command,params,confirmation:{approved,source:'user'}})})`);
  const browser=(action,params={})=>evaluate(`window.__TAURI_INTERNALS__.invoke('browser_call',${JSON.stringify({action,params})})`);
  if(mapCollectionsOnly) {
    console.log('Checking automatic map collections and one-card management');
    await verifyMapCollections({ipc,evaluate,gameRoot:game.gameRoot});
  } else if(gameWindowOnly) {
    console.log('Checking game exit, window restore and stop controls');
    await verifyGameWindow(evaluate, game.gameRoot);
  } else if(vpkRenameOnly) {
    console.log('Checking VPK file naming and batch title naming');
    await verifyVpkRename({ipc,evaluate,base,gameRoot:game.gameRoot});
  } else if(welcomeOnly) {
    console.log('Checking welcome setup, summary, reopen and update failure messages');
    await verifyWelcome(evaluate,game.gameRoot,async name=>{
      const capture=await send('Page.captureScreenshot',{format:'png',captureBeyondViewport:false});
      await fs.writeFile(path.join(project,'.tools',`welcome-${name}.png`),Buffer.from(capture.result.data,'base64'));
    });
    await verifyL4nToggle(evaluate);
  } else if(serverConnect) {
    console.log('Checking in-game server controls with captured Steam requests');
    await verifyServerControls(evaluate,game.gameRoot);
  } else if(workshopDownload) {
    console.log('Checking Steam friends, pasted workshop link and download controls');
    const friends=await ipc('friend-servers');assert.equal(friends.ok,true,JSON.stringify(friends.error));
    assert.ok(Array.isArray(friends.result));
    const itemId=process.argv.find(a=>a.startsWith('--item='))?.slice(7)??'3396441138';
    assert.match(itemId,/^[1-9]\d{0,19}$/);
    assert.equal((await ipc('community-set',{enabled:true,apiLine:'primary',ipMode:'auto',fixedIp:'',dnsMode:'dnspod',customDns:''})).ok,true);
    assert.equal((await ipc('download-settings-set',{maxConcurrent:1,speedLimit:1024*1024})).ok,true);
    const until=async(read,label)=>{for(let n=0;n<500;n++){const value=await read();if(value)return value;await sleep(100);}throw Error(label+' timed out');};
    await evaluate("Array.from(document.querySelectorAll('button')).find(b=>b.textContent.trim()==='跳过')?.click()");
    await evaluate("import('/src/lib/stores/app.svelte.ts').then(m=>m.app.route='workshop')");
    await until(()=>evaluate("Boolean(document.querySelector('.paste[type=button]'))"),'workshop page');
    await evaluate("document.querySelector('.paste[type=button]').click()");
    await until(()=>evaluate("Boolean(document.querySelector('dialog[open] textarea'))"),'paste dialog');
    await evaluate(`(()=>{const input=document.querySelector('dialog textarea');input.value='https://steamcommunity.com/sharedfiles/filedetails/?id=${itemId}';input.dispatchEvent(new Event('input',{bubbles:true}));})()`);
    await sleep(100);
    const readStarted=performance.now();
    await evaluate("Array.from(document.querySelectorAll('dialog footer button')).find(b=>b.textContent.includes('读取')).click()");
    await until(()=>evaluate("Boolean(document.querySelector('dialog .item'))"),'link resolution');
    const readMs=performance.now()-readStarted;
    assert.match(await evaluate("document.querySelector('dialog .item .t').textContent"),/\S/);
    await evaluate("Array.from(document.querySelectorAll('dialog footer button')).find(b=>b.textContent.trim().startsWith('下载 ')).click()");
    const task=await until(async()=>{const list=await ipc('task-list');assert.equal(list.ok,true,JSON.stringify(list));return list.result.find(t=>t.workshopId===itemId);},'queued download');
    const row=async()=>{const list=await ipc('task-list');const current=list.result.find(t=>t.taskId===task.taskId);if(current?.state==='failed')throw Error(JSON.stringify(current));return current;};
    const downloading=await until(async()=>{const t=await row();return t.done>=1024*1024&&t;},'first download bytes');
    await evaluate("import('/src/lib/stores/app.svelte.ts').then(m=>m.app.route='downloads')");
    const stopStarted=performance.now();
    const stopped=await ipc('task-cancel',{taskId:task.taskId});assert.equal(stopped.result?.state,'canceled',JSON.stringify(stopped));
    const cancelMs=performance.now()-stopStarted;
    const retryStarted=performance.now();
    const retried=await ipc('task-retry',{taskId:task.taskId},true);assert.equal(retried.result?.state,'queued',JSON.stringify(retried));
    assert.equal(retried.result.done,0);
    const retryMs=performance.now()-retryStarted;
    await until(async()=>{const t=await row();return t.done>=1024*1024&&t;},'retried download bytes');
    assert.equal((await ipc('task-cancel',{taskId:task.taskId})).result?.state,'canceled');
    assert.ok(cancelMs<1000&&retryMs<1000,JSON.stringify({cancelMs,retryMs}));
    const metrics={itemId,readMs,cancelMs,retryMs,totalBytes:downloading.total,friends:true};
    await fs.writeFile(path.join(project,'.tools','workshop-download.json'),JSON.stringify(metrics,null,2));
    console.log(JSON.stringify(metrics));
  } else if(revealOnly) {
    console.log('Checking Explorer folder and file selection');
    const folder=path.join(base,'示例 库, test');await fs.mkdir(folder);
    const file=path.join(folder,'示例 pack, 01.vpk');await fs.writeFile(file,'fixture');
    for(const [target,selected] of [[folder,''],[file,file],[file.replaceAll('\\','/'),file]]) {
      const reply=await ipc('reveal-path',{path:target});assert.equal(reply.ok,true,JSON.stringify(reply));
      await run('powershell.exe',['-NoLogo','-NoProfile','-NonInteractive','-File',path.join(project,'tests/desktop/assert-reveal.ps1')],
        {...process.env,MATCHA_REVEAL_FOLDER:folder,MATCHA_REVEAL_SELECTED:selected});
    }
    assert.equal((await ipc('reveal-path',{path:path.join(folder,'missing.vpk')})).error?.code,'path_missing');
  } else if(memoryOnly) {
    await verifyMemory({evaluate,ipc,pid:app.pid,project});
  } else if(performanceOnly) {
    await evaluate("Array.from(document.querySelectorAll('button')).find(b=>b.textContent.trim()==='跳过')?.click()");
    assert.equal(await evaluate("performance.getEntriesByType('resource').some(r=>r.name.includes('/src/lib/pages/Mods.svelte'))"),false,'Mods loaded before navigation');
    const measure=async command=>{const times=[];for(let n=0;n<8;n++){const start=performance.now();const reply=await ipc(command);assert.equal(reply.ok,true,JSON.stringify(reply));times.push(performance.now()-start);}return times.sort((a,b)=>a-b)[4];};
    const snapshotMs=await measure('snapshot'),gameStatusMs=await measure('game-status');
    const state=await ipc('game-status');assert.equal(state.result.running,false);assert.equal(state.result.root,game.gameRoot);
    await evaluate("import('/src/lib/stores/app.svelte.ts').then(m=>m.app.refreshGame())");
    const assets=await evaluate("(async()=>{const font=await new FontFace('MatchaAssetCheck',\"url('/fonts/maiyuan/KNMaiyuan-Regular.woff2')\").load();const music=new Audio();const loaded=new Promise((resolve,reject)=>{music.onloadedmetadata=resolve;music.onerror=()=>reject(Error('Music could not decode'));});music.preload='metadata';music.src=await import('/src/lib/sound/home-music.ts').then(m=>m.homeMusicUrl());await loaded;const duration=music.duration;music.removeAttribute('src');music.load();return {font:font.status,duration};})()");
    assert.equal(assets.font,'loaded');assert.ok(Math.abs(assets.duration-960)<1,JSON.stringify(assets));
    for(const [route,selector] of [['mods','.mods'],['settings','.settings'],['downloads','section[aria-label="下载"]'],['plugins','.plugins'],['servers','.servers']]) {
      await evaluate(`import('/src/lib/stores/app.svelte.ts').then(m=>m.app.route=${JSON.stringify(route)})`);
      let mounted=false;for(let n=0;n<100;n++){mounted=await evaluate(`Boolean(document.querySelector('main ${selector}'))`);if(mounted)break;await sleep(100);}
      assert.ok(mounted,'Lazy page did not mount: '+route);
    }
    const metrics={snapshotMs,gameStatusMs,font:assets.font,musicSeconds:assets.duration,lazyPages:5};
    await fs.writeFile(path.join(project,'.tools','performance.json'),JSON.stringify(metrics,null,2));
    console.log(JSON.stringify(metrics));
  } else if(workshopNetwork) {
    await evaluate("Array.from(document.querySelectorAll('button')).find(b=>b.textContent.trim()==='跳过')?.click()");
    const config={enabled:true,apiLine:'primary',ipMode:'auto',fixedIp:'',dnsMode:'dnspod',customDns:''};
    for(const apiLine of ['primary','backup']) {
      console.log('Checking workshop '+apiLine+' API and configured DNS');
      const saved=await ipc('community-set',{...config,apiLine});assert.equal(saved.ok,true,JSON.stringify(saved));
      const check=await ipc('community-check');assert.equal(check.ok,true,JSON.stringify(check));
      const page=await ipc('workshop-browse',{page:1,kind:'item',sort:'trend',search:'',tag:''});
      assert.equal(page.ok,true,JSON.stringify(page));assert.ok(page.result.items.length>0);
      const item=page.result.items.find(i=>i.hasPreview&&i.appId===550);assert.ok(item,'Workshop did not return a preview item');
      const detail=await ipc('workshop-detail',{id:item.id});assert.equal(detail.ok,true,JSON.stringify(detail));assert.equal(detail.result.appId,550);
      if(apiLine==='primary') {
        console.log('Checking workshop CDN selection and native thumbnail');
        const preview=await ipc('workshop-preview',{id:item.id,size:'card'});assert.equal(preview.ok,true,JSON.stringify(preview));
        assert.match(preview.result.dataUrl??'',/^data:image\/jpeg;base64,/);
        const status=await ipc('community-status');assert.ok(status.result.selection?.ip);assert.equal(status.result.selecting,false);
        console.log(JSON.stringify({selectedIP:status.result.selection.ip,bytesPerSecond:status.result.selection.bytesPerSecond}));
      }
    }
    assert.equal((await ipc('community-set',config)).ok,true);
    await evaluate("Promise.all([import('/src/lib/stores/app.svelte.ts'),import('/src/lib/stores/nav.svelte.ts')]).then(([a,n])=>{a.app.route='settings';n.nav.settings='network';})");
    let visible=false;
    for(let n=0;n<50;n++) {
      visible=await evaluate("Boolean(document.querySelector('#set-network .state.active'))&&document.querySelector('#set-network')?.nextElementSibling?.id==='set-downloads'");
      if(visible)break;await sleep(100);
    }
    assert.ok(visible,'Community acceleration is not in its original settings position');
    const screenshot=await send('Page.captureScreenshot',{format:'png',captureBeyondViewport:false});
    await fs.writeFile(path.join(project,'.tools','workshop-network.png'),Buffer.from(screenshot.result.data,'base64'));
    assert.equal((await ipc('community-set',{...config,enabled:false})).ok,true);
  } else {
  const webVpk=await vpkFixture(path.join(base,'browser-smoke.vpk'),{'addoninfo.txt':addonInfo('Browser smoke'),'materials/browser.vmt':'fixture'});
  const archive=zipFixture({'browser-smoke.vpk':await fs.readFile(webVpk)});
  const visits=[];
  site=http.createServer((req,res)=>{
    requests.push(req.url);
    const url=new URL(req.url,'http://localhost');
    if(url.pathname==='/report'){visits.push(Object.fromEntries(url.searchParams));res.end('ok');return;}
    if(url.pathname==='/download.zip'){res.writeHead(200,{'Content-Disposition':'attachment; filename=browser-smoke.zip','Content-Type':'application/octet-stream','Content-Length':archive.length});res.end(archive);return;}
    res.setHeader('Content-Type','text/html');res.end('<script>(async()=>{'+(url.pathname==='/seed'?"document.cookie='matcha_fixture=kept; Max-Age=3600; Path=/';":'')+"await fetch('/report?stage='+location.pathname.slice(1)+'&cookie='+encodeURIComponent(document.cookie));"+(url.pathname==='/receive'?"location.href='/download.zip';":'')+'})()</script>');
  });
  await new Promise(resolve=>site.listen(0,'127.0.0.1',resolve));
  const origin='http://127.0.0.1:'+site.address().port;
  const until=async(read,label='operation')=>{for(let n=0;n<300;n++){const result=await read();if(result)return result;await sleep(100);}const state=await browser('downloads');const error=await evaluate("import('/src/lib/browser/browser.svelte.ts').then(m=>m.browser.error)");throw Error('Desktop native '+label+' timed out: '+JSON.stringify({state,error,requests}));};
  console.log('Checking native browser cookie storage');
  await browser('navigate',{id:'tab-native-smoke',url:origin+'/seed'});
  await until(()=>visits.some(v=>v.stage==='seed'&&v.cookie==='matcha_fixture=kept'),'cookie seed');
  console.log('Checking native browser download and import');
  await browser('navigate',{id:'tab-native-smoke',url:origin+'/receive'});
  const row=await until(async()=>{const rows=await browser('downloads');const failed=rows.find(d=>d.state==='failed');if(failed)throw Error('Native download failed: '+JSON.stringify(failed));return rows.find(d=>d.state==='done');},'browser download');
  const imported=await ipc('browser-import',{id:row.id,selected:['browser-smoke.vpk']},true);assert.equal(imported.ok,true,JSON.stringify(imported));assert.equal(imported.result.errors.length,0);
  assert.equal((await browser('downloads')).find(d=>d.id===row.id).cleaned,true);
  console.log('Checking native storage move and cookie preservation');
  const chosen=path.join(base,'chosen');const moved=await ipc('storage-move',{path:chosen},true);assert.equal(moved.ok,true,JSON.stringify(moved));
  await until(async()=>{const r=await ipc('storage-get');if(r.result?.move?.error)throw Error(r.result.move.error);return !r.result?.move && r.result?.location?.path===chosen;});
  assert.ok((await browser('downloads')).find(d=>d.id===row.id).path.startsWith(chosen));
  await browser('navigate',{id:'tab-native-smoke',url:origin+'/after'});
  await until(()=>visits.some(v=>v.stage==='after'&&v.cookie==='matcha_fixture=kept'));
  }
  const quit=[
    "Add-Type -TypeDefinition 'using System; using System.Runtime.InteropServices; public static class SmokeQuit { public delegate bool Callback(IntPtr h,IntPtr p); [DllImport(\"user32.dll\")] public static extern bool EnumWindows(Callback c,IntPtr p); [DllImport(\"user32.dll\")] public static extern uint GetWindowThreadProcessId(IntPtr h,out uint p); [DllImport(\"user32.dll\")] public static extern bool PostThreadMessageW(uint t,uint m,IntPtr w,IntPtr l); }';",
    "$taskPid=[uint32]$env:MATCHA_SMOKE_PID;",
    "[SmokeQuit]::EnumWindows({param($taskHandle,$unused) [uint32]$taskWindowPid=0; $taskThread=[SmokeQuit]::GetWindowThreadProcessId($taskHandle,[ref]$taskWindowPid); if($taskWindowPid -eq $taskPid){[SmokeQuit]::PostThreadMessageW($taskThread,0x0012,[IntPtr]::Zero,[IntPtr]::Zero)|Out-Null;return $false};return $true},[IntPtr]::Zero)|Out-Null",
  ].join('\n');
  await run('powershell.exe',['-NoLogo','-NoProfile','-NonInteractive','-Command',quit],{...process.env,MATCHA_SMOKE_PID:String(app.pid)});
  for(let n=0;n<150 && app.exitCode===null;n++)await sleep(100);
  assert.equal(app.exitCode,0,'Tauri did not exit gracefully');
  if(serverConnect) console.log(JSON.stringify({homepageConnection:true,serverListConnection:true,friendConnection:true,copyFallback:true,gameStatePreserved:true,gracefulExit:true}));
  if(welcomeOnly) console.log(JSON.stringify({welcomeIntro:true,gameEnvironment:true,appearance:true,summary:true,reopen:true,skip:true,updateFailureMessage:true,l4nToggle:true,nextLaunchCount:true,gracefulExit:true}));
  if(gameWindowOnly) console.log(JSON.stringify({gameStop:true,windowRestore:true,closeToTray:true,hiddenAfterGameExit:true,repeatedClose:true,gracefulExit:true}));
  if(!serverConnect&&!welcomeOnly&&!vpkRenameOnly&&!gameWindowOnly&&!mapCollectionsOnly) {
  console.log(JSON.stringify(workshopDownload ? {desktopIPC:true,steamFriends:true,pastedWorkshopLink:true,cancelRetry:true,gracefulExit:true} : revealOnly ? {desktopIPC:true,explorerFolder:true,explorerSelection:true,unicodeSpacesCommas:true,forwardSlashes:true,missingPath:true,gracefulExit:true} : memoryOnly ? {desktopIPC:true,steamFriendMemory:true,gracefulExit:true} : performanceOnly ? {desktopIPC:true,lightweightGameStatus:true,lazyPages:true,font:true,music:true,gracefulExit:true} : workshopNetwork ? {desktopIPC:true,workshopPrimary:true,workshopBackup:true,workshopDNS:true,cdnSelection:true,thumbnail:true,settingsUI:true,gracefulExit:true} : {desktopIPC:true,nativeMods:true,nativeGameSettings:true,nativeBilibili:true,nativeBrowserImport:true,nativeStorageMove:true,cookiesPreserved:true,modelRemoved:true,gracefulExit:true}));
  }
} catch (error) {
  const log = await fs.readFile(path.join(base,'data','logs','desktop-service.log'),'utf8').catch(()=> '');
  throw new Error(error.message+'\nDesktop service log:\n'+log+'\nApplication stderr:\n'+appErrors+'\nApplication exit: '+app?.exitCode, {cause:error});
} finally {
  socket?.close();
  site?.closeAllConnections();site?.close();
  if(app?.exitCode===null)await run('taskkill.exe',['/PID',String(app.pid),'/T','/F'],process.env).catch(()=>{});
  if(vite?.exitCode===null)await run('taskkill.exe',['/PID',String(vite.pid),'/T','/F'],process.env).catch(()=>{});
  await sleep(1000);
  assert.equal(path.dirname(base),os.tmpdir());
  assert.ok(path.basename(base).startsWith('matcha-desktop-smoke-'));
  await fs.rm(base,{recursive:true,force:true,maxRetries:20,retryDelay:250}).catch(error=>console.error('Fixture cleanup: '+error.message));
  const profile=path.join(process.env.LOCALAPPDATA,identifier);
  assert.equal(path.dirname(profile),process.env.LOCALAPPDATA);
  await fs.rm(profile,{recursive:true,force:true,maxRetries:20,retryDelay:250}).catch(error=>console.error('Profile cleanup: '+error.message));
  // Restore the normal development binary after the isolated configuration.
  await run('cargo',['build','--manifest-path','src-tauri/Cargo.toml','--bin','matcha'],{...process.env,TAURI_CONFIG:config});
}
