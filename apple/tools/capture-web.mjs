// 使用独立、随用随删的浏览器配置，通过管道驱动本地 Web 基线。只访问回环演示服务。
import { spawn } from 'node:child_process';
import { mkdtemp, mkdir, writeFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { once } from 'node:events';
import { mirrorCheck } from './mirror-check.mjs';
const [exe, port, out, nativeApp] = process.argv.slice(2);
if (!exe || !/^\d{1,5}$/.test(port) || !out) throw Error('需要 Chromium 路径、演示服务端口和输出目录');
const base = `http://127.0.0.1:${port}`, profile = await mkdtemp(join(tmpdir(), 'sonus-web-check-'));
const child = spawn(exe, ['--headless=new','--mute-audio','--autoplay-policy=no-user-gesture-required','--remote-debugging-pipe',`--user-data-dir=${profile}`,'--no-first-run','--disable-sync','--disable-background-networking','--no-default-browser-check','about:blank'], {stdio:['ignore','ignore','ignore','pipe','pipe']});
const closed = once(child, 'exit');
const mirror = process.argv.includes('--mirror-failure') ? mirrorCheck(call, base) : null;
const waiting = new Map(); let seq = 0, buf = '', sessionId;
child.stdio[4].setEncoding('utf8'); child.stdio[4].on('data', chunk => {
  buf += chunk; let p;
  while ((p=buf.indexOf('\0'))>=0) {
    const m=JSON.parse(buf.slice(0,p)); buf=buf.slice(p+1); const cb=waiting.get(m.id);
    if (cb) { waiting.delete(m.id); cb(m); }
    if (mirror && m.method === 'Fetch.requestPaused') mirror.intercept(m.params).catch(error=>{ child.kill(); throw error; });
  }
});
function call(method, params={}, attach=true) { return new Promise((ok,fail)=>{
  const id=++seq, timer=setTimeout(()=>{waiting.delete(id);fail(Error(`浏览器响应超时：${method}`));},10000);
  waiting.set(id,m=>{clearTimeout(timer);if(m.error)fail(Error(m.error.message));else ok(m.result);});
  child.stdio[3].write(JSON.stringify({id,method,params,sessionId:attach?sessionId:undefined})+'\0');
}); }
async function evaluate(expression) { const result = await call('Runtime.evaluate',{expression,returnByValue:true});return result.result?.value; }
const pause = ms => new Promise(ok=>setTimeout(ok,ms));
async function until(expression) { for(let i=0;i<100;i++){ if(await evaluate(expression)) return; await pause(100); } throw Error(`未达到页面状态：${expression}`); }
try {
  await mkdir(out,{recursive:true}); const {targetId} = await call('Target.createTarget',{url:'about:blank'},false);
  ({sessionId}=await call('Target.attachToTarget',{targetId,flatten:true},false));
  if (mirror) await mirror.start();
  await call('Page.navigate',{url:`${base}/?demo=${encodeURIComponent(base)}`});
  await until(`!!document.querySelector('.cm-login-actions button:last-child')`);
  await evaluate(`document.querySelector('.cm-login-actions button:last-child').click()`);
  await until(`!!document.querySelector('.cm-top') && !!document.querySelector('.cm-greeting')`);
  for(const [w,h,mode] of [[1440,860,'wide'],[820,700,'narrow']]) {
    await call('Emulation.setDeviceMetricsOverride',{width:w,height:h,deviceScaleFactor:1,mobile:false});
    await pause(700);
    const shot=await call('Page.captureScreenshot',{format:'png',captureBeyondViewport:false});
    await writeFile(join(out,`web-${mode}.png`),Buffer.from(shot.data,'base64'),{flag:'wx'});
  }
  if (nativeApp) {
    await evaluate(`location.hash='/album/al0'`); await until(`!!document.querySelector('.cm-actions button')`);
    await evaluate(`document.querySelector('.cm-actions button').click()`);
    const audio = async () => {
      const {result:p} = await call('Runtime.evaluate',{expression:'HTMLAudioElement.prototype',objectGroup:'audio-check'});
      const {objects} = await call('Runtime.queryObjects',{prototypeObjectId:p.objectId,objectGroup:'audio-check'});
      const result = await call('Runtime.callFunctionOn',{objectId:objects.objectId,functionDeclaration:'function(){return this.map(a=>[a.paused,a.currentTime])}',returnByValue:true});
      await call('Runtime.releaseObjectGroup',{objectGroup:'audio-check'}); return result.result.value;
    };
    let playing = false;
    for (let i=0;i<50&&!playing;i++) {await pause(150);playing=(await audio()).some(([paused,p])=>!paused && p>0.25);}
    if (!playing) throw Error('Web 未开始实际播放');
    if (mirror) {
      await until(`Array.from(document.images).some(img=>img.naturalWidth>0 && img.src.includes('sonusMirror=0'))`);
      mirror.verify();
    }
    const native = spawn(nativeApp,['--visual-check','--check-web-handoff','--sonus-page','album:al0','-SonusTheme','dark'],{stdio:'inherit',env:{...process.env,SONUS_DEMO_PORT:port,SONUS_CAPTURE_PNG:join(out,'mac-remote.png')}});
    const done = once(native,'exit'); let transferred = false;
    try {
      for(let i=0;i<180&&!transferred;i++) {
        await pause(120);const {devices,session}=await (await fetch(`${base}/__test/connect2?u=demo`)).json();
        if(devices.some(d=>d.name==='界面验收'&&d.id===session.activeDevice) && session.playing && session.positionMs>=15000) {
          const states=await audio();transferred=states.length>0&&states.every(([paused])=>paused);
        }
        if(native.exitCode!==null) break;
      }
      if(!transferred) throw Error('未看到 Mac 在原进度接手并让 Web 释放音频');
      const [code]=await done;if(code!==0) throw Error('Mac 播放进度未通过');
      console.log('通过：Web 实际播放 → Mac 遥控跳到 16 秒 → Mac 接手，Web 的音频元素已暂停。');
    } finally { if(native.exitCode===null) native.kill(); }
  }
} finally {child.kill();await closed;await rm(profile,{recursive:true,force:true});}
