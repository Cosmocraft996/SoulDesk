import { spawn } from 'node:child_process';
import { createHash, randomBytes, randomUUID } from 'node:crypto';
import { readFileSync, mkdirSync, openSync, closeSync } from 'node:fs';
import { createServer } from 'node:http';
import { join, resolve } from 'node:path';
import { once } from 'node:events';
import { setTimeout as delay } from 'node:timers/promises';
import { gzipSync } from 'node:zlib';
import { stopOwnedChild } from './child-cleanup.mjs';

const [exePath, beforeDirectory, afterDirectory, roundCount = '3', scenario] = process.argv.slice(2);
if (!exePath || !beforeDirectory || !afterDirectory || !/^[1-5]$/.test(roundCount) ||
  (scenario !== undefined && !['--pending-close', '--parallel-handshake', '--catalog-bandwidth', '--chart-priority'].includes(scenario))) {
  throw new Error('用法：node scripts/verify-market-view.mjs <宿主 EXE> <旧 ZIP 目录> <新 ZIP 目录> [轮数 1–5] [--pending-close|--parallel-handshake|--catalog-bandwidth|--chart-priority]');
}
const pendingClose = scenario === '--pending-close';
const compareHandshake = scenario === '--parallel-handshake';
const catalogBandwidth = scenario === '--catalog-bandwidth';
const chartPriority = scenario === '--chart-priority';
const bootstrapDelay = compareHandshake ? 1_450 : 100;
const handshakeDelay = 1_050;
const symbols = ['BTCUSDT', 'ETHUSDT', 'SOLUSDT', 'BNBUSDT'];
const candleStep = 300_000;

function frame(opcode, content) {
  const data = Buffer.from(content);
  const size = data.length < 126 ? 2 : 4;
  const header = Buffer.alloc(size);
  header[0] = 0x80 | opcode;
  if (size === 2) header[1] = data.length;
  else {
    header[1] = 126;
    header.writeUInt16BE(data.length, 2);
  }
  return Buffer.concat([header, data]);
}

function readFrames(socket, onFrame) {
  let buffer = Buffer.alloc(0);
  socket.on('data', chunk => {
    buffer = Buffer.concat([buffer, chunk]);
    while (buffer.length >= 6) {
      const extended = (buffer[1] & 127) === 126;
      const headerSize = extended ? 4 : 2;
      if (buffer.length < headerSize + 4) return;
      const length = extended ? buffer.readUInt16BE(2) : buffer[1] & 127;
      const position = headerSize + 4;
      if (buffer.length < position + length) return;
      const opcode = buffer[0] & 15;
      const mask = buffer.subarray(headerSize, position);
      const data = Buffer.from(buffer.subarray(position, position + length));
      for (let index = 0; index < data.length; index++) data[index] ^= mask[index % 4];
      buffer = buffer.subarray(position + length);
      onFrame(opcode, data);
    }
  });
}

