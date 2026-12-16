import { useCallback, useEffect, useLayoutEffect, useState } from 'react';
import { isTauri } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { invoke } from './host';
import { action, useAppTheme, useHostWindow, useInstanceRemoval, usePanelPreferences, type RunAction, type Snapshot } from './HostWindow';
import { widgetVersion } from './widget-version';
import { PanelCanvas, type PanelScroll } from './PanelCanvas';
import { defaultEdge, edgeStyles, PanelEdge, readEdgeStyle, type EdgeVisual } from './PanelEdge';
import { PanelGroups, MovePanelGroupDialog, ungrouped, type GroupChange } from './PanelGroups';
import { WidgetFrame } from './WidgetFrame';
import { DetailWindow } from './DetailWindow';
import { WidgetSurface, type SurfaceAction } from './WidgetSurface';
import { Icon } from './Icon';

function packageFor(data: Snapshot | undefined, id: string) {
  const packageId = data?.instances.find(instance => instance.id === id)?.packageId;
  return data?.packages.find(pkg => pkg.id === packageId);
}

function surfaceActions(
  id: string, data: Snapshot | undefined, busy: boolean, run: RunAction,
  remove: (id: string) => void, moveToGroup?: (id: string) => void,
): SurfaceAction[] {
  const inPanel = !!moveToGroup;
  return [
    { label: inPanel ? '放回桌面' : '移入面板', icon: inPanel ? 'desktop' : 'panel', disabled: busy, action: () => void run(() => action(inPanel ? 'float' : 'embed', id)) },
    ...(!inPanel ? [{ label: data?.instances.find(instance => instance.id === id)?.pinned ? '取消置顶' : '置顶', icon: 'pin' as const, disabled: busy, action: () => void run(() => action('pin', id)) }] : []),
    { label: '隐藏组件', icon: 'eye', disabled: busy, action: () => void run(() => action('hide', id)) },
    ...(moveToGroup ? [{ label: '移动到分组', icon: 'moveToGroup' as const, placement: 'always' as const, disabled: busy, action: () => moveToGroup(id) }] : []),
    { label: '删除实例', icon: 'trash', placement: 'always', disabled: busy, action: () => remove(id) },
    ...(packageFor(data, id)?.id === 'local.souldesk.market' ? [{ label: '自选与警报', icon: 'detail' as const, placement: 'more' as const, disabled: busy, action: () => void run(() => action('detail', id)) }] : []),
  ];
}

function useEdgeVisual() {
  const [visual, setVisual] = useState<EdgeVisual>();
  useEffect(() => {
    if (!isTauri()) return;
    const off = listen<EdgeVisual>('host:panel-edge', event => setVisual(event.payload));
    return () => { void off.then(unlisten => unlisten(), () => {}); };
  }, []);
  return visual;
}

function PanelToggle({ visual, expanded, locked = false, onError }: {
  visual: EdgeVisual; expanded: boolean; locked?: boolean; onError: (message: string) => void;
}) {
  return <PanelEdge visual={visual} expanded={expanded} locked={locked} onError={onError}
    onHover={() => void action('edge-hover').catch(error => onError(String(error)))}
    onActivate={() => void action('edge-activate').catch(error => onError(String(error)))} />;
}

function EdgeWindow({ query }: { query: URLSearchParams }) {
  const [message, setMessage] = useState('');
  const visual = useEdgeVisual() ?? {
    style: readEdgeStyle(query.get('style')),
    position: { ...defaultEdge.position, side: query.get('side') === 'left' ? 'left' as const : 'right' as const },
  };
  return <><PanelToggle visual={visual} expanded={false} onError={setMessage} />
    {message && <span className="edge-error" role="alert" title={message}>!</span>}</>;
}

