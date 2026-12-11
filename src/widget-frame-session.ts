import { convertFileSrc } from '@tauri-apps/api/core';
import { invoke } from './host';
import { widgetEntryUrl } from './widget-url';
import { framePermissions } from './widget-permissions';

interface Session { token: string; instanceId: string; packageId: string; entry: string; resourcePath: string; version: string; digest: string; verify: boolean; verificationMode?: string; role?: string; preview?: boolean; capabilities?: string[]; quotePush?: boolean }
export interface WidgetFrameEntry {
  url: string;
  packageId: string;
  version: string;
}

export function connectWidgetFrame({
  instance, page, inPanel = false, probe = false, assistantShell = false, jobShell = false,
  getFrame, onEntry, setReady, setError,
}: {
  instance: string;
  page?: string;
  inPanel?: boolean;
  probe?: boolean;
  assistantShell?: boolean;
  jobShell?: boolean;
  getFrame: () => HTMLIFrameElement | null;
  onEntry: (entry: WidgetFrameEntry, permissions: ReturnType<typeof framePermissions>) => void;
  setReady: (ready: boolean) => void;
  setError: (error: string) => void;
}): () => void {
  const call = <T,>(name: string, args: Record<string, unknown>) => invoke<T>(jobShell ? `job_${name}` : assistantShell ? `assistant_${name}` : probe ? `desktop_widget_${name}` : name, args);
  const closeSession = (token: string) => { void call('close_session', { token }).catch(() => {}); };
  let disposed = false;
  let session: Session | undefined;
  let channel: MessageChannel | undefined;
  let listener: ((e: MessageEvent) => void) | undefined;
  let updateTimer: ReturnType<typeof setInterval> | undefined;
  const fail = (message: string) => {
    if (disposed) return;
    setError(message);
    if (!probe) void invoke(jobShell ? 'job_surface_failed' : assistantShell ? 'assistant_surface_failed' : 'surface_failed', { instance, message }).catch(() => {});
  };
  const startTimeout = () => setTimeout(() => fail(inPanel ? '组件初始化超过12秒，可重新加载。' : '组件未在 10 秒内完成握手，可重新加载。'), inPanel ? 12_000 : 10_000);
  let timeout = startTimeout();
  void call<Session>('open_session', { instance }).then(s => {
    session = s;
    if (disposed) { closeSession(s.token); return; }
    const resource = widgetEntryUrl(convertFileSrc(s.resourcePath, 'widget'));
    if (s.packageId === 'local.souldesk.cloud-workbench' && s.role === 'details' && page === 'cloud-workbench'
      && !['0.1.0', '0.1.1'].includes(s.version)) {
      resource.pathname = new URL('./console.html', resource).pathname;
    }
    resource.searchParams.set('hostOrigin', location.origin);
    if (s.verify) resource.searchParams.set('verify', s.verificationMode ?? '1');
    if (s.role) resource.searchParams.set('role', s.role);
    if (page) resource.searchParams.set('page', page);
    if (s.packageId === 'local.souldesk.market') {
      if (s.entry === 'dist/watch.html') {
        const legacyVerification = s.verify && (s.verificationMode ?? '1') === '1';
        if (legacyVerification || (s.role === 'details' && (page === 'rules' || page === 'history'))) {
          resource.pathname = new URL('./index.html', resource).pathname;
        } else if (s.role === 'details' && page?.startsWith('market-chart:')) {
          resource.pathname = new URL('./chart.html', resource).pathname;
        }
      }
      resource.searchParams.set('marketSubscriptionRetry', '1');
      if (s.role === 'details' && page?.startsWith('market-chart:')) resource.searchParams.set('chartSubscriptionRetry', '1');
    }
    let handshake = 0;
    listener = async e => {
      const source = getFrame()?.contentWindow;
      if (disposed || !source || e.source !== source || e.origin !== resource.origin) return;
      if (e.data?.type === 'souldesk:user-pointer' && e.data?.protocol === 1) {
        if (!probe && !new URLSearchParams(location.search).has('instance')) return;
        void invoke(probe ? 'desktop_widget_activate' : 'surface_activate').catch(cause => { if (!disposed) setError(String(cause)); });
        return;
      }
      if (e.data?.type === 'souldesk:failed') {
        const message = String(e.data.message).slice(0, 1000);
        fail(message);
        if (s.preview) void call('trial_failed', { message });
        return;
      }
      if (e.data?.type !== 'souldesk:ready' || e.data?.protocol !== 1) return;
      const generation = ++handshake;
      if (inPanel && generation > 1) { clearTimeout(timeout); timeout = startTimeout(); }
      clearInterval(updateTimer);
      channel?.port1.close(); channel?.port2.close();
      setReady(false);
      let active: Session;
      try {
        // 行情资源地址带包摘要，首次握手可复用同一个会话。再次导航仍重新校验版本。
        active = generation === 1 && s.packageId === 'local.souldesk.market' && !s.preview && !probe && !assistantShell && !jobShell
          ? s : await call<Session>('open_session', { instance, expectedDigest: s.digest });
      }
      catch (cause) { if (!disposed && generation === handshake) fail(String(cause)); return; }
      if (disposed || generation !== handshake) { closeSession(active.token); return; }
      session = active;
      const next = new MessageChannel();
      channel = next;
      const current = () => !disposed && channel === next && session?.token === active.token;
      const subscriptions = new Set<string>();
      const deliverQuote = async (subscriptionId: string, method: 'market.next' | 'market.poll') => {
        const subscribed = () => current() && subscriptions.has(subscriptionId);
        try {
          const result = await call('widget_request', { token: active.token, method, args: { subscriptionId } });
          if (subscribed()) next.port1.postMessage({ protocol: 1, session: active.token, event: 'market:update', result });
        } catch (cause) {
          if (!subscribed()) return;
          const message = String(cause);
          next.port1.postMessage({ protocol: 1, session: active.token, event: 'market:error', result: { subscriptionId, message } });
          if (message.startsWith('SESSION_EXPIRED:')) subscriptions.delete(subscriptionId);
          if (method === 'market.next') await new Promise(resolve => setTimeout(resolve, 250));
        }
      };
      const waitForQuotes = async (subscriptionId: string) => {
        // 每个订阅只保留一个等待，收到最新快照后才继续等待。
        while (current() && subscriptions.has(subscriptionId)) await deliverQuote(subscriptionId, 'market.next');
      };
      let updating = false;
      const pollQuotes = () => {
        if (!current() || updating || !subscriptions.size) return;
        updating = true;
        void Promise.all([...subscriptions].map(id => deliverQuote(id, 'market.poll'))).finally(() => { updating = false; });
      };
      next.port1.onmessage = async event => {
        const request = event.data;
        if (!current() || request?.protocol !== 1 || request.session !== active.token || typeof request.id !== 'string' || request.id.length > 100 || typeof request.method !== 'string') return;
        const reply = { protocol: 1, session: active.token, id: request.id };
        try {
          const result = await call<{ subscriptionId?: string }>('widget_request', { token: active.token, method: request.method, args: request.args ?? null });
          if (current()) {
            if (request.method === 'market.unsubscribe' && request.args?.subscriptionId) {
              subscriptions.delete(request.args.subscriptionId);
              if (!subscriptions.size) { clearInterval(updateTimer); updateTimer = undefined; }
            }
            next.port1.postMessage({ ...reply, result });
            if (request.method === 'market.subscribe' && result?.subscriptionId && !subscriptions.has(result.subscriptionId)) {
              subscriptions.add(result.subscriptionId);
              if (active.quotePush) void waitForQuotes(result.subscriptionId);
              else {
                updateTimer ??= setInterval(pollQuotes, 250);
                pollQuotes();
              }
            }
            if (inPanel && request.method === 'runtime.ready') {
              clearTimeout(timeout); setReady(true); setError('');
            }
          }
        } catch (cause) {
          if (current()) next.port1.postMessage({ ...reply, error: { code: String(cause).split(':')[0], message: String(cause) } });
        }
      };
      getFrame()?.contentWindow?.postMessage({ type: 'souldesk:init', protocol: 1, session: active.token, instanceId: active.instanceId, preview: active.preview === true }, resource.origin, [next.port2]);
      if (!inPanel) { clearTimeout(timeout); setReady(true); setError(''); }
    };
    window.addEventListener('message', listener);
    onEntry({ url: resource.href, packageId: s.packageId, version: s.digest || s.version },
      framePermissions(s.capabilities, s.preview === true));
  }).catch(cause => { clearTimeout(timeout); fail(String(cause)); });
  return () => {
    if (disposed) return;
    disposed = true; clearTimeout(timeout);
    clearInterval(updateTimer);
    if (listener) window.removeEventListener('message', listener);
    channel?.port1.close(); channel?.port2.close();
    if (session) closeSession(session.token);
  };
}
