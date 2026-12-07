import assert from 'node:assert/strict';

export async function verifyServerControls(evaluate, gameRoot) {
  const until=async(expression,label)=>{
    for(let n=0;n<150;n++) {
      const value=await evaluate(expression);if(value)return value;
      await new Promise(resolve=>setTimeout(resolve,100));
    }
    const state=await evaluate("import('/src/lib/stores/app.svelte.ts').then(({app})=>({route:app.route,state:app.launchState,busy:app.busy,requests:window.__serverTest?.requests,toasts:app.toasts.map(t=>t.text)}))");
    throw Error(label+' did not become ready: '+JSON.stringify(state));
  };
  await until("import('/src/lib/stores/app.svelte.ts').then(m=>m.app.ready)",'application');
  await evaluate("Array.from(document.querySelectorAll('button')).find(b=>b.textContent.trim()==='跳过')?.click()");
  await evaluate(`(async()=>{
    const {app}=await import('/src/lib/stores/app.svelte.ts');
    const {gameSettings}=await import('/src/lib/stores/game-settings.svelte.ts');
    const {api}=await import('/src/lib/api/index.ts');
    const {serverApi}=await import('/src/lib/api/servers.ts');
    await app.refreshGame();await gameSettings.load();
    const server={id:'server-fixture',name:'Fixture server',addr:'127.0.0.1:27015',connectAddr:'127.0.0.1:27016',
      favorite:true,status:'online',label:'',map:'c1m1_hotel',mode:'战役',modeId:'coop',players:1,maxPlayers:4,bots:0,
      ping:20,tags:[],vac:true,password:false,gamePort:27016,checkedAt:new Date().toISOString(),lastSeen:null,error:''};
    const friend={...server,id:'friend:127.0.0.1:27016',friends:['测试好友'],avatars:[null]};
    const layout={groups:[],loose:[server.id]};
    const test={requests:[],copies:[],fail:false,launchedAt:Date.now()-5000};window.__serverTest=test;
    serverApi.connectRunning=async address=>{
      test.requests.push({address});
      if(test.fail)throw Object.assign(Error('Fixture connection failed'),{code:'steam_connect'});
      return {status:'requested'};
    };
    const unexpected=async()=>{throw Error('Unexpected launch or configuration write');};
    serverApi.connect=unexpected;api.launch=unexpected;gameSettings.flush=unexpected;
    api.gameStatus=async()=>({root:${JSON.stringify(gameRoot)},running:true,pid:123,startedAt:'fixture'});
    serverApi.state=async()=>({servers:[server],serverLayout:layout});
    serverApi.query=serverApi.list=async()=>[server];
    serverApi.friends=async()=>[friend];serverApi.friendInfo=async()=>friend;
    Object.defineProperty(navigator,'clipboard',{configurable:true,value:{writeText:async text=>test.copies.push(text)}});
    app.serverStore.acceptSnapshot([server],layout);
    app.game={...app.game,running:true,pid:123,startedAt:'fixture'};
    app.launchState='running';app.launchedAt=test.launchedAt;app.busy='';app.stoppingGame=false;
    app.launchConfig={...app.launchConfig,mode:'modded',vacMode:'insecure'};
    gameSettings.status='error';
    app.route='home';
  })()`);
  const checkRequest=async(count)=>{
    await until(`window.__serverTest.requests.length===${count}`,'connection request');
    await until("import('/src/lib/stores/app.svelte.ts').then(m=>!m.app.busy)",'connection completion');
    const value=await evaluate("import('/src/lib/stores/app.svelte.ts').then(({app})=>({request:window.__serverTest.requests.at(-1),state:app.launchState,launchedAt:app.launchedAt,expected:window.__serverTest.launchedAt,confirmation:app.confirmation}))");
    assert.equal(value.request.address,'127.0.0.1:27016');
    assert.equal(value.state,'running');assert.equal(value.launchedAt,value.expected);assert.equal(value.confirmation,null);
  };
  await until("Boolean(document.querySelector('.home .srv:not(:disabled)'))",'favorite server');
  assert.equal(await evaluate("document.querySelector('.home .srv').title"),'连接服务器');
  await evaluate("document.querySelector('.home .srv').click()");await checkRequest(1);
  await evaluate("document.querySelector('.home .srv-copy').click()");
  assert.deepEqual(await evaluate("window.__serverTest.copies"),['connect 127.0.0.1:27016']);
  await evaluate("import('/src/lib/stores/app.svelte.ts').then(m=>m.app.route='servers')");
  await until("Boolean(document.querySelector('.servers .connect:not(:disabled)'))",'server list');
  await evaluate("document.querySelector('.servers .connect').click()");await checkRequest(2);
  await evaluate("import('/src/lib/stores/app.svelte.ts').then(m=>m.app.friendsOpen=true)");
  await until("Boolean(document.querySelector('#friends-playing .refresh:not(:disabled)'))",'friend refresh');
  await evaluate("document.querySelector('#friends-playing .refresh').click()");
  await until("Boolean(document.querySelector('#friends-playing .person.interactive'))",'friend row');
  await evaluate("document.querySelector('#friends-playing .person.interactive').click()");
  await until("Boolean(document.querySelector('#friends-playing .join:not(:disabled)'))",'friend connection');
  assert.equal(await evaluate("document.querySelector('#friends-playing .join').textContent.trim().startsWith('加入游戏')"),true);
  await evaluate("document.querySelector('#friends-playing .join').click()");await checkRequest(3);
  await evaluate("import('/src/lib/stores/app.svelte.ts').then(m=>{m.app.friendsOpen=false;m.app.route='home';});window.__serverTest.fail=true");
  await until("Boolean(document.querySelector('.home .srv:not(:disabled)'))",'favorite server');
  await evaluate("document.querySelector('.home .srv').click()");await checkRequest(4);
  await until("import('/src/lib/stores/app.svelte.ts').then(({app})=>app.toasts.some(t=>t.kind==='error'&&t.actions.some(a=>a.label==='复制连接命令')))",'copy fallback');
  await evaluate("import('/src/lib/stores/app.svelte.ts').then(({app})=>app.toasts.findLast(t=>t.kind==='error').actions.find(a=>a.label==='复制连接命令').run())");
  assert.equal(await evaluate("window.__serverTest.copies.at(-1)"),'connect 127.0.0.1:27016');
  const idle=await evaluate("import('/src/lib/stores/app.svelte.ts').then(({app})=>{app.launchState='idle';const server=app.servers[0];const insecure=app.serverCopyOnly(server);app.launchConfig.mode='clean';const label=app.serverConnectLabel(server);app.launchState='running';return {insecure,label};})");
  assert.deepEqual(idle,{insecure:true,label:'启动并连接'});
}
