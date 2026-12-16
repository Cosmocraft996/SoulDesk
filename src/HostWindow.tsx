import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { isTauri } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { invoke } from './host';
import { EdgeStylePicker, type EdgeStyle, type EdgeVisual } from './PanelEdge';
import type { PanelGroupsState } from './PanelGroups';
import type { PanelScroll } from './PanelCanvas';
import type { PanelLayout } from './panel-layout';
import type { UpdateState } from './UpdateSettings';
import { useHostSnapshot } from './HostSnapshot';

export interface Package { id: string; name: string; version: string; digest?: string; capabilities?: string[]; defaultSize: { width: number; height: number }; minSize: { width: number; height: number } }
interface Instance { id: string; packageId: string; location: 'desktop' | 'panel'; visible: boolean; pinned: boolean; opacity: number; width: number | null; height: number | null }
export const appThemes = [
  { id: 'ink', name: '浮格蓝', tone: '深色' },
  { id: 'ice-light', name: '浮格蓝', tone: '浅色' },
  { id: 'pine', name: '松烟', tone: '深色' },
  { id: 'oat', name: '燕麦', tone: '浅色' },
  { id: 'iris', name: '雾紫', tone: '浅色' },
] as const;
type AppTheme = (typeof appThemes)[number]['id'];
type PanelChanges = Partial<Pick<NonNullable<Snapshot['panel']>, 'tint' | 'slideInMs' | 'slideOutMs' | 'desktopDoubleClick' | 'edgeStyle'>>;
export interface Snapshot {
  appTheme?: AppTheme;
  panelGroups: PanelGroupsState;
  widgetBackdrop: boolean;
  panelScroll?: PanelScroll;
  panelTarget?: string | null;
  panelCycle?: number;
  packages: Package[];
  instances: Instance[];
  autostart?: boolean | null;
  silentStartup?: boolean;
  hiddenAll?: boolean;
  panelOpen?: boolean;
  panelLocked?: boolean;
  panelLowered?: boolean;
  panelShortcutEnabled?: boolean;
  panelShortcutRegistered?: boolean;
  panelGeometry?: { effective_ratio: number };
  panel?: { ratio: number; tint: number; slideInMs: number; slideOutMs: number; desktopDoubleClick: boolean; edge: EdgeVisual['position']; edgeStyle: EdgeStyle };
  panelLayouts: Record<string, PanelLayout>;
  updates?: UpdateState;
  diagnostics?: { ticks: number; tasks: number; sessions: number; views: number; error: string | null; dataRoot: string; shortcut: string };
}

export const action = (action: string, instance?: string) => invoke('window_action', { action, instance });
export type RunAction = <T>(task: () => Promise<T>, success?: string | ((result: T) => string)) => Promise<boolean>;

export function useHostWindow(mode: 'management' | 'display') {
  const { data, message, setMessage, refresh } = useHostSnapshot(mode);
  const [busy, setBusy] = useState(false);
  const run: RunAction = async (task, success = '') => {
    setBusy(true);
    setMessage('');
    try {
      const result = await task();
      setMessage(typeof success === 'function' ? success(result) : success);
      await refresh();
      return true;
    } catch (error) {
      setMessage(`操作失败：${String(error)}`);
      return false;
    } finally {
      setBusy(false);
    }
  };
  return { data, refresh, message, setMessage, busy, run };
}

export function WidgetOpacity({ instance, opacity = 100, run, onPreview }: {
  instance: string; opacity?: number; run: RunAction; onPreview?: (opacity?: number) => void;
}) {
  const slider = useRef<HTMLInputElement>(null);
  const [draft, setDraft] = useState<number>();
  const queued = useRef<number | undefined>(undefined);
  const saving = useRef(false);
  useEffect(() => () => onPreview?.(undefined), [onPreview]);
  useEffect(() => {
    const input = slider.current!;
    // 拖动时只预览，原生 change 在松手或键盘调节时提交。连续操作只排队保留最新值。
    const commit = async () => {
      queued.current = 100 - input.valueAsNumber;
      if (saving.current) return;
      saving.current = true;
      let last: number;
      do {
        last = queued.current;
        queued.current = undefined;
        await run(() => invoke('window_action', { action: 'set-widget-opacity', instance, opacity: last }));
      } while (queued.current !== undefined);
      saving.current = false;
      // 保存返回时用户可能已经开始下一次拖动，或收起后重新打开了菜单。
      if (slider.current !== input || 100 - input.valueAsNumber !== last) return;
      setDraft(undefined);
      onPreview?.(undefined);
    };
    input.addEventListener('change', commit);
    return () => input.removeEventListener('change', commit);
  }, [instance, run, onPreview]);
  const percent = draft ?? 100 - opacity;
  return <label className="widget-opacity">透明度<output>{percent}%</output>
    <input ref={slider} type="range" aria-label="组件透明度" aria-valuetext={`${percent}%`} min="0" max="100" value={percent}
      onPointerCancel={() => { setDraft(undefined); onPreview?.(undefined); }}
      onChange={event => {
        const value = event.currentTarget.valueAsNumber;
        const reset = !saving.current && value === 100 - opacity;
        setDraft(reset ? undefined : value);
        onPreview?.(reset ? undefined : 100 - value);
      }} />
  </label>;
}

export function useAppTheme(data?: Snapshot) {
  const theme = data?.appTheme ?? appThemes.find(option => option.id === window.__SOULDESK_APP_THEME__)?.id ?? 'ink';
  useLayoutEffect(() => {
    document.documentElement.dataset.appTheme = theme;
    return () => { delete document.documentElement.dataset.appTheme; };
  }, [theme]);
  return theme;
}