async function fixture() {
  let available = true, recovered = false, ordinal = 0;
  const started = Date.now();
  const rollover = Math.floor(started / candleStep) * candleStep - candleStep;
  let restoredAt;
  const sockets = new Map();
  const pendingSockets = new Set();
  const httpSockets = new WeakMap();
  const restConnections = {requests:0, sockets:0, historyOnBootstrapSocket:0};
  const instruments = {symbols:symbols.map(symbol => ({
    symbol, baseAsset:symbol.slice(0,-4), quoteAsset:'USDT', contractType:'PERPETUAL',
    status:'TRADING', isSpotTradingAllowed:true, filters:[{filterType:'PRICE_FILTER',tickSize:'0.01'}],
  }))};
  const plainDirectory = catalogBandwidth && Buffer.from(JSON.stringify({
    ...instruments, fixturePadding:randomBytes(60_000).toString('base64')+'0'.repeat(1_120_000),
  }));
  const gzipDirectory = catalogBandwidth && gzipSync(plainDirectory);
  const catalogTransfers = [];
  const sourceNow = pendingClose
    ? () => recovered ? rollover + 700 + (Date.now() - restoredAt) : rollover - 3 * candleStep + (Date.now() - started)
    : () => Date.now() - (recovered ? 0 : 3 * candleStep);
  const server = createServer((request, response) => {
    const url = new URL(request.url, 'http://127.0.0.1');
    const reply = (data, status = 200) => {
      if (response.destroyed) return;
      response.writeHead(status, {'Content-Type': 'application/json'});
      response.end(JSON.stringify(data));
    };
    if (url.pathname === '/control/down') {
      available = false;
      for (const socket of sockets.keys()) socket.end(frame(8, Buffer.from([3, 232])));
      for (const socket of pendingSockets) socket.destroy();
      reply({available});
      return;
    }
    if (url.pathname === '/control/up') {
      available = true;
      recovered = true;
      restoredAt = Date.now();
      reply({missing: pendingClose ? rollover - candleStep : Math.floor(sourceNow() / candleStep) * candleStep - 2 * candleStep});
      return;
    }
    if (url.pathname === '/time' || url.pathname === '/exchangeInfo' || /klines$/i.test(url.pathname)) {
      restConnections.requests++;
      const previous = httpSockets.get(request.socket);
      if (!previous) restConnections.sockets++;
      const bootstrap = url.pathname === '/time' || url.pathname === '/exchangeInfo';
      if (!bootstrap && previous?.bootstrap) restConnections.historyOnBootstrapSocket++;
      httpSockets.set(request.socket, {bootstrap: bootstrap || previous?.bootstrap});
    }
    if (!available) { reply({}, 503); return; }
    if (url.pathname === '/time') {
      setTimeout(() => reply({serverTime:sourceNow()}), bootstrapDelay);
    } else if (url.pathname === '/exchangeInfo') {
      if (!catalogBandwidth) {
        setTimeout(() => reply(instruments), bootstrapDelay);
        return;
      }
      const compressed = request.headers['accept-encoding']?.split(',').some(item => item.trim() === 'gzip');
      const body = compressed ? gzipDirectory : plainDirectory;
      catalogTransfers.push({compressed:!!compressed, bytes:body.length});
      response.writeHead(200, {'Content-Type':'application/json', 'Content-Length':body.length,
        ...(compressed ? {'Content-Encoding':'gzip'} : {})});
      // 每 100 毫秒最多发送 64 KiB，两种正文都用相同的传输节奏。
      const send = offset => {
        if (response.destroyed) return;
        const end=Math.min(offset+64*1024,body.length);
        if (end===body.length) response.end(body.subarray(offset,end));
        else {
          response.write(body.subarray(offset,end));
          setTimeout(()=>send(end),100);
        }
      };
      setTimeout(()=>send(0),100);
    } else if (/klines$/i.test(url.pathname)) {
      const step = url.searchParams.get('interval') === '5m' ? candleStep : 3_600_000;
      const limit = Number(url.searchParams.get('limit'));
      const to = Math.min(Number(url.searchParams.get('endTime') ?? sourceNow()), sourceNow());
      // 临近换期时，REST 可能暂时只返回刚结束的蜡烛。推送仍从后继周期开始。
      const last = pendingClose && recovered && step === candleStep && sourceNow() < rollover + 4_500
        ? Math.min(Math.floor(to / step) * step, rollover - step)
        : Math.floor(to / step) * step;
      const first = Math.max(last - (limit - 1) * step, Number(url.searchParams.get('startTime') ?? 0));
      const rows = [];
      for (let time = first; time <= last; time += step) {
        rows.push([time, '99', '102', '98', recovered ? '101' : '99', '20', time + step - 1]);
      }
      const delay = url.searchParams.get('symbol') === symbols[0] ? 850 : 280;
      setTimeout(() => available ? reply(rows) : reply({}, 503), delay);
    } else if (url.pathname.endsWith('openInterestHist')) {
      reply([]);
    } else {
      reply({}, 404);
    }
  });
  server.on('upgrade', async (request, socket) => {
    socket.on('error', () => socket.destroy());
    if (compareHandshake) {
      pendingSockets.add(socket);
      await delay(handshakeDelay);
      pendingSockets.delete(socket);
      if (socket.destroyed) return;
    }
    if (!available) { socket.end('HTTP/1.1 503 Service Unavailable\r\n\r\n'); return; }
    const key = request.headers['sec-websocket-key'];
    const hash = createHash('sha1').update(key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
    socket.write(`HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ${hash}\r\n\r\n`);
    const streams = new Set(new URL(request.url,'http://127.0.0.1').searchParams.get('streams')?.split('/') ?? []);
    sockets.set(socket, streams);
    socket.once('close', () => sockets.delete(socket));
    readFrames(socket, (opcode, data) => {
      if (opcode === 8) socket.end(frame(8, data));
      if (opcode === 9) socket.write(frame(10, data));
      if (opcode !== 1) return;
      const {method,params,id} = JSON.parse(data);
      if (method === 'SUBSCRIBE') for (const stream of params) streams.add(stream);
      if (method === 'UNSUBSCRIBE') for (const stream of params) streams.delete(stream);
      socket.write(frame(1, JSON.stringify({id,result:null})));
    });
  });
  const update = setInterval(() => {
    for (const [socket, streams] of sockets) {
      if (socket.destroyed || !socket.writable || !available) continue;
      for (const stream of streams) {
        const [name, event] = stream.split('@');
        const s = name.toUpperCase(), E = sourceNow(), price = recovered ? '101' : '99';
        let data;
        if (event === 'aggTrade') data={e:'aggTrade',s,E,T:E,p:price,a:++ordinal,st:1};
        if (event === 'markPrice') data={e:'markPriceUpdate',s,E,p:price,st:1};
        if (event === 'ticker') data={e:'24hrTicker',s,E,c:price,P:'1.25',st:1};
        if (event?.startsWith('kline_')) {
          const i=event.slice(6), step=i==='5m'?candleStep:3_600_000, t=Math.floor(E/step)*step;
          data={e:'kline',s,E,k:{s,i,t,T:t+step-1,o:'99',h:'102',l:'98',c:price,v:'20',x:false}};
        }
        if (data) socket.write(frame(1, JSON.stringify({stream,data})));
      }
    }
  }, 100);
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  return {
    port:server.address().port,
    restConnections,
    catalogTransfers,
    close() {
      clearInterval(update);
      for (const socket of sockets.keys()) socket.destroy();
      for (const socket of pendingSockets) socket.destroy();
      server.closeAllConnections();
      server.close();
    },
  };
}

async function run(name, directory) {
  const feed = await fixture();
  const report = resolve('artifacts', `desktop-integration-market-view-${name}-${randomUUID()}.json`);
  const log = openSync(`${report}.log`, 'wx');
  const child = spawn(resolve(exePath), [
    '--desktop-integration-widgetjs', report, '--widgetjs-check-package=market', `--market-view-fixture=${feed.port}`,
    ...(compareHandshake && name === 'before' ? ['--market-serial-handshake'] : []),
    ...(chartPriority ? ['--market-panel-residency=native', '--market-native-entry'] : []),
  ], {
    env:{...process.env,SOULDESK_INTEGRATION_PACKAGES:resolve(directory)},
    stdio:['ignore',log,log], windowsHide:true,
  });
  closeSync(log);
  let timeout;
  try {
    const [code] = await Promise.race([
      once(child, 'exit'),
      new Promise((_, reject) => { timeout=setTimeout(() => reject(new Error(`隔离进程超时：${report}`)), 70_000); }),
    ]);
    const sample = JSON.parse(readFileSync(report, 'utf8'));
    if (code !== 0 || sample.status !== 'passed') throw new Error(`${sample.error ?? code}（${report}）`);
    if (chartPriority && sample.chartPriority?.length !== 4) throw new Error(`缺少四轮详情优先对照（${report}）`);
    if (name === 'after' && sample.recovery.repairedMs === null) throw new Error(`宿主未补齐断线历史：${report}`);
    let coldHandshake;
    if (compareHandshake || catalogBandwidth) {
      const logs = readFileSync(join(report.slice(0,-5), 'logs', 'current.jsonl'), 'utf8');
      const events = logs.split(/\r?\n/).filter(Boolean).map(line => JSON.parse(line))
        .filter(event => event.category === 'market').flatMap(({message,time}) => {
          try { return [{...JSON.parse(message),time}]; } catch { return []; }
        }).filter(event => event.market === 'usd_m');
      const start = events.find(event => event.event === 'websocket-handshake-start');
      const ready = events.find(event => event.event === 'quote-bootstrap-ready' && event.generation === start?.generation);
      const connected = events.find(event => event.event === 'websocket-connected' && event.generation === (start?.generation ?? -1) + 1);
      if (!start || !ready || !connected || (compareHandshake && (start.time < ready.time) !== (name === 'after'))) {
        throw new Error(`实际连接阶段与对照设置不符（${report}）`);
      }
      coldHandshake = {bootstrapMs:ready.bootstrapMs,startMs:start.bootstrapMs,handshakeMs:connected.handshakeMs,
        readyMs:connected.readyMs,initialStreams:start.initialStreams};
    }
    console.log(JSON.stringify({name,report,scenario:scenario ?? 'gap',coldHandshake,coldPanel:sample.coldPanel,warmPanel:sample.warmPanel,detail:sample.detail,recovery:sample.recovery,alertEventCount:sample.alertEventCount,restConnections:feed.restConnections,
      chartPriority:sample.chartPriority,
      catalogTransfers:catalogBandwidth ? feed.catalogTransfers : undefined}));
  } finally {
    clearTimeout(timeout);
    feed.close();
    await stopOwnedChild(child);
  }
}

mkdirSync('artifacts', {recursive:true});
for (let round=0; round<Number(roundCount); round++) {
  if (!chartPriority) await run('before', beforeDirectory);
  await run('after', afterDirectory);
}
