import assert from 'node:assert/strict';

export async function verifyGameWindow(evaluate, gameRoot) {
  const until = async (expression, label) => {
    for (let n = 0; n < 100; n++) {
      if (await evaluate(expression)) return;
      await new Promise(resolve => setTimeout(resolve, 100));
    }
    throw Error(label + ' timed out');
  };
  await until("import('/src/lib/stores/app.svelte.ts').then(({app})=>app.ready)", 'application');
  await evaluate("Array.from(document.querySelectorAll('button')).find(b=>b.textContent.trim()==='跳过')?.click()");
  await evaluate(`(async()=>{
    const {app}=await import('/src/lib/stores/app.svelte.ts');
    const {api}=await import('/src/lib/api/index.ts');
    const {prefs}=await import('/src/lib/stores/prefs.svelte.ts');
    const {getCurrentWindow}=await import('/node_modules/@tauri-apps/api/window.js');
    window.__gameWindowTest={running:true,stops:0,win:getCurrentWindow(),
      start:async()=>{window.__gameWindowTest.running=true;app.launchState='requested';await app.refreshGame();},
      exit:async()=>{window.__gameWindowTest.running=false;await app.refreshGame();},
    };
    await window.__gameWindowTest.win.show();
    await window.__gameWindowTest.win.setFocus();
    api.gameStatus=async()=>({root:${JSON.stringify(gameRoot)},running:window.__gameWindowTest.running,pid:123,startedAt:'1'});
    api.stopGame=async()=>{window.__gameWindowTest.stops++;window.__gameWindowTest.running=false;return {status:'stopped'};};
    prefs.afterLaunch='minimize';app.route='home';await window.__gameWindowTest.start();
  })()`);
  await until("window.__gameWindowTest.win.isMinimized()", 'minimized launcher');
  await evaluate("window.__gameWindowTest.exit()");
  await until("window.__gameWindowTest.win.isMinimized().then(v=>!v)", 'restored launcher');
  assert.equal(await evaluate("window.__gameWindowTest.win.isFocused()"), false, 'game exit must not take focus');
  console.log('Window restore completed');
  await evaluate("window.__gameWindowTest.win.toggleMaximize()");
  await until("window.__gameWindowTest.win.isMaximized()", 'maximized launcher');
  await evaluate("window.__TAURI_INTERNALS__.invoke('restore_after_game')");
  assert.equal(await evaluate("window.__gameWindowTest.win.isMaximized()"), true, 'restoration must leave an already restored window unchanged');
  await evaluate(`window.__TAURI_INTERNALS__.invoke('browser_call',{
    action:'navigate',params:{id:'tab-game-exit',url:location.origin+'/@vite/client'}
  })`);
  for (let n = 0; n < 3; n++) {
    await evaluate("window.__gameWindowTest.start()");
    await until("window.__gameWindowTest.win.isMinimized()", 'launcher minimized with child webview');
    await evaluate("window.__gameWindowTest.exit()");
    await until("window.__gameWindowTest.win.isMinimized().then(v=>!v)", 'launcher restored with child webview');
    assert.equal(await evaluate("window.__gameWindowTest.win.isMaximized()"), true, 'restore must preserve maximization');
    assert.equal(await evaluate("window.__gameWindowTest.win.isFocused()"), false, 'game exit must not take focus');
  }
  console.log('Window restore with child webview completed');
  await evaluate(`(async()=>{
    const {app}=await import('/src/lib/stores/app.svelte.ts');
    await app.refresh();window.__gameWindowTest.running=true;await app.refreshGame();
  })()`);
  await until("Boolean(document.querySelector('.home .stop:not(:disabled)'))", 'stop button');
  await evaluate("document.querySelector('.home .stop').click()");
  await until("Boolean(document.querySelector('dialog[open] .primary'))", 'stop confirmation');
  await evaluate("document.querySelector('dialog[open] .primary').click()");
  await until("import('/src/lib/stores/app.svelte.ts').then(({app})=>!app.stoppingGame&&!app.confirmation&&app.launchState==='idle')", 'stop completion');
  assert.equal(await evaluate("window.__gameWindowTest.stops"), 1);
  assert.equal(await evaluate("document.querySelector('dialog[open]')===null"), true);
  await evaluate("document.querySelector('[aria-label=\"最小化\"]').click()");
  await until("window.__gameWindowTest.win.isMinimized()", 'title bar response after stopping');
  await evaluate("window.__gameWindowTest.win.unminimize()");
  await until("window.__gameWindowTest.win.isMinimized().then(v=>!v)", 'restored window before close');
  await evaluate("document.querySelector('[aria-label=\"收起到系统托盘\"]').click()");
  await until("window.__gameWindowTest.win.isVisible().then(v=>!v)", 'close button hides the window');
  await evaluate("window.__gameWindowTest.win.show()");
  await until("window.__gameWindowTest.win.isVisible()", 'reopened window');
  await evaluate("window.__gameWindowTest.start()");
  await until("window.__gameWindowTest.win.isMinimized()", 'game minimizes the reopened window');
  await evaluate("window.__gameWindowTest.win.unminimize()");
  await evaluate("document.querySelector('[aria-label=\"收起到系统托盘\"]').click()");
  await until("window.__gameWindowTest.win.isVisible().then(v=>!v)", 'close during game hides the window');
  await evaluate("window.__gameWindowTest.exit()");
  // Allow the asynchronous restoration request to run before checking that it respects tray state.
  await new Promise(resolve=>setTimeout(resolve,300));
  assert.equal(await evaluate("window.__gameWindowTest.win.isVisible()"), false, 'game exit must keep a manually hidden window in the tray');
  await evaluate("window.__gameWindowTest.win.show()");
  await evaluate("document.querySelector('[aria-label=\"收起到系统托盘\"]').click()");
  await until("window.__gameWindowTest.win.isVisible().then(v=>!v)", 'close still works after game exit');
}
