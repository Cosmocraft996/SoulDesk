import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { closeSync, existsSync, mkdirSync, openSync, readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createConnection } from 'node:net';
import { join, resolve } from 'node:path';
import { stopOwnedChild } from './child-cleanup.mjs';

const [hostPath, packagesPath, ...options] = process.argv.slice(2);
const interruptRecoveredHandshake = options.includes('--interrupt-recovered-handshake');
const recoveredRestDelayMs = options.includes('--delay-recovered-rest') ? 2500 : 0;
const chartPriority = options.includes('--chart-priority');
const detailCacheExpiry = options.includes('--detail-cache-expiry');
const startupDelayOption = options.find(option => option.startsWith('--delay-startup-stream='));
const startupStreamDelayMs = startupDelayOption
  ? Number(startupDelayOption.split('=')[1])
  : options.includes('--delay-startup-stream') ? 2500 : 0;
const streamOnlyStartup = options.includes('--stream-only-startup');
const restartCatalog = options.includes('--restart-startup-catalog');
if (!hostPath || !packagesPath || ![hostPath, packagesPath].every(path => existsSync(resolve(path))) ||
  options.some(option => option !== startupDelayOption && !['--isolated-display-profile', '--separate-panel-browser', '--full-view-rows', '--poll-quotes', '--serial-handshake', '--stream-only-recovery', '--stream-only-startup', '--delay-startup-stream', '--restart-startup-catalog', '--long-backoff', '--interrupt-recovered-handshake', '--delay-recovered-rest', '--chart-priority', '--detail-cache-expiry'].includes(option)) ||
  (startupDelayOption && (!Number.isInteger(startupStreamDelayMs) || startupStreamDelayMs < 100 || startupStreamDelayMs > 10000)) ||
  ((startupStreamDelayMs || restartCatalog) && (detailCacheExpiry || interruptRecoveredHandshake || recoveredRestDelayMs)) ||
  (chartPriority && options.length > 1) ||
  ((interruptRecoveredHandshake || recoveredRestDelayMs) && !options.includes('--long-backoff'))) {
  throw new Error('用法：node scripts/verify-market-recovery.mjs <宿主 EXE> <行情 ZIP 目录> [--chart-priority，或 --long-backoff 等断线选项]');
}

// 只转发该隔离验收所用的公开端点。产品继续验证币安的 TLS 证书。
const destinations = new Set(['fapi.binance.com', 'fstream.binance.com', 'data-api.binance.vision', 'data-stream.binance.vision']);
const tunnels = new Map();
let online = true;
let rejectedWhileOffline = 0;
let rejectedFuturesStreams = 0;
let lastRejectedFuturesStream = null;
let closeNextRecoveredStream = false;
let interruptedRecoveredHandshakes = 0;
let delayRestAfterOutage = false;
let delayedRecoveredRestTunnels = 0;
let startup = true;
let delayedStartupStreams = 0;
let activeStartupDelayMs = 0;
const proxy = createServer((request, response) => {
  if (request.method !== 'GET' || !['/control/down', '/control/up', '/control/state'].includes(request.url)) {
    response.writeHead(404).end();
    return;
  }
  let closedStreamingTunnels = 0;
  if (request.url === '/control/up') {
    closeNextRecoveredStream ||= !online && interruptRecoveredHandshake;
    delayRestAfterOutage ||= !online && recoveredRestDelayMs > 0;
    online = true;
  }
  if (request.url === '/control/down') {
    startup = false;
    online = false;
    rejectedFuturesStreams = 0;
    lastRejectedFuturesStream = null;
    for (const [socket, { target, upstream }] of tunnels) {
      if (target === 'fstream.binance.com' && !upstream.connecting) closedStreamingTunnels++;
      socket.destroy();
      upstream.destroy();
    }
  }
  response.writeHead(200, { 'Content-Type': 'application/json' });
  response.end(JSON.stringify({
    online, closedStreamingTunnels, rejectedWhileOffline, rejectedFuturesStreams, interruptedRecoveredHandshakes,
    recoveredRestDelayMs: delayRestAfterOutage ? recoveredRestDelayMs : 0,
    lastRejectedFuturesStreamAgeMs: lastRejectedFuturesStream === null ? null : Date.now() - lastRejectedFuturesStream,
  }));
});

