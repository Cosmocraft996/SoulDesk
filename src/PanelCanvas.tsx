import { useEffect, useEffectEvent, useLayoutEffect, useRef, useState, type PointerEvent } from 'react';
import { listen } from '@tauri-apps/api/event';
import { invoke } from './host';
import { panelGroupDropAt, scrollGroupTabs } from './PanelGroups';
import { WidgetFrame } from './WidgetFrame';
import type { RunAction } from './HostWindow';
import { WidgetSurface, type SurfaceAction } from './WidgetSurface';
import { changeLayout, initialLayouts, initialPanelCards, panelLoadMargin, panelPadding, type PanelLayout, type PanelWidget, type PanelPackage, type SnapEdge, type SnapMatch } from './panel-layout';

export interface PanelScroll { left: number; top: number }

interface PanelDrag {
  id: string;
  pointer: number;
  x: number;
  y: number;
  scroll: number;
  resize: boolean;
  start: PanelLayout;
  current: PanelLayout;
  previousDraft?: PanelLayout;
  groupScrollFrame?: number;
}

function stopGroupScroll(drag: PanelDrag) {
  if (drag.groupScrollFrame === undefined) return;
  window.cancelAnimationFrame(drag.groupScrollFrame);
  drag.groupScrollFrame = undefined;
}

