import { readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';

// 只汇总同口径的展示进程。保留逐轮结果，不把网络等待计为原生绘制。
export function summarizePanel(data, includePhases = false) {
  if (data.status !== 'passed' || data.normalDatabaseOpened !== false ||
      data.desktopRestore?.panel?.early !== true || data.retained !== false ||
      !Array.isArray(data.reopens) || !data.reopens.length) {
    throw new Error('需要通过的 hidden-panel-early 隔离报告');
  }
  const alert = data.alertWhileClosed;
  if (alert?.events !== 1 || alert.panelSessions !== 0 || alert.priceKind !== 'mark' ||
      alert.market !== 'usd_m' || alert.symbol !== 'BTCUSDT' ||
      data.nativeIdleRenderThreads !== 0 || data.nativeEntryIdleBrowserProcesses !== 0) {
    throw new Error('关栏警报、会话或空闲资源不符合预期');
  }
  const rows = data.reopens.map(sample => {
    const { nativeFrame: frame, hiddenMemory: hidden, memory } = sample;
    if (frame?.charts !== 4 || frame.quotes !== 4 || sample.closedSessions !== 0 || hidden?.webviewProcesses !== 0) {
      throw new Error('缺少原生报价、走势或关栏后仍有会话或网页进程');
    }
    if (![hidden.hostPrivateBytes, memory?.webviewPrivateBytes].every(n => Number.isSafeInteger(n) && n > 0)) {
      throw new Error('缺少展示宿主或网页进程私有内存');
    }
    const row = {
      nativeMs: frame.paintedMs, widgetReadyMs: sample.widgetReadyMs, componentMs: sample.componentPaintedMs,
      firstFreshQuoteMs: sample.firstFreshQuoteMs, closeMs: sample.closeActionMs,
      hostPrivateMiB: hidden.hostPrivateBytes / 1048576, openWebviewPrivateMiB: memory.webviewPrivateBytes / 1048576,
    };
    if (includePhases) {
      const phases = sample.openPhases;
      if (!phases?.createdWebView || phases.reusedWebView !== false || !(phases.slideFrames > 0)) {
        throw new Error('网页复用方式或滑动口径不同');
      }
      Object.assign(row, {
        webviewCreateMs: phases.webviewCreateMs, webviewReadyMs: phases.webviewReadyMs,
        firstCandlesMs: sample.firstCandlesMs, slideMs: phases.slideMs, slideFrames: phases.slideFrames,
      });
    }
    if (!Object.values(row).every(n => Number.isFinite(n) && n >= 0) || row.nativeMs >= row.componentMs) {
      throw new Error('首帧交接或资源采样不完整');
    }
    return row;
  });
  const metrics = {};
  for (const key of Object.keys(rows[0])) {
    const samples = rows.map(row => row[key]);
    const ordered = samples.toSorted((a, b) => a - b);
    const mid = Math.floor(ordered.length / 2);
    const median = (ordered[mid] + ordered[ordered.length - 1 - mid]) / 2;
    metrics[key] = { samples: samples.map(n => +n.toFixed(2)), median: +median.toFixed(2) };
  }
  return { version: data.version, source: data.source, alert, metrics };
}

// 严格配对用于新采集；历史单份报告仍可单独汇总。
export function comparePanels(first, second) {
  const [before, after] = [first, second].map(data => {
    const summary = summarizePanel(data, true);
    const detail = data.multipleCards?.nativeChart;
    const expiry = data.afterExpiry;
    if (data.reopens.length !== 3 || !data.source || !data.version ||
        data.desktopRestore.batch !== true || expiry?.panelDestroyed !== true || expiry.panelSessions !== 0 ||
        data.closeAnomaly || detail?.detailNativeFrame?.quotes !== 1 || detail.detailNativeFrame.charts !== 1 ||
        detail.detailNativeFrameReleased !== true || !(detail.detailNativeFrame.paintedMs < detail.detailComponentPaintedAfterClickMs) ||
        !Array.isArray(data.memoryAfterExpiry) || data.memoryAfterExpiry.length < 2 ||
        ![expiry, ...data.memoryAfterExpiry].every(row => Number.isFinite(row.observedMs) && row.observedMs > 0 &&
          Number.isSafeInteger(row.privateBytes) && row.privateBytes > 0)) {
      throw new Error('热重开、行情详情或关栏回收证据不完整');
    }
    return { ...summary, detailNativeMs: detail.detailNativeFrame.paintedMs,
      afterClose: [expiry, ...data.memoryAfterExpiry].map(row => ({
        observedMs: row.observedMs, hostPrivateMiB: +(row.privateBytes / 1048576).toFixed(2),
      })) };
  });
  if (before.source !== after.source) throw new Error('两轮行情来源不同');
  const medianDelta = Object.fromEntries(Object.keys(before.metrics).map(key =>
    [key, +(after.metrics[key].median - before.metrics[key].median).toFixed(2)]));
  return { before, after, medianDelta };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const files = process.argv.slice(2);
  if (files.length !== 2) throw new Error('请提供两份同机、同组件、同负载的 hidden-panel-early 报告');
  const [before, after] = files.map(file => summarizePanel(JSON.parse(readFileSync(file, 'utf8'))));
  if (!before.source || before.source !== after.source || before.metrics.nativeMs.samples.length !== after.metrics.nativeMs.samples.length) {
    throw new Error('两轮数据来源或样本数不同');
  }
  console.log(JSON.stringify({ before, after }, null, 2));
}
