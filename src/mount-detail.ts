import { isTauri } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { invoke } from './host';
import { connectWidgetFrame, type WidgetFrameEntry } from './widget-frame-session';
import { widgetVersion, type WidgetVersionSnapshot } from './widget-version';

export function mountDetailWindow(root: HTMLElement, instance: string, initialPage: string): () => void {
  const shell = document.createElement('main');
  shell.className = 'detail-shell';
  root.append(shell);
  if (!isTauri()) return () => shell.remove();

  const notice = document.createElement('p');
  notice.className = 'notice';
  notice.setAttribute('role', 'status');
  notice.hidden = true;
  const wrap = document.createElement('div');
  wrap.className = 'frame-wrap';
  shell.append(notice, wrap);

  const message = document.createElement('div');
  message.className = 'frame-message';
  const retry = document.createElement('button');
  retry.type = 'button';
  retry.textContent = '重新加载';
  retry.addEventListener('click', open);

  let page = initialPage;
  let stopFrame: (() => void) | undefined;
  let frame: HTMLIFrameElement | null = null;
  let entry: WidgetFrameEntry | undefined;
  let installedVersion: string | undefined;
  let checkedVersion: string | undefined;
  let frameReady = false;
  let frameError = '';
  let snapshotRequest = 0;
  let disposed = false;
  const listeners: UnlistenFn[] = [];

  function showFrameStatus() {
    if (!frameError && frameReady) {
      message.remove();
      return;
    }
    message.classList.toggle('error', Boolean(frameError));
    message.textContent = frameError || '正在连接组件…';
    if (frameError) message.append(retry);
    if (message.parentNode !== wrap) wrap.append(message);
  }

  function resetFrame() {
    stopFrame?.();
    frame?.remove();
    frame = null;
    entry = undefined;
  }

  function syncVersion() {
    if (!entry || installedVersion === undefined || installedVersion === checkedVersion) return false;
    // 同一份快照只对照一次，旧快照晚到也不会反复重开当前会话。
    checkedVersion = installedVersion;
    if (entry.version === installedVersion) return false;
    open();
    return true;
  }

  function open() {
    if (disposed) return;
    resetFrame();
    frameReady = false;
    frameError = '';
    showFrameStatus();
    stopFrame = connectWidgetFrame({
      instance, page,
      getFrame: () => frame,
      onEntry: (next, permissions) => {
        entry = next;
        if (syncVersion()) return;
        const view = document.createElement('iframe');
        view.title = '独立组件';
        view.setAttribute('sandbox', permissions.sandbox);
        if (permissions.allow) view.allow = permissions.allow;
        view.allowFullscreen = permissions.allowFullScreen;
        view.referrerPolicy = 'no-referrer';
        wrap.toggleAttribute('data-transparent-shape', next.packageId === 'local.souldesk.widgetjs.photo' || next.packageId === 'local.souldesk.widgetjs.sticker');
        frame = view;
        view.src = next.url;
        wrap.prepend(view);
      },
      setReady: ready => { frameReady = ready; showFrameStatus(); },
      setError: error => { frameError = error; showFrameStatus(); },
    });
  }

  async function refreshVersion() {
    if (disposed) return;
    const request = ++snapshotRequest;
    try {
      const snapshot = await invoke<WidgetVersionSnapshot>('snapshot');
      if (disposed || request !== snapshotRequest) return;
      notice.hidden = true;
      installedVersion = widgetVersion(snapshot, instance);
      syncVersion();
    } catch (error) {
      if (disposed || request !== snapshotRequest) return;
      notice.textContent = String(error);
      notice.hidden = false;
    }
  }

  function keepListener(unlisten: UnlistenFn) {
    if (disposed) unlisten();
    else listeners.push(unlisten);
  }

  open();
  void listen('host:changed', refreshVersion).then(keepListener).then(refreshVersion, refreshVersion);
  void listen<string>('host:detail-page', event => {
    if (event.payload === page) return;
    page = event.payload;
    open();
  }, { target: `detail-${instance}` }).then(keepListener, () => {});
  void listen<string>('host:reload-instance', event => {
    if (event.payload === instance) open();
  }).then(keepListener, () => {});
  void listen<{ instance: string; message: string }>('host:instance-error', event => {
    if (disposed || event.payload.instance !== instance) return;
    frameError = event.payload.message;
    showFrameStatus();
  }).then(keepListener, () => {});

  return () => {
    disposed = true;
    resetFrame();
    for (const unlisten of listeners) unlisten();
    shell.remove();
  };
}