export function PanelCanvas({ group, instances, packages, saved, version, items, run, onError, position, onScrollPosition, enabled = true, target, onGroupDropChange, onMoveToGroup }: {
  group: string | null;
  instances: (PanelWidget & { opacity: number })[]; packages: PanelPackage[]; saved: Record<string, PanelLayout>;
  run: RunAction;
  version: (id: string) => string | undefined;
  items: (id: string) => SurfaceAction[];
  onError: (message: string) => void;
  position?: PanelScroll;
  onScrollPosition?: (group: string | null, position: PanelScroll) => void;
  enabled?: boolean;
  target?: string | null;
  onGroupDropChange?: (group: string | null | undefined) => void;
  onMoveToGroup?: (instance: string, group: string | null) => Promise<boolean>;
}) {
  const viewport = useRef<HTMLDivElement>(null);
  const [measuredWidth, setMeasuredWidth] = useState<number>();
  const [viewportHeight, setViewportHeight] = useState(0);
  const available = measuredWidth ?? 400;
  const [loaded, setLoaded] = useState(() => new Set<string>());
  const lastScroll = useRef<PanelScroll | undefined>(undefined);
  const seededViewport = useRef(false);
  const [draft, setDraft] = useState<Record<string, PanelLayout>>({});
  const [active, setActive] = useState<string>();
  const [saving, setSaving] = useState<string>();
  const [front, setFront] = useState<string>();
  const [snapEdges, setSnapEdges] = useState<Record<string, SnapEdge[]>>({});
  const drag = useRef<PanelDrag | null>(null);
  const layouts = initialLayouts(instances, packages, { ...saved, ...draft }, available);
  useLayoutEffect(() => {
    const node = viewport.current;
    if (!node) return;
    const measure = () => {
      setMeasuredWidth(Math.max(0, node.clientWidth - panelPadding * 2));
      setViewportHeight(node.clientHeight);
    };
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    measure();
    return () => observer.disconnect();
  }, []);
  useLayoutEffect(() => {
    const node = viewport.current;
    if (!node || measuredWidth === undefined || lastScroll.current) return;
    node.scrollLeft = position?.left ?? 0;
    node.scrollTop = position?.top ?? 0;
    lastScroll.current = { left: node.scrollLeft, top: node.scrollTop };
  }, [measuredWidth, position]);
  useLayoutEffect(() => {
    const node = viewport.current;
    if (seededViewport.current || !enabled || !node || !lastScroll.current || !node.clientWidth || !node.clientHeight) return;
    seededViewport.current = true;
    const visible = initialPanelCards(layouts, {
      x: node.scrollLeft, y: node.scrollTop, width: node.clientWidth, height: node.clientHeight,
    });
    if (visible.length) setLoaded(current => new Set([...current, ...visible]));
  }, [enabled, layouts, viewportHeight]);
  useEffect(() => {
    const node = viewport.current;
    if (!enabled || !node || measuredWidth === undefined) return;
    const observer = new IntersectionObserver(entries => {
      const visible: string[] = [];
      for (const entry of entries) {
        const id = (entry.target as HTMLElement).dataset.panelInstance;
        if (entry.isIntersecting && id) {
          observer.unobserve(entry.target);
          visible.push(id);
        }
      }
      if (visible.length) setLoaded(current => new Set([...current, ...visible]));
    }, { root: node, rootMargin: `${panelLoadMargin}px` });
    for (const card of node.querySelectorAll<HTMLElement>('[data-panel-instance]')) {
      observer.observe(card);
    }
    return () => observer.disconnect();
  }, [enabled, measuredWidth, instances]);
  useEffect(() => {
    if (enabled && target) setLoaded(current => current.has(target) ? current : new Set([...current, target]));
  }, [enabled, target]);
  useEffect(() => {
    const subscription = listen<string>('host:reveal-instance', ({ payload }) => {
      const cards = viewport.current?.querySelectorAll<HTMLElement>('[data-panel-instance]');
      const card = cards && Array.from(cards).find(node => node.dataset.panelInstance === payload);
      if (card) {
        setFront(payload);
        card.scrollIntoView({ block: 'nearest', inline: 'nearest' });
      }
    });
    return () => { void subscription.then(unlisten => unlisten()); };
  }, []);
  useEffect(() => {
    if (drag.current || saving) return;
    // 等待后台快照确认，避免松手后短暂跳回旧位置；失败时由保存分支撤销临时布局。
    setDraft(current => {
      const pending = Object.fromEntries(Object.entries(current).filter(([id, g]) => instances.some(i => i.id === id) && !['x', 'y', 'width', 'height'].every(key => saved[id]?.[key as keyof PanelLayout] === g[key as keyof PanelLayout])));
      return Object.keys(pending).length === Object.keys(current).length ? current : pending;
    });
  }, [saved, instances, saving]);
  const endDrag = (state: PanelDrag) => {
    stopGroupScroll(state);
    drag.current = null;
    setActive(undefined);
    setSnapEdges({});
    onGroupDropChange?.(undefined);
  };
  const restoreDraft = ({ id, previousDraft }: PanelDrag) => setDraft(current => {
    if (previousDraft) return { ...current, [id]: previousDraft };
    if (!(id in current)) return current;
    const next = { ...current };
    delete next[id];
    return next;
  });
  const cancelDrag = useEffectEvent(() => {
    const state = drag.current;
    if (!state) return;
    endDrag(state);
    restoreDraft(state);
  });
  useEffect(() => {
    const onBlur = () => cancelDrag();
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape' && drag.current) {
        event.preventDefault();
        cancelDrag();
      }
    };
    window.addEventListener('blur', onBlur);
    window.addEventListener('keydown', onKeyDown, true);
    return () => {
      window.removeEventListener('blur', onBlur);
      window.removeEventListener('keydown', onKeyDown, true);
      if (drag.current) stopGroupScroll(drag.current);
      onGroupDropChange?.(undefined);
    };
  }, [onGroupDropChange]);
  const begin = (event: PointerEvent<HTMLButtonElement>, id: string, resize: boolean) => {
    if (event.button !== 0 || drag.current || saving) return;
    event.preventDefault();
    const target = event.currentTarget, pointer = event.pointerId;
    const start = layouts[id];
    if (!start) return;
    target.setPointerCapture(pointer);
    drag.current = {
      id, pointer, x: event.clientX, y: event.clientY, scroll: viewport.current?.scrollTop ?? 0,
      resize, start, current: start, previousDraft: draft[id],
    };
    setFront(id);
    setActive(id);
  };
  const updateGroupDrop = (state: PanelDrag, x: number, y: number) => {
    const hit = panelGroupDropAt(x, y);
    onGroupDropChange?.(hit?.group === group ? undefined : hit?.group);
    if (hit && scrollGroupTabs(hit.strip, x)) {
      state.groupScrollFrame = window.requestAnimationFrame(() => {
        state.groupScrollFrame = undefined;
        if (drag.current === state) updateGroupDrop(state, x, y);
      });
    }
    return hit;
  };
  const move = (event: PointerEvent) => {
    const state = drag.current;
    if (!state || state.pointer !== event.pointerId) return;
    stopGroupScroll(state);
    if (onMoveToGroup && !state.resize && updateGroupDrop(state, event.clientX, event.clientY)) {
      setSnapEdges(current => Object.keys(current).length ? {} : current);
      return;
    }
    const pack = packages.find(p => p.id === instances.find(i => i.id === state.id)?.packageId);
    if (!pack) return;
    const dy = event.clientY - state.y + (viewport.current?.scrollTop ?? 0) - state.scroll;
    const node = viewport.current;
    const peers = Object.entries(layouts).filter(([id]) => id !== state.id);
    const matches: SnapMatch[] = [];
    state.current = changeLayout(state.start, event.clientX - state.x, dy, state.resize, available, pack.minSize,
      peers.map(([, layout]) => layout),
      node ? { top: node.scrollTop, bottom: node.scrollTop + Math.max(0, node.clientHeight - 24) } : undefined, matches);
    const edges: Record<string, SnapEdge[]> = {};
    for (const match of matches) {
      (edges[state.id] ??= []).push(match.edge);
      if (match.peer !== undefined) (edges[peers[match.peer][0]] ??= []).push(match.peerEdge);
    }
    setSnapEdges(edges);
    setDraft(current => ({ ...current, [state.id]: state.current }));
  };
  const finish = async (event: PointerEvent, canceled = false) => {
    const state = drag.current;
    if (!state || state.pointer !== event.pointerId) return;
    endDrag(state);
    if (canceled) {
      restoreDraft(state);
      return;
    }
    const drop = onMoveToGroup && !state.resize ? panelGroupDropAt(event.clientX, event.clientY) : undefined;
    if (drop) {
      restoreDraft(state);
      if (drop.group === undefined || drop.group === group) return;
    }
    setSaving(state.id);
    try {
      if (drop?.group !== undefined) {
        await onMoveToGroup?.(state.id, drop.group);
      } else {
        setDraft(current => ({ ...current, [state.id]: state.current }));
        await invoke('save_panel_layout', { instance: state.id, layout: state.current });
      }
    } catch (error) {
      restoreDraft(state);
      onError(`${drop ? '移动组件失败' : '布局保存失败'}：${String(error)}`);
    } finally { setSaving(undefined); }
  };
  const values = Object.values(layouts);
  const height = Math.max(180, ...values.map(g => g.y + g.height + 12)) + viewportHeight * 0.5;
  const width = Math.max(available, ...values.map(g => g.x + g.width));
  return <div ref={viewport} className={`panel-scroll${active ? ' manipulating' : ''}`} onScroll={event => {
    const prev = lastScroll.current;
    const { scrollLeft: left, scrollTop: top } = event.currentTarget;
    if (prev && (prev.left !== left || prev.top !== top)) {
      lastScroll.current = { left, top };
      onScrollPosition?.(group, { left, top });
    }
  }} onPointerMove={move} onPointerUp={event => void finish(event)} onPointerCancel={event => void finish(event, true)} onLostPointerCapture={event => void finish(event, true)}>
    <div className="panel-canvas" style={{ height, width }}>
      {instances.map(instance => { const g = layouts[instance.id]; return g && <article className="panel-widget" key={instance.id} data-panel-instance={instance.id} onPointerDownCapture={() => setFront(instance.id)} style={{ left: g.x, top: g.y, width: g.width, height: g.height, zIndex: front === instance.id ? 2 : 1 }}>
        <WidgetSurface instance={instance.id} opacity={instance.opacity} run={run} inPanel snapEdges={snapEdges[instance.id]} items={items(instance.id)} onError={onError} onDrag={event => void begin(event, instance.id, false)} onResize={event => void begin(event, instance.id, true)}>
          {enabled && (loaded.has(instance.id) || target === instance.id) ? <WidgetFrame key={version(instance.id)} instance={instance.id} /> : <div className="frame-wrap"><div className="frame-message">等待加载…</div></div>}
        </WidgetSurface>
      </article>; })}
    </div>
  </div>;
}
