import { useCallback, useEffect, useRef, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { framePermissions } from './widget-permissions';
import { connectWidgetFrame, type WidgetFrameEntry } from './widget-frame-session';

export function WidgetFrame({
  instance, probe = false, page, assistantShell = false, jobShell = false, packageVersion,
}: {
  instance: string; probe?: boolean; page?: string; assistantShell?: boolean; jobShell?: boolean; packageVersion?: string;
}) {
  const frame = useRef<HTMLIFrameElement>(null);
  const [entry, setEntry] = useState<WidgetFrameEntry>();
  const [error, setError] = useState('');
  const [ready, setReady] = useState(false);
  const [revision, setRevision] = useState(0);
  const [permissions, setPermissions] = useState(framePermissions());
  const comparedVersion = useRef<{ instance: string; version: string }>(undefined);
  const inPanel = new URLSearchParams(location.search).has('panel');
  const reload = useCallback(() => {
    setEntry(undefined); setReady(false); setError(''); setRevision(value => value + 1);
  }, []);
  useEffect(() => {
    if (!entry || packageVersion === undefined) return;
    if (comparedVersion.current?.instance === instance && comparedVersion.current.version === packageVersion) return;
    // 宿主快照可能先于或晚于会话返回。同一份快照只对照一次，避免过时快照反复重开。
    comparedVersion.current = { instance, version: packageVersion };
    if (entry.version !== packageVersion) reload();
  }, [entry, instance, packageVersion, reload]);
  useEffect(() => {
    if (probe) return;
    const stop = listen<string>('host:reload-instance', event => {
      if (event.payload !== instance) return;
      // 相同资源地址不会触发iframe导航；先卸载旧页面，再重新握手。
      reload();
    });
    const stopError = listen<{ instance: string; message: string }>('host:instance-error', event => {
      if (event.payload.instance === instance) setError(event.payload.message);
    });
    const stopPomodoro = new URLSearchParams(location.search).has('pomodoroWindow') ? listen<unknown>('host:pomodoro-window', event => {
      const iframe = frame.current;
      if (iframe?.contentWindow && iframe.src) iframe.contentWindow.postMessage({ type: 'souldesk:pomodoro-window', surface: event.payload }, new URL(iframe.src).origin);
    }) : undefined;
    return () => { void stop.then(off => off()); void stopError.then(off => off()); void stopPomodoro?.then(off => off()); };
  }, [instance, probe, reload]);
  useEffect(() => connectWidgetFrame({
    instance, page, inPanel, probe, assistantShell, jobShell,
    getFrame: () => frame.current,
    onEntry: (next, permissions) => { setPermissions(permissions); setEntry(next); },
    setReady, setError,
  }), [instance, revision, probe, page, assistantShell, jobShell, inPanel]);
  // 照片和贴纸的透明区域属于组件外观，保留它们与桌面的混合效果。
  const transparentShape = entry?.packageId === 'local.souldesk.widgetjs.photo' || entry?.packageId === 'local.souldesk.widgetjs.sticker';
  return <div className="frame-wrap" data-transparent-shape={transparentShape || undefined}>
    {entry && <iframe ref={frame} title="独立组件" src={entry.url} sandbox={permissions.sandbox} allow={permissions.allow} allowFullScreen={permissions.allowFullScreen} referrerPolicy="no-referrer" />}
    {error ? <div className="frame-message error">{error}<button onClick={reload}>重新加载</button></div> : !ready && <div className="frame-message">正在连接组件…</div>}
  </div>;
}
