import assert from 'node:assert/strict';

export async function verifyWelcome(evaluate, gameRoot, capture) {
  const until = async (expression, label) => {
    for (let n = 0; n < 150; n++) {
      if (await evaluate(expression)) return;
      await new Promise(resolve => setTimeout(resolve, 100));
    }
    throw Error(label + ' did not become ready');
  };
  await until("import('/src/lib/stores/app.svelte.ts').then(m=>m.app.ready)", 'application');
  assert.equal(await evaluate("document.querySelector('.welcome h1')?.textContent"), 'Matcha');
  assert.equal(await evaluate("document.querySelector('.welcome footer .primary')?.textContent.trim()"), '开始设置');
  assert.equal(await evaluate("document.querySelectorAll('.welcome .progress li').length"), 4);
  assert.equal(await evaluate("Boolean(document.querySelector('.welcome #set-root'))"), false);
  assert.equal(await evaluate("document.querySelector('.shell').inert"), true);
  if (capture) await capture('intro');
  await evaluate("document.querySelector('.welcome footer .primary').click()");
  await until("Boolean(document.querySelector('.welcome #set-root'))", 'game page');
  assert.ok((await evaluate("document.querySelector('.welcome #set-root').textContent")).includes(gameRoot));
  await until("document.querySelector('.welcome .environment').textContent.includes('autoexec')", 'game settings');
  assert.match(await evaluate("document.querySelector('.welcome .environment').textContent"), /L4N[\s\S]*DXVK[\s\S]*autoexec/);
  await evaluate("document.querySelector('.welcome footer .primary').click()");
  await until("Boolean(document.querySelector('.welcome .looks'))", 'appearance page');
  await evaluate("document.querySelector('.welcome input[value=matcha-light]').click()");
  assert.equal(await evaluate("import('/src/lib/theme/theme.svelte.ts').then(m=>m.theme.look)"), 'matcha-light');
  assert.equal(await evaluate("Boolean(document.querySelector('.welcome input[type=file][accept=\"image/*\"]'))"), true);
  await evaluate("document.querySelector('.welcome footer .ghost').click()");
  await until("Boolean(document.querySelector('.welcome #set-root'))", 'back navigation');
  await evaluate("document.querySelector('.welcome footer .primary').click()");
  await until("Boolean(document.querySelector('.welcome .looks'))", 'appearance revisit');
  assert.equal(await evaluate("document.querySelector('.welcome input[value=matcha-light]').checked"), true);
  await evaluate("document.querySelector('.welcome footer .primary').click()");
  await until("Boolean(document.querySelector('.welcome .summary'))", 'summary');
  const summary = await evaluate("document.querySelector('.welcome .summary').textContent");
  assert.ok(summary.includes(gameRoot));
  assert.match(summary, /薄荷浅色[\s\S]*Steam 账号[\s\S]*Mod 方案/);
  if (capture) await capture('summary');
  await evaluate("document.querySelector('.welcome .window-controls button').focus();document.activeElement.dispatchEvent(new KeyboardEvent('keydown',{key:'Tab',shiftKey:true,bubbles:true}));");
  assert.equal(await evaluate("document.activeElement===document.querySelector('.welcome footer .primary')"), true);
  await evaluate("document.querySelector('.welcome footer .primary').click()");
  await until("!document.querySelector('.welcome')", 'completion');
  assert.equal(await evaluate("localStorage.getItem('flare.welcome')"), '1');
  await evaluate("import('/src/lib/stores/welcome.svelte.ts').then(m=>m.showWelcome())");
  await until("Boolean(document.querySelector('.welcome h1'))", 'reopen');
  assert.equal(await evaluate("document.querySelector('.welcome footer .primary').textContent.trim()"), '开始设置');
  await evaluate("document.querySelector('.welcome .skip').click()");
  await until("!document.querySelector('.welcome')", 'skip');

  await evaluate(`(async()=>{
    const {updateErrorMessage}=await import('/src/lib/api/launcher.ts');
    const {app}=await import('/src/lib/stores/app.svelte.ts');
    window.__welcomeUpdateError=updateErrorMessage(new Error('request failed: https://example.invalid/private-download.exe?token=test [update_http]'));
    app.toast(window.__welcomeUpdateError);
    window.__welcomeRateLimitError=updateErrorMessage(new Error('GitHub检查更新失败(HTTP403)，请稍后再试。 [update_http]'));
    app.toast(window.__welcomeRateLimitError);
  })()`);
  assert.equal(await evaluate("window.__welcomeUpdateError"), 'GitHub检查更新失败，请稍后再试。');
  assert.equal(await evaluate("window.__welcomeRateLimitError"), 'GitHub检查更新失败(HTTP403)，请稍后再试。');
  assert.equal(await evaluate("import('/src/lib/stores/app.svelte.ts').then(m=>m.app.toasts.at(-1).text.includes('https://'))"), false);
}

