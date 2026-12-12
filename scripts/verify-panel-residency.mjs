import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { closeSync, existsSync, mkdirSync, openSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { once } from 'node:events';
import { stopOwnedChild } from './child-cleanup.mjs';

const args = process.argv.slice(2);
const coldDetail = args.at(-1) === '--cold-detail';
if (coldDetail) args.pop();
const [hostPath, packagesPath, mode, savedCache, savedCatalog] = args;
if (coldDetail && mode !== 'hidden-panel-early') throw new Error('冷详情检查需要 hidden-panel-early');
const shared = mode === 'native-shared';
const settingsBrowser = mode === 'settings-shared' ? 'shared' : mode === 'settings-separate' ? 'separate' : undefined;
const cacheSweep = mode === 'cache-sweep' ? 'sweep' : mode === 'cache-retain' ? 'retain' : undefined;
const startupCatalog = mode === 'catalog-use' ? 'use' : mode === 'catalog-ignore' ? 'ignore' : undefined;
const nativePollFirstQuote = mode === 'native-poll';
const legacySlide = mode === 'native-legacy-slide';
const forceSlideClip = mode === 'native-force-slide-clip';
const geometryBaseline = mode === 'native-slide-geometry-baseline';
const memoryResidency = mode === 'native-low' || mode === 'native-retain';
const desktopRestore = mode === 'desktop-restore-batch' ? 'batch' : mode === 'desktop-restore-serial' ? 'serial' : undefined;
const hiddenPanel = mode === 'hidden-panel-early' ? 'early' : mode === 'hidden-panel-after' ? 'after' : undefined;
const nativeEntry = mode === 'native-entry' || nativePollFirstQuote || legacySlide || forceSlideClip || geometryBaseline || settingsBrowser !== undefined || cacheSweep !== undefined || startupCatalog !== undefined || memoryResidency || desktopRestore !== undefined || hiddenPanel !== undefined;
const nativeMode = mode === 'native' || shared || nativeEntry;
if (!hostPath || !packagesPath || (mode && !['destroy', 'retain'].includes(mode) && !nativeMode) || (savedCache && !nativeMode) || (savedCatalog && !startupCatalog)) {
  throw new Error('用法：node scripts/verify-panel-residency.mjs <宿主 EXE> <行情 ZIP 目录> [destroy|retain|native|native-shared|native-entry|native-retain|native-low|native-poll|native-legacy-slide|native-force-slide-clip|native-slide-geometry-baseline|settings-shared|settings-separate|cache-sweep|cache-retain|catalog-use|catalog-ignore|desktop-restore-batch|desktop-restore-serial|hidden-panel-early|hidden-panel-after] [既有隔离缓存路径] [既有隔离目录]');
}
if (!existsSync(resolve(hostPath)) || !existsSync(resolve(packagesPath))) {
  throw new Error('宿主程序或行情组件目录不存在');
}

async function run(policy) {
  const report = resolve('artifacts', `desktop-integration-panel-residency-${policy}-${randomUUID()}.json`);
  console.log(`${policy} ${report}`);
  const env = { ...process.env, SOULDESK_INTEGRATION_PACKAGES: resolve(packagesPath) };
  if (savedCache) env.SOULDESK_INTEGRATION_MARKET_CACHE = resolve(savedCache);
  else delete env.SOULDESK_INTEGRATION_MARKET_CACHE;
  if (savedCatalog) env.SOULDESK_INTEGRATION_MARKET_CATALOG = resolve(savedCatalog);
  else delete env.SOULDESK_INTEGRATION_MARKET_CATALOG;
  const stdout = openSync(`${report}.log`, 'wx');
  const child = spawn(resolve(hostPath), [
    '--desktop-integration-widgetjs', report, '--widgetjs-check-package=market', `--market-panel-residency=${nativeMode && !memoryResidency ? 'native' : policy}`,
    ...(shared ? ['--market-panel-shared-browser'] : []),
    ...(nativeEntry ? ['--market-native-entry'] : []),
    ...(nativePollFirstQuote ? ['--market-native-poll-first-quote'] : []),
    ...(legacySlide ? ['--market-panel-legacy-slide'] : []),
    ...(forceSlideClip ? ['--market-panel-force-slide-clip'] : []),
    ...(geometryBaseline ? ['--market-panel-slide-geometry-baseline'] : []),
    ...(settingsBrowser ? [`--market-settings-browser=${settingsBrowser}`] : []),
    ...(cacheSweep ? [`--market-rest-cache=${cacheSweep}`] : []),
    ...(startupCatalog ? [`--market-startup-catalog=${startupCatalog}`] : []),
    ...(desktopRestore ? [`--market-desktop-restore=${desktopRestore}`] : []),
    ...(hiddenPanel ? [`--market-hidden-panel=${hiddenPanel}`] : []),
    ...(coldDetail ? ['--market-check-cold-detail'] : []),
  ], {
    env,
    windowsHide: true,
    stdio: ['ignore', stdout, stdout],
  });
  closeSync(stdout);
  let timeout;
  try {
    const [exitCode] = await Promise.race([
      once(child, 'exit'),
      new Promise((_, reject) => {
        timeout = setTimeout(() => reject(new Error(`侧栏隔离验收超时（${report}）`)), 125_000);
      }),
    ]);
    const data = JSON.parse(readFileSync(report, 'utf8'));
    if (exitCode || data.status !== 'passed') {
      throw new Error(`${data.error ?? exitCode}（${report}）`);
    }
    if (nativePollFirstQuote && data.nativePollFirstQuote !== true) {
      throw new Error(`宿主未启用首笔报价定时刷新对照（${report}）`);
    }
    if (legacySlide && data.nativeLegacySlide !== true) {
      throw new Error(`宿主未启用原侧栏滑动对照（${report}）`);
    }
    if (forceSlideClip && data.nativeForceSlideClip !== true) {
      throw new Error(`宿主未启用逐帧裁剪对照（${report}）`);
    }
    if (geometryBaseline && data.nativeSlideGeometryBaseline !== true) {
      throw new Error(`宿主未启用窗口定位对照（${report}）`);
    }
    if (memoryResidency && (data.retained !== true || data.lowMemoryTarget !== (policy === 'native-low'))) {
      throw new Error(`宿主未启用指定驻留方式（${report}）`);
    }
    if (desktopRestore && data.desktopRestore?.batch !== (desktopRestore === 'batch')) {
      throw new Error(`宿主未完成指定的桌面恢复对照（${report}）`);
    }
    if (hiddenPanel && (data.desktopRestore?.batch !== true || data.desktopRestore.panel?.early !== (hiddenPanel === 'early'))) {
      throw new Error(`宿主未完成从隐藏全部按快捷键开栏的对照（${report}）`);
    }
    if (coldDetail) {
      const chart = data.multipleCards?.nativeChart;
      if (chart?.detailColdQuoteFirst !== true || chart.detailNativeFrame?.quotes !== 1 ||
          chart.detailNativeFrame.charts !== 0 || !chart.detailNativeFrameReleased ||
          !(chart.detailNativeFrame.paintedMs < chart.detailFirstNativeCandlesMs &&
            chart.detailFirstNativeCandlesMs < chart.detailComponentPaintedAfterClickMs)) {
        throw new Error(`冷详情未依次完成实时报价、原生 K 线和网页交接（${report}）`);
      }
    }
    if (savedCache) {
      const cold = data.coldPanel;
      if (cold?.nativeFrame?.charts !== 4 || !(cold.nativeFrame.paintedMs < cold.firstFreshQuoteMs)) {
        throw new Error(`首次建窗未先用本机缓存显示四条走势（${report}）`);
      }
    }
    if (policy === 'native' || nativeMode) {
      for (const [label, sample] of [['长时间收起后重开', data.reopenAfterExpiry], ['桌面', data.desktop]]) {
        const first = sample?.nativeFrame;
        if (first?.quotes !== 4 || first.charts !== 4 || !(first.paintedMs < sample.componentPaintedMs)) {
          throw new Error(`${label}未显示完整行情首帧或未完成组件交接（${report}）`);
        }
      }
    }
    console.log(JSON.stringify({
      policy, report, cold: data.coldPanel, settingsBrowser: data.settingsBrowser, reopens: data.reopens,
      afterExpiry: data.afterExpiry, memoryAfterExpiry: data.memoryAfterExpiry, alert: data.alertWhileClosed,
      reopenAfterExpiry: data.reopenAfterExpiry, desktop: data.desktop,
      desktopRestore: data.desktopRestore,
      restCacheLifetime: data.restCacheLifetime,
    }));
  } finally {
    clearTimeout(timeout);
    await stopOwnedChild(child);
  }
}

mkdirSync('artifacts', { recursive: true });
for (const policy of mode ? [mode] : ['destroy', 'retain', 'native']) {
  await run(policy);
}