export function usePanelPreferences(data: Snapshot | undefined, refresh: () => Promise<void>, setMessage: (message: string) => void) {
  const [effective, setEffective] = useState<number>();
  const [panelDraft, setPanelDraft] = useState<PanelChanges>({});
  const queuedPanelChanges = useRef<PanelChanges | undefined>(undefined);
  const savingPanel = useRef(false);
  useEffect(() => {
    if (data?.panelGeometry) setEffective(data.panelGeometry.effective_ratio);
  }, [data?.panelGeometry?.effective_ratio]);
  useEffect(() => {
    if (!isTauri()) return;
    const off = listen<{ effective_ratio: number }>('host:panel-geometry', event => setEffective(event.payload.effective_ratio));
    return () => { void off.then(unlisten => unlisten(), () => {}); };
  }, []);

  const widthRatio = (data?.panelOpen ? effective : undefined) ?? data?.panel?.ratio ?? .4;
  const { tint = .5, slideInMs: slideIn = 100, slideOutMs: slideOut = 100, desktopDoubleClick: doubleClick = true, edgeStyle = 'classic' } = { ...data?.panel, ...panelDraft };
  const updatePanel = async (change: PanelChanges) => {
    setPanelDraft(previous => ({ ...previous, ...change }));
    queuedPanelChanges.current = { ...queuedPanelChanges.current, ...change };
    if (savingPanel.current) return;
    savingPanel.current = true;
    setMessage('');
    try {
      do {
        while (queuedPanelChanges.current) {
          const next = queuedPanelChanges.current;
          queuedPanelChanges.current = undefined;
          try { await invoke('set_panel', next); }
          catch (error) { setMessage(`保存面板偏好失败：${String(error)}`); }
        }
        await refresh();
      } while (queuedPanelChanges.current);
    } finally {
      setPanelDraft({});
      savingPanel.current = false;
    }
  };
  const controls = <fieldset className="panel-preferences" disabled={!data} aria-label="面板偏好">
    <p className="panel-width-hint">面板宽度 <output>{(widthRatio * 100).toFixed(0)}%</output> · 拖动朝屏幕内的边沿调整，松开自动保存。</p>
    <label className="panel-tint">背景遮罩 <output>{Math.round(tint * 100)}%</output><input aria-label="面板背景遮罩" type="range" min="0" max="100" value={Math.round(tint * 100)} onChange={e => void updatePanel({ tint: e.target.valueAsNumber / 100 })} /></label>
    <div className="panel-animation-row">
      <label>滑入 <output>{slideIn ? `${slideIn}毫秒` : '无动效'}</output><input aria-label="滑入时长" type="range" min="0" max="1000" step="10" value={slideIn} onChange={e => void updatePanel({ slideInMs: e.target.valueAsNumber })} /></label>
      <label>滑出 <output>{slideOut ? `${slideOut}毫秒` : '无动效'}</output><input aria-label="滑出时长" type="range" min="0" max="1000" step="10" value={slideOut} onChange={e => void updatePanel({ slideOutMs: e.target.valueAsNumber })} /></label>
    </div>
    <label className="panel-double-click"><input type="checkbox" checked={doubleClick} onChange={e => void updatePanel({ desktopDoubleClick: e.target.checked })} />双击桌面空白处开关面板</label>
    <EdgeStylePicker value={edgeStyle} onChange={style => void updatePanel({ edgeStyle: style })} />
    <small>面板宽度遵守组件最小尺寸，拖动时按 Esc 可取消。</small>
  </fieldset>;
  return { widthRatio, tint, controls };
}

function RemoveInstanceDialog({ name, busy, message, onCancel, onConfirm }: {
  name: string; busy: boolean; message: string; onCancel: () => void; onConfirm: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => { const node = dialog.current!; node.showModal(); return () => node.close(); }, []);
  return <dialog ref={dialog} className="remove-instance-dialog" aria-label="删除实例确认" onCancel={event => { event.preventDefault(); if (!busy) onCancel(); }}>
    <form onSubmit={event => { event.preventDefault(); if (!busy) onConfirm(); }}>
      <h2>删除“{name}”的此实例？</h2>
      <p>实例配置、保存内容及自选将一并移除，无法撤销。已有价格警报和历史保留。</p>
      {message && <p role="alert" className="error">{message}</p>}
      <div className="actions"><button type="button" data-action="cancel-remove" autoFocus disabled={busy} onClick={onCancel}>取消</button><button type="submit" data-action="confirm-remove" className="danger" disabled={busy}>{busy ? '正在删除…' : '确认删除'}</button></div>
    </form>
  </dialog>;
}

export function useInstanceRemoval({ data, busy, message, setMessage, run }: ReturnType<typeof useHostWindow>) {
  const [removing, setRemoving] = useState<string>();
  const resetRemoval = useCallback(() => setRemoving(undefined), []);
  const requestRemove = (id: string) => {
    setMessage('');
    setRemoving(id);
  };
  const packageId = data?.instances.find(instance => instance.id === removing)?.packageId;
  const removeDialog = removing && <RemoveInstanceDialog name={data?.packages.find(pkg => pkg.id === packageId)?.name ?? '组件'}
    busy={busy} message={message} onCancel={resetRemoval}
    onConfirm={() => void run(() => action('remove', removing), '实例已删除').then(removed => { if (removed) resetRemoval(); })} />;
  return { requestRemove, resetRemoval, removeDialog };
}