proxy.on('connect', (request, socket, initial) => {
  const target = request.url?.endsWith(':443') ? request.url.slice(0, -4) : undefined;
  socket.on('error', () => socket.destroy());
  if (!target || !destinations.has(target)) {
    socket.end('HTTP/1.1 403 Forbidden\r\nConnection: close\r\n\r\n');
    return;
  }
  if (!online) {
    rejectedWhileOffline++;
    if (target === 'fstream.binance.com') {
      rejectedFuturesStreams++;
      lastRejectedFuturesStream = Date.now();
    }
    socket.end('HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\n\r\n');
    return;
  }
  if (closeNextRecoveredStream && target === 'fstream.binance.com') {
    closeNextRecoveredStream = false;
    interruptedRecoveredHandshakes++;
    // 复网后的首个行情隧道在 TLS 握手前关闭，后续连接继续转发至真实币安。
    socket.end('HTTP/1.1 200 Connection Established\r\n\r\n');
    return;
  }
  const upstream = createConnection({ host: target, port: 443 });
  let startForwardingTimer;
  tunnels.set(socket, { target, upstream });
  socket.once('close', () => {
    clearTimeout(startForwardingTimer);
    tunnels.delete(socket);
    upstream.destroy();
  });
  upstream.once('error', () => socket.destroy());
  upstream.once('close', () => {
    if (!socket.destroyed) socket.end();
  });
  const startForwarding = () => {
    socket.write('HTTP/1.1 200 Connection Established\r\n\r\n');
    if (initial.length) upstream.write(initial);
    socket.pipe(upstream).pipe(socket);
  };
  upstream.once('connect', () => {
    if (startup && activeStartupDelayMs && target === 'fstream.binance.com') {
      delayedStartupStreams++;
      startForwardingTimer = setTimeout(startForwarding, activeStartupDelayMs);
    } else if (delayRestAfterOutage && target === 'fapi.binance.com') {
      delayedRecoveredRestTunnels++;
      startForwardingTimer = setTimeout(startForwarding, recoveredRestDelayMs);
    } else {
      startForwarding();
    }
  });
});

