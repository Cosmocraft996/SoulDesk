import test from 'node:test';
import assert from 'node:assert/strict';
import { validateReportContract } from './verification-contract.mjs';
import { comparePanels, summarizePanel } from './compare-panel-residency.mjs';

test('侧栏基线分别统计预览、网页、报价和资源，拒绝残留会话、重复警报与漏采样', () => {
  const report = {
    status: 'passed', normalDatabaseOpened: false, retained: false, desktopRestore: { panel: { early: true } },
    alertWhileClosed: { events: 1, panelSessions: 0, priceKind: 'mark', market: 'usd_m', symbol: 'BTCUSDT' },
    nativeIdleRenderThreads: 0, nativeEntryIdleBrowserProcesses: 0,
    reopens: [42, 15, 39].map(paintedMs => ({
      nativeFrame: { charts: 4, quotes: 4, paintedMs }, closedSessions: 0, widgetReadyMs: 900,
      componentPaintedMs: 1200, firstFreshQuoteMs: 950, closeActionMs: 100,
      firstCandlesMs: 980, openPhases: { createdWebView: true, reusedWebView: false,
        webviewCreateMs: 640, webviewReadyMs: 665, slideFrames: 9, slideMs: 102 },
      hiddenMemory: { hostPrivateBytes: 18 * 1048576, webviewProcesses: 0 },
      memory: { webviewPrivateBytes: 200 * 1048576 },
    })),
  };
  const { metrics } = summarizePanel(report);
  assert.deepEqual(metrics.nativeMs, { samples: [42, 15, 39], median: 39 });
  assert.equal(metrics.componentMs.median, 1200);
  assert.equal(metrics.firstFreshQuoteMs.median, 950);
  assert.equal(metrics.hostPrivateMiB.median, 18);
  for (const change of [
    r => r.reopens[0].closedSessions++,
    r => r.reopens[1].hiddenMemory.webviewProcesses++,
    r => r.alertWhileClosed.events++,
    r => r.reopens[0].hiddenMemory.hostPrivateBytes = null,
    r => r.reopens[2].componentPaintedMs = null,
  ]) {
    const bad = structuredClone(report);
    change(bad);
    assert.throws(() => summarizePanel(bad));
  }
  const paired = { ...report, source: '同一数据源', version: '0.5.21', desktopRestore: { batch: true, panel: { early: true } },
    afterExpiry: { panelDestroyed: true, panelSessions: 0, privateBytes: 10485760, observedMs: 5300 },
    memoryAfterExpiry: [8000, 12000].map(observedMs => ({ observedMs, privateBytes: 10485760 })),
    multipleCards: { nativeChart: { detailNativeFrameReleased: true, detailComponentPaintedAfterClickMs: 1200,
      detailNativeFrame: { quotes: 1, charts: 1, paintedMs: 25 } } } };
  const next = structuredClone(paired);
  next.reopens[2].nativeFrame.paintedMs += 1;
  assert.equal(comparePanels(paired, next).medianDelta.nativeMs, 1);
  assert.equal(comparePanels(paired, next).after.metrics.webviewCreateMs.median, 640);
  for (const change of [
    r => r.source = '另一个数据源',
    r => r.reopens.pop(),
    r => r.reopens[1].openPhases.reusedWebView = true,
    r => r.reopens[0].openPhases.slideFrames = 0,
    r => r.reopens[2].firstCandlesMs = null,
    r => r.afterExpiry.panelDestroyed = false,
    r => r.memoryAfterExpiry.pop(),
    r => r.closeAnomaly = {},
    r => r.multipleCards.nativeChart.detailNativeFrame.charts = 0,
    r => r.multipleCards.nativeChart.detailNativeFrameReleased = false,
  ]) {
    const bad = structuredClone(next);
    change(bad);
    assert.throws(() => comparePanels(paired, bad));
  }
});
test('G3入口拒绝缺失资源阶段或快捷键冲突检查的完成报告', () => {
  assert.throws(() => validateReportContract({ verificationProtocol: 2, phase: 'g3', version: '0.3.2', programChecksComplete: true, g3ChecksComplete: true, checks: [] }, 'g3', '0.3.2'));
});
test('G2入口拒绝缺少业务检查或沿用G1的报告', () => {
  assert.throws(() => validateReportContract({ verificationProtocol: 2, phase: 'g2', version: '0.3.0', programChecksComplete: true, checks: [] }, 'g2', '0.3.0'));
  assert.throws(() => validateReportContract({ verificationProtocol: 2, phase: 'g1', version: '0.3.0', programChecksComplete: true, g1ChecksComplete: true }, 'g2', '0.3.0'));
});
test('G1入口拒绝旧G0程序与未完成G1检查的报告', () => {
  assert.throws(() => validateReportContract({ programChecksComplete: true, stage: '程序检查完成' }, 'g1', '0.2.0'));
  assert.throws(() => validateReportContract({ verificationProtocol: 2, phase: 'g0', version: '0.2.0', programChecksComplete: true }, 'g1', '0.2.0'));
  assert.throws(() => validateReportContract({ verificationProtocol: 2, phase: 'g1', version: '0.2.0', programChecksComplete: true, checks: [] }, 'g1', '0.2.0'));
});
test('报告必须属于当前工程版本', () => {
  assert.throws(() => validateReportContract({ verificationProtocol: 2, phase: 'development-runtime', version: '0.2.0', g1ChecksComplete: true }, 'g1', '0.2.0'));
  assert.throws(() => validateReportContract({ verificationProtocol: 2, phase: 'g0', version: '0.1.0' }, 'g0', '0.2.0'));
  assert.doesNotThrow(() => validateReportContract({ verificationProtocol: 2, phase: 'g0', version: '0.2.0' }, 'g0', '0.2.0'));
});
