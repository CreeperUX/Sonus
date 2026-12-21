// 在临时浏览器的网络边界模拟另一个源上的 403；只有模拟流量走拦截，回源由真正的演示服务器回答。
import { strict as assert } from 'node:assert';

export function mirrorCheck(call, base) {
  const mirror = base.replace('127.0.0.1', 'localhost');
  const counts = { stream: [0,0,0], getCoverArt: [0,0,0] };
  const patterns = [`${base}/rest/stream.view?*`, `${base}/rest/getCoverArt.view?*`, `${mirror}/__test/expired/*`].map(urlPattern => ({urlPattern}));
  async function intercept({ requestId, request }) {
    const url = new URL(request.url);
    const resource = url.pathname.split('/').at(-1).replace(/\.view$/, '');
    const stats = counts[resource];
    if (url.origin === mirror) {
      assert.equal(url.search, ''); assert.ok(!request.headers.Authorization && !request.headers.Cookie);
      stats[1]++;
      return call('Fetch.fulfillRequest', { requestId, responseCode: 403, responseHeaders: [{name: 'Access-Control-Allow-Origin', value: '*'}] });
    }
    const flag = url.searchParams.get('sonusMirror');
    if (flag === '1') {
      stats[0]++;
      return call('Fetch.fulfillRequest', { requestId, responseCode: 302, responseHeaders: [
        {name:'Location',value:`${mirror}/__test/expired/${resource}`}, {name:'Cache-Control',value:'no-store'}, {name:'Referrer-Policy',value:'no-referrer'}
      ] });
    }
    assert.equal(flag,'0'); assert.ok(url.searchParams.has('t') || url.searchParams.has('apiKey'));
    stats[2]++;
    return call('Fetch.continueRequest',{requestId});
  }
  return { start:()=>call('Fetch.enable',{patterns}), intercept, verify() {
    for (const [kind,[opted,expired,direct]] of Object.entries(counts)) {
      assert.ok(opted && expired && direct, `${kind} 缺少镜像跳转或原站重试：${opted}/${expired}/${direct}`);
    }
    console.log('浏览器实际收到跨源 403 并改用原站：',counts);
  } };
}