proxy.listen(0, '127.0.0.1');
await once(proxy, 'listening');
mkdirSync('artifacts', { recursive: true });
async function run(startupDelayMs, catalogDirectory) {
  activeStartupDelayMs = startupDelayMs;
  const report = resolve('artifacts', `desktop-integration-market-recovery-${randomUUID()}.json`);
  const title = startupDelayMs ? '慢握手冷开' : catalogDirectory ? '近期目录冷开'
    : restartCatalog ? '预存启动目录' : chartPriority ? '详情优先对照' : '断线验收';
  console.log(`真实币安${title} ${report}`);
  const output = openSync(`${report}.log`, 'wx');
  const env = { ...process.env, SOULDESK_INTEGRATION_PACKAGES: resolve(packagesPath) };
  if (restartCatalog) {
    if (catalogDirectory) env.SOULDESK_INTEGRATION_MARKET_CATALOG = catalogDirectory;
    else delete env.SOULDESK_INTEGRATION_MARKET_CATALOG;
  }
  const child = spawn(resolve(hostPath), [
    '--desktop-integration-widgetjs', report, '--widgetjs-check-package=market',
    '--market-panel-residency=native', '--market-native-entry',
    `--market-recovery-proxy=${proxy.address().port}`,
    ...(chartPriority ? ['--market-chart-priority-check'] : []),
    ...(detailCacheExpiry ? ['--market-detail-cache-expiry'] : []),
    ...(startupDelayMs || restartCatalog ? ['--market-startup-price-check'] : []),
    ...(restartCatalog ? ['--market-startup-catalog=use'] : []),
    ...(options.includes('--isolated-display-profile') ? ['--market-isolated-display-profile'] : []),
    ...(options.includes('--separate-panel-browser') ? ['--market-separate-panel-browser'] : []),
    ...(options.includes('--full-view-rows') ? ['--market-full-view-rows'] : []),
    ...(options.includes('--poll-quotes') ? ['--market-poll-quotes'] : []),
    ...(options.includes('--serial-handshake') ? ['--market-serial-handshake'] : []),
    ...(options.includes('--stream-only-recovery') ? ['--market-stream-only-recovery'] : []),
    ...(streamOnlyStartup ? ['--market-stream-only-startup'] : []),
    ...(options.includes('--long-backoff') ? ['--market-recovery-long-backoff'] : []),
  ], { env, windowsHide: true, stdio: ['ignore', output, output] });
  closeSync(output);
  let timeout;
  try {
    const [exitCode] = await Promise.race([
      once(child, 'exit'),
      new Promise((_, reject) => {
        timeout = setTimeout(() => reject(new Error(`隔离验收超过 180 秒（${report}）`)), 180_000);
      }),
    ]);
    if (!existsSync(report)) {
      throw new Error(`隔离程序退出 ${exitCode}，未生成报告。运行日志 ${report}.log`);
    }
    const data = JSON.parse(readFileSync(report, 'utf8'));
    if (exitCode || data.status !== 'passed') throw new Error(`${data.error ?? exitCode}（${report}）`);
    if (chartPriority && data.chartPriority?.length !== 4) {
      throw new Error(`缺少四轮详情优先对照（${report}）`);
    }
    if (detailCacheExpiry && data.detailCacheExpiry?.idleRows !== 64) {
      throw new Error(`缺少详情缓存回收结果（${report}）`);
    }
    if (interruptRecoveredHandshake && interruptedRecoveredHandshakes !== 1) {
      throw new Error(`复网握手中断次数有误（${report}）`);
    }
    if (recoveredRestDelayMs && delayedRecoveredRestTunnels === 0) {
      throw new Error(`未覆盖复网后新建的慢 REST 隧道（${report}）`);
    }
    let startupTrace;
    if (startupDelayMs || catalogDirectory) {
      const phases = new Set(['quote-startup-catalog-ready', 'quote-directory-ready', 'quote-bootstrap-ready',
        'websocket-handshake-ready', 'display-startup-prices', 'first-stream-price']);
      startupTrace = [];
      for (const line of readFileSync(join(report.slice(0, -5), 'logs', 'current.jsonl'), 'utf8').split('\n')) {
        if (!line) continue;
        const { category, message, time } = JSON.parse(line);
        if (category !== 'market' || !message.startsWith('{')) continue;
        const phase = JSON.parse(message);
        if (phase.market === 'usd_m' && phase.consumer === 'display' && phase.generation <= 1 && phases.has(phase.event)) {
          startupTrace.push({ time, ...phase });
        }
      }
      const snapshot = startupTrace.find(item => item.event === 'display-startup-prices');
      const socket = startupTrace.find(item => item.event === 'websocket-handshake-ready');
      if (startupDelayMs && (!delayedStartupStreams || !socket
        || (streamOnlyStartup ? snapshot : !snapshot || snapshot.time >= socket.time))) {
        throw new Error(`冷开慢握手未覆盖预期报价交接（${report}）`);
      }
    }
    console.log(JSON.stringify({ report, outageMs: data.outageMs, interruptedRecoveredHandshakes,
      recoveredRestDelayMs, delayedRecoveredRestTunnels, recovery: data.recovery, chartPriority: data.chartPriority,
      detailCacheExpiry: data.detailCacheExpiry, startupTrace }));
    return report.slice(0, -5);
  } finally {
    clearTimeout(timeout);
    try {
      await stopOwnedChild(child);
    } finally {
      for (const [socket, { upstream }] of tunnels) {
        socket.destroy();
        upstream.destroy();
      }
    }
  }
}

try {
  const catalogDirectory = restartCatalog ? await run(0) : undefined;
  await run(startupStreamDelayMs, catalogDirectory);
} finally {
  proxy.close();
}
