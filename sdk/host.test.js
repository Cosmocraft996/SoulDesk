import test from 'node:test';
import assert from 'node:assert/strict';
import { MessageChannel } from 'node:worker_threads';
import { connectHost } from './host.js';

test('用户文件对话框超过普通10秒仍等待选择，其他请求按时拒绝，取消会正常返回', async () => {
  const originals = Object.fromEntries(['window','parent','location','setTimeout','clearTimeout'].map(key => [key, globalThis[key]]));
  const timers = new Map(), channel = new MessageChannel(), requests = [];
  let next = 0, listener;
  globalThis.setTimeout = (fn, delay) => { timers.set(++next, { fn, delay }); return next; };
  globalThis.clearTimeout = id => timers.delete(id);
  globalThis.location = { search: '?hostOrigin=http%3A%2F%2Ftauri.localhost' };
  globalThis.parent = { postMessage: () => listener({ source: parent, origin: 'http://tauri.localhost', data: { type:'souldesk:init', protocol:1, session:'session', instanceId:'instance' }, ports:[channel.port1] }) };
  globalThis.window = { parent, addEventListener: (_type, value) => { listener = value; }, removeEventListener: () => {} };
  channel.port2.onmessage = ({data}) => requests.push(data);
  try {
    const host = await connectHost();
    let documentFinished = false;
    const selected = host.request('documents.open').finally(() => { documentFinished = true; });
    const ordinary = host.request('settings.get');
    const rejected = assert.rejects(ordinary, /宿主请求超时/);
    for (const [id, timer] of [...timers]) if (timer.delay <= 10000) { timers.delete(id); timer.fn(); }
    await rejected; await new Promise(resolve => setImmediate(resolve));
    assert.equal(documentFinished, false, '文件选择不能被普通请求超时误判失败');
    const request = requests.find(item => item.method === 'documents.open');
    channel.port2.postMessage({ protocol:1, session:'session', id:request.id, result:null });
    assert.equal(await selected, null);
  } finally {
    channel.port1.close(); channel.port2.close();
    for (const [key,value] of Object.entries(originals)) { if (value === undefined) delete globalThis[key]; else globalThis[key] = value; }
  }
});

test('连续投递失败清除普通和文件请求，迟到响应不会命中失败项', async ({ mock }) => {
  const originals = Object.fromEntries(['window', 'parent', 'location'].map(key => [key, globalThis[key]]));
  const timers = new Set();
  const failed = [];
  const delivered = [];
  const sendError = new DOMException('无法投递组件请求', 'DataCloneError');
  const port = {
    postMessage(message) {
      if (message.args?.rejectSend) {
        failed.push(message.id);
        throw sendError;
      }
      delivered.push(message);
    },
  };
  let nextTimer = 0;
  mock.method(globalThis, 'setTimeout', () => {
    timers.add(++nextTimer);
    return nextTimer;
  });
  mock.method(globalThis, 'clearTimeout', id => timers.delete(id));

  const origin = 'http://tauri.localhost';
  let receive;
  globalThis.location = { search: `?hostOrigin=${encodeURIComponent(origin)}` };
  globalThis.parent = {
    postMessage() {
      receive({
        source: parent, origin, ports: [port],
        data: { type: 'souldesk:init', protocol: 1, session: 'session', instanceId: 'instance' },
      });
    },
  };
  globalThis.window = {
    parent,
    addEventListener(_type, callback) { receive = callback; },
    removeEventListener() {},
  };

  try {
    const host = await connectHost();
    const ongoing = host.request('settings.get');
    const methods = ['settings.update', 'documents.open', 'documents.save'];
    await Promise.all(Array.from({ length: 1_000 }, (_, index) =>
      assert.rejects(host.request(methods[index % methods.length], { rejectSend: true }), error => error === sendError)));
    assert.equal(timers.size, 1, '只有正常请求保留超时定时器');

    let consumed = 0;
    for (const id of failed) {
      port.onmessage({ data: {
        protocol: 1, session: 'session', id,
        get result() { consumed++; return null; },
      } });
    }
    assert.equal(consumed, 0, '已失败的请求不得接收迟到响应');

    port.onmessage({ data: { protocol: 1, session: 'session', id: delivered[0].id, result: { saved: true } } });
    assert.deepEqual(await ongoing, { saved: true });
    assert.equal(timers.size, 0);
  } finally {
    for (const [key, value] of Object.entries(originals)) {
      if (value === undefined) delete globalThis[key];
      else globalThis[key] = value;
    }
  }
});