function DesktopWindow({ instance }: { instance: string }) {
  const host = useHostWindow('display');
  const { data, busy, message, setMessage, run } = host;
  const { requestRemove, removeDialog } = useInstanceRemoval(host);
  useAppTheme(data);
  return <main className="desktop-shell" data-widget-backdrop={data?.widgetBackdrop || undefined}>
    <WidgetSurface instance={instance} opacity={data?.instances.find(item => item.id === instance)?.opacity}
      run={run} items={surfaceActions(instance, data, busy, run, requestRemove)}
      notice={message && <p className="notice" role="status">{message}</p>} onError={setMessage}
      onDrag={e => { if (e.button === 0) void invoke('surface_pointer', { resize: false }).catch(error => setMessage(String(error))); }}
      onResize={e => { if (e.button === 0) void invoke('surface_pointer', { resize: true }).catch(error => setMessage(String(error))); }}>
      {isTauri() && <WidgetFrame instance={instance} packageVersion={widgetVersion(data, instance)} />}
    </WidgetSurface>
    {removeDialog}
  </main>;
}

function PanelWindow({ viewId }: { viewId: string | null }) {
  const host = useHostWindow('display');
  const { data, refresh, message, setMessage, busy, run } = host;
  const { requestRemove, resetRemoval, removeDialog } = useInstanceRemoval(host);
  const { widthRatio, tint, controls: panelControls } = usePanelPreferences(data, refresh, setMessage);
  const [movingGroup, setMovingGroup] = useState<string>();
  const [dropGroup, setDropGroup] = useState<string | null>();
  const [menu, setMenu] = useState(false);
  const [resizingPanel, setResizingPanel] = useState(false);
  useAppTheme(data);
  const activeEdge = useEdgeVisual() ?? {
    style: data?.panel?.edgeStyle ?? defaultEdge.style,
    position: data?.panel?.edge ?? defaultEdge.position,
  };
  const edgeSize = edgeStyles[activeEdge.style];
  const edgeOnLeft = activeEdge.position.side === 'left';
  const panelLocked = data?.panelLocked ?? false;
  const panelCycle = data?.panelCycle ?? 0;
  const hasData = !!data;
  const groups = data?.panelGroups ?? ungrouped;
  const panelInstances = data?.instances.filter(i => i.visible && i.location === 'panel' && (groups.membership[i.id] ?? null) === groups.active) ?? [];
  const changeGroup = (change: GroupChange, success = '') => run(() => invoke('manage_panel_group', { change }), success);
  const groupName = (id: string | null) => groups.groups.find(group => group.id === id)?.name ?? '未分组';
  const dropIntoGroup = (instance: string, group: string | null) =>
    changeGroup({ action: 'move', instance, group }, `已移到“${groupName(group)}”`);
  const moveGroupDialog = movingGroup && <MovePanelGroupDialog key={movingGroup} instance={movingGroup}
    name={packageFor(data, movingGroup)?.name ?? '组件'} state={groups} busy={busy}
    message={message.startsWith('操作失败：') ? message : ''} onChange={changeGroup} onClose={() => setMovingGroup(undefined)} />;
  const controls = (id: string) => surfaceActions(id, data, busy, run, requestRemove, instance => {
    setMessage('');
    setMovingGroup(instance);
  });
  const resizePanel = async () => {
    if (busy || resizingPanel) return;
    setResizingPanel(true);
    try { await run(() => action('resize-panel')); }
    finally { setResizingPanel(false); }
  };
  useLayoutEffect(() => {
    if (!panelCycle) return;
    resetRemoval();
    setMovingGroup(undefined);
    setDropGroup(undefined);
  }, [panelCycle, resetRemoval]);
  useLayoutEffect(() => {
    if (!viewId || !hasData) return;
    let current = true;
    void invoke('panel_view', { viewId, update: { event: 'ready' } })
      .catch(error => { if (current) setMessage(String(error)); });
    return () => { current = false; };
  }, [viewId, hasData, setMessage]);
  const savePanelScroll = useCallback((group: string | null, position: PanelScroll) => {
    if (viewId) void invoke('panel_view', { viewId, update: { event: 'scroll', group, position } })
      .catch(error => setMessage(String(error)));
  }, [viewId, setMessage]);
  return <main data-edge-side={activeEdge.position.side} data-widget-backdrop={data?.widgetBackdrop || undefined} className={`panel-shell${resizingPanel ? ' resizing-width' : ''}`} style={{ '--panel-tint': tint, '--edge-width': `${edgeSize.width}px`, '--edge-height': `${edgeSize.height}px`, '--edge-offset': activeEdge.position.offset } as React.CSSProperties}>
    <button className="panel-width-handle" role="separator" aria-orientation="vertical" aria-label="调整面板宽度" aria-valuemin={1} aria-valuemax={100} aria-valuenow={Math.round(widthRatio * 100)} title="拖动调整面板宽度；左右方向键微调" disabled={busy || !data} onPointerDown={e => { if (e.button === 0) { e.preventDefault(); void resizePanel(); } }} onKeyDown={e => { if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') { e.preventDefault(); if (!busy) void run(() => invoke('set_panel', { ratio: Math.max(.01, Math.min(1, widthRatio + ((e.key === 'ArrowLeft') !== edgeOnLeft ? .02 : -.02))) })); } }} />
    {resizingPanel && <output className="panel-width-output">{(widthRatio * 100).toFixed(0)}%</output>}
    <header className="panel-topbar">
      {data && <PanelGroups state={groups} instances={data.instances} busy={busy} message={message.startsWith('操作失败：') ? message : ''} onChange={changeGroup} dropGroup={dropGroup} />}
      <nav className="panel-tools" aria-label="面板操作">
        <button className="icon-button" title="管理组件" aria-label="管理组件" onClick={() => void run(() => action('show'))}><Icon name="grid" /></button>
        <button className="icon-button" title="面板设置" aria-label="面板设置" aria-expanded={menu} onClick={() => setMenu(!menu)}><Icon name="sliders" /></button>
        <button className="icon-button" title={panelLocked ? '解锁面板' : '锁定面板'} aria-label="锁定面板" aria-pressed={panelLocked} disabled={busy || !data} onClick={() => void run(() => action(panelLocked ? 'unlock-panel' : 'lock-panel'))}>
          <Icon name={panelLocked ? 'pin' : 'pinOff'} fill={panelLocked ? 'currentColor' : 'none'} />
        </button>
      </nav>
    </header>
    {!data?.panelLowered && <PanelToggle visual={activeEdge} expanded locked={panelLocked} onError={setMessage} />}{removeDialog}{moveGroupDialog}
    {menu && <aside className="panel-settings-popover">{panelControls}<button className="icon-button" title="关闭设置" aria-label="关闭设置" onClick={() => setMenu(false)}><Icon name="close" /></button></aside>}
    {message && <div className="panel-notice"><p className="notice" role="status">{message}</p></div>}
    <section id="panel-group-content" className="panel-group-content" role="tabpanel" aria-label={groupName(groups.active)}>
      {!data ? <div className="empty panel-empty" role="status">正在加载面板…</div> : panelInstances.length ? <PanelCanvas key={`${panelCycle}:${groups.active ?? ''}`} group={groups.active} instances={panelInstances} packages={data.packages} saved={data.panelLayouts} version={id => widgetVersion(data, id)} items={controls} run={run} onError={setMessage} position={data.panelScroll} onScrollPosition={savePanelScroll} enabled={!viewId || data.panelOpen} target={data.panelTarget} onGroupDropChange={setDropGroup} onMoveToGroup={dropIntoGroup} /> : <div className="empty panel-empty"><button className="icon-button" title="添加组件" aria-label="添加组件" onClick={() => void run(() => action('show'))}><Icon name="plus" width="28" height="28" /></button><p>{groups.active ? '这个分组还没有可见组件' : '从组件库添加到面板'}<br />可用组件工具栏的“移动到分组”按钮调整归属</p></div>}
    </section>
  </main>;
}

export function PresentationApp() {
  const query = new URLSearchParams(location.search);
  const desktop = query.get('instance');
  const detail = query.get('detail');
  const trial = query.get('trial');
  const edge = query.has('edge');
  const panel = query.has('panel');
  const surface = edge ? 'edge' : panel ? 'panel' : desktop ? 'desktop' : detail ? 'detail' : 'management';
  useLayoutEffect(() => { document.documentElement.dataset.surface = surface; }, [surface]);
  if (edge) return <EdgeWindow query={query} />;
  if (trial) return <WidgetFrame instance={trial} />;
  if (detail) return <DetailWindow instance={detail} initialPage={query.get('page') ?? 'quotes'} />;
  if (desktop) return <DesktopWindow instance={desktop} />;
  return <PanelWindow viewId={query.get('view')} />;
}