export async function verifyL4nToggle(evaluate) {
  const until = async (expression, label) => {
    for (let n = 0; n < 150; n++) {
      if (await evaluate(expression)) return;
      await new Promise(resolve => setTimeout(resolve, 100));
    }
    throw Error(label + ' did not become ready');
  };
  const toggle = '.env button[role="switch"][aria-label="L4N 平台启动时加载"]';
  await until(`import('/src/lib/stores/app.svelte.ts').then(({app})=>{if(app.ready)app.route='plugins';return Boolean(document.querySelector(${JSON.stringify(toggle)}));})`, 'L4N toggle');
  const checked = `document.querySelector(${JSON.stringify(toggle)}).getAttribute('aria-checked')`;
  assert.equal(await evaluate(checked), 'true');
  assert.match(await evaluate("document.querySelector('.loads .lg.next').textContent"), /下次启动加载\s*1/);
  for (const enabled of [false, true]) {
    await evaluate(`document.querySelector(${JSON.stringify(toggle)}).click()`);
    await until(`${checked}==='${enabled}'&&import('/src/lib/stores/app.svelte.ts').then(m=>!m.app.busy)`, 'saved L4N state');
    assert.equal(await evaluate("import('/src/lib/stores/app.svelte.ts').then(m=>m.app.l4nPlugins.hostEnabled)"), enabled);
    assert.equal(await evaluate("Boolean(document.querySelector('.loads .lg.next'))"), enabled);
    const title = await evaluate("Array.from(document.querySelectorAll('.loads button.host')).find(b=>b.querySelector('.name')?.textContent==='L4N 整包').title");
    assert.ok(title.startsWith(enabled ? '下次启动加载' : '随 L4N 跳过'));
  }
  await evaluate("import('/src/lib/stores/app.svelte.ts').then(m=>m.app.setLaunchMode('clean'))");
  await until(`document.querySelector(${JSON.stringify(toggle)})?.disabled&&import('/src/lib/stores/app.svelte.ts').then(m=>!m.app.busy)`, 'Steam original mode');
  assert.equal(await evaluate(checked), 'false');
  assert.equal(await evaluate("Boolean(document.querySelector('.loads .lg.next'))"), false);
  assert.equal(await evaluate("import('/src/lib/stores/app.svelte.ts').then(m=>m.app.nativeLibraries.l4n.launchEnabled)"), true);
  assert.equal(await evaluate("import('/src/lib/stores/app.svelte.ts').then(m=>m.app.launchConfig.label)"), 'Steam 平台');
  await evaluate("import('/src/lib/stores/app.svelte.ts').then(m=>m.app.route='home')");
  await until("Boolean(document.querySelector('.home .launch small'))", 'home subtitle');
  assert.equal(await evaluate("document.querySelector('.home .launch small').textContent"), '默认方案');
  await evaluate(`(async()=>{
    const {api}=await import('/src/lib/api/index.ts');
    const {app}=await import('/src/lib/stores/app.svelte.ts');
    await api.saveProfile({id:'display-profile',name:'自定义方案',modIds:[],pluginIds:[],modsInitialized:true});
    await app.refresh();await app.setActiveProfile('display-profile',true);
  })()`);
  assert.equal(await evaluate("document.querySelector('.home .launch small').textContent"), '自定义方案');
  await evaluate("import('/src/lib/stores/app.svelte.ts').then(m=>m.app.setLaunchMode('modded'))");
  await until(`import('/src/lib/stores/app.svelte.ts').then(({app})=>{if(app.ready)app.route='plugins';return Boolean(document.querySelector(${JSON.stringify(toggle)}));})`, 'return to L4N mode');
  assert.equal(await evaluate(checked), 'true');
  assert.equal(await evaluate(`document.querySelector(${JSON.stringify(toggle)}).disabled`), false);
  assert.match(await evaluate("document.querySelector('.loads .lg.next').textContent"), /下次启动加载\s*1/);
}
