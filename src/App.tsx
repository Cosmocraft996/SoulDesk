import { lazy, Suspense, useEffect, useLayoutEffect, useRef, useState, type DragEvent, type KeyboardEvent } from 'react';
import { isTauri } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { DatabaseBackup, Eye, EyeOff, LayoutGrid, Moon, PanelRight, Plus, Power, Scan, Layers } from 'lucide-react';
import { hostVersion } from './widget-version';
import lucideLicense from '../docs/licenses/lucide-0.563.0.txt?raw';
import { invoke } from './host';
import type { CatalogResponse } from './OfficialGallery';
import { WidgetBrowser, widgetCategory } from './WidgetBrowser';
import { heldShortcutModifiers, shortcutMainKey } from './shortcut-keys.ts';
import { Icon } from './Icon';
import { action, appThemes, useAppTheme, useHostWindow, useInstanceRemoval, usePanelPreferences, WidgetOpacity, type Package } from './HostWindow';
import { DesktopSettingsLink, isGridTab, SettingsGroup, SettingsLayout, SettingsRow, SettingsSwitch, settingsTab, type SettingsTab } from './SettingsLayout';

const OfficialGallery = lazy(() => import('./OfficialGallery').then(module => ({ default: module.OfficialGallery })));
const UpdateAllWidgets = lazy(() => import('./OfficialGallery').then(module => ({ default: module.UpdateAllWidgets })));
const DesktopGridSettings = lazy(() => import('./DesktopGridSettings').then(module => ({ default: module.DesktopGridSettings })));
const NotificationSettings = lazy(() => import('./NotificationSettings').then(module => ({ default: module.NotificationSettings })));
const NetworkSettings = lazy(() => import('./NetworkSettings').then(module => ({ default: module.NetworkSettings })));
const RuntimeStatus = lazy(() => import('./NetworkSettings').then(module => ({ default: module.RuntimeStatus })));
const BinanceAccountSettings = lazy(() => import('./BinanceAccountSettings').then(module => ({ default: module.BinanceAccountSettings })));
const UpdateSettings = lazy(() => import('./UpdateSettings').then(module => ({ default: module.UpdateSettings })));

function WidgetPackageImport({ disabled, onImport, onError }: {
  disabled: boolean;
  onImport: (file?: File) => Promise<boolean>;
  onError: (message: string) => void;
}) {
  const importing = useRef(false);
  const [dragOver, setDragOver] = useState(false);
  const importOnce = async (file?: File) => {
    if (disabled || importing.current) return;
    importing.current = true;
    try { await onImport(file); }
    finally { importing.current = false; }
  };
  const acceptDrag = (event: DragEvent<HTMLDivElement>) => {
    if (!event.dataTransfer.types.includes('Files')) return;
    event.preventDefault();
    const available = !disabled && !importing.current;
    event.dataTransfer.dropEffect = available ? 'copy' : 'none';
    setDragOver(available);
  };
  const drop = (event: DragEvent<HTMLDivElement>) => {
    event.preventDefault();
    setDragOver(false);
    if (disabled || importing.current) return;
    const files = event.dataTransfer.files;
    if (files.length !== 1 || !/\.zip$/i.test(files[0].name)) {
      onError('请一次拖入一个组件 ZIP 文件。');
      return;
    }
    const file = files[0];
    if (file.size > 20 * 1024 * 1024) {
      onError('组件 ZIP 超过 20 MiB。');
      return;
    }
    void importOnce(file);
  };
  return <div className="widget-import" role="group" aria-label="导入组件" data-drag-over={dragOver && !disabled || undefined}
    onDragEnter={acceptDrag} onDragOver={acceptDrag} onDrop={drop}
    onDragLeave={event => {
      if (!(event.relatedTarget instanceof Node && event.currentTarget.contains(event.relatedTarget))) setDragOver(false);
    }}>
    <span><Icon name="download" />把组件 ZIP 拖到这里</span>
    <button type="button" disabled={disabled} onClick={() => void importOnce()}>导入本地 ZIP</button>
  </div>;
}

export function App() {
  const query = new URLSearchParams(location.search);
  const host = useHostWindow('management');
  const { data, refresh, message, setMessage, busy, run } = host;
  const { requestRemove, removeDialog } = useInstanceRemoval(host);
  const { controls: panelControls } = usePanelPreferences(data, refresh, setMessage);
  const appTheme = useAppTheme(data);
  const widgetBackdrop = data?.widgetBackdrop === true;
  useLayoutEffect(() => { document.documentElement.dataset.surface = 'management'; }, []);
  const [focusedPackage, setFocusedPackage] = useState<string>();
  const [tab, setTab] = useState<SettingsTab>(() => query.has('notificationHistory') ? 'notifications' : settingsTab(query.get('tab')));
  const [notificationHistory, setNotificationHistory] = useState(() => {
    const id = query.get('notificationHistory');
    return id ? { id } : undefined;
  });
  const [localCatalog, setLocalCatalog] = useState<CatalogResponse['catalog']>(null);
  const [updatingAll, setUpdatingAll] = useState(false);
  const browsingLocal = tab === 'library' || tab === 'instances';
  useEffect(() => {
    if (!browsingLocal || !isTauri()) return;
    let current = true;
    void invoke<CatalogResponse>('official_catalog', { cachedOnly: true }).then(
      result => {
        const catalog = result?.catalog;
        if (current && catalog) {
          setLocalCatalog(previous => !previous || catalog.revision >= previous.revision ? catalog : previous);
        }
      },
      () => {},
    );
    return () => { current = false; };
  }, [browsingLocal]);
  const [shortcut, setShortcut] = useState<string>();
  const [shortcutModifiers, setShortcutModifiers] = useState('');
  const shortcutEnabled = data?.panelShortcutEnabled ?? true;
  const configuredShortcut = data?.diagnostics?.shortcut;
  const shortcutInput = shortcut ?? configuredShortcut ?? '';
  const shortcutUnavailable = shortcutEnabled && data?.panelShortcutRegistered === false;
  const canSaveShortcut = !!shortcutInput && !shortcutModifiers && (!!shortcut || shortcutUnavailable);
  const captureShortcut = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.code === 'Tab' && !event.ctrlKey && !event.altKey && !event.metaKey) return;
    if (event.nativeEvent.isComposing || event.key === 'Process') return;
    event.preventDefault();
    if (event.repeat) return;
    const modifiers = heldShortcutModifiers(event);
    if (!modifiers) {
      if (event.code === 'Escape') {
        setShortcut(undefined);
        event.currentTarget.blur();
      }
      return;
    }
    const key = shortcutMainKey(event);
    setShortcutModifiers(key ? '' : modifiers);
    if (key) setShortcut(modifiers + '+' + key);
  };
  useEffect(() => {
    if (!isTauri()) return;
    const nav = listen<string>('host:navigate', event => {
      setFocusedPackage(undefined);
      setTab(settingsTab(event.payload));
    });
    const notificationNav = listen<string>('host:notification-history', event => {
      setTab('notifications');
      setNotificationHistory({ id: event.payload });
    });
    return () => {
      for (const item of [nav, notificationNav]) void item.then(unlisten => unlisten(), () => {});
    };
  }, []);
  const notice = message && <p className="notice" role="status">{message}</p>;
  const importPackage = (file?: File) => run(
    async () => invoke<Package | null>('import_package', file ? await file.arrayBuffer() : undefined),
    result => result ? `已导入“${result.name}”` : '',
  );
  const managePackageInstances = (packageId: string) => {
    setFocusedPackage(packageId);
    setTab('instances');
  };
  const unregister = (packageId: string) =>
    void run(() => invoke('unregister_package', { packageId }), '已卸载组件');
  const catalogById = new Map(localCatalog?.widgets.map(entry => [entry.id, entry]));
  const localPackages = data?.packages.map(pkg => {
    const official = catalogById.get(pkg.id);
    return { ...pkg, category: widgetCategory(pkg.id, official?.category), summary: official?.summary };
  }) ?? [];
  const localById = new Map(localPackages.map(pkg => [pkg.id, pkg]));
  const managedInstances = data?.instances.filter(i => !focusedPackage || i.packageId === focusedPackage).map(instance => {
    const pkg = localById.get(instance.packageId);
    return { ...instance, pkg, name: pkg?.name ?? instance.packageId,
      category: pkg?.category ?? widgetCategory(instance.packageId, catalogById.get(instance.packageId)?.category),
      summary: pkg?.summary };
  }) ?? [];

  const navigate = (tab: SettingsTab) => { setFocusedPackage(undefined); setTab(tab); };
  return <main className="settings-shell"
    onDragOver={event => {
      if (!event.defaultPrevented) {
        event.preventDefault();
        event.dataTransfer.dropEffect = 'none';
      }
    }}
    onDrop={event => event.preventDefault()}
    onPointerDownCapture={e => {
      if (isTauri() && e.isPrimary && e.button === 0 && !(e.target instanceof Element && e.target.closest('[data-panel-toggle]'))) {
        void action('outside-panel').catch(error => setMessage(String(error)));
      }
    }}>
    <SettingsLayout tab={tab} onNavigate={navigate} version={data?.updates?.currentVersion ?? hostVersion} connected={!!data}
      notice={<>
        {!isTauri() && <p className="notice">网页仅供布局预览，桌面操作需在 SoulDesk 中运行。</p>}
        {notice}{data?.diagnostics?.error && <p role="alert" className="notice error">{data.diagnostics.error}</p>}
        {shortcutUnavailable && tab !== 'shortcuts' && <div className="notice error"><span role="alert">面板快捷键 {configuredShortcut} 未能注册。</span><button onClick={() => navigate('shortcuts')}>快捷键设置</button></div>}
        {data?.hiddenAll && (tab === 'gallery' || tab === 'library' || tab === 'instances') &&
          <div className="notice">所有组件当前隐藏。请先恢复显示，再添加或显示单个组件。<button disabled={busy} onClick={() => void run(() => action('restore-all'))}>恢复组件显示</button></div>}
      </>}>
      <Suspense fallback={<p className="muted" role="status">正在加载设置…</p>}>
      {isGridTab(tab) ? <DesktopGridSettings tab={tab} />
      : tab === 'status' ? <RuntimeStatus onNavigate={navigate} />
      : tab === 'gallery' ? <OfficialGallery packages={data?.packages ?? []}
        instances={data?.instances ?? []} unavailable={busy || !data} canAdd={!data?.hiddenAll}
        onAdd={packageId => void run(() => invoke('create_instance', { packageId }), '已添加到侧边面板')}
        onUninstall={unregister} onManage={managePackageInstances} onRefresh={refresh} />
      : tab === 'library' ? <><div className="heading"><p>新实例出现在侧边面板当前分组。同一种组件可以添加多份。</p>
        <div className="actions library-heading-actions">
          <button disabled={busy || !localPackages.length} onClick={() => setUpdatingAll(true)}>全部更新</button>
        </div>
      </div>
      <WidgetPackageImport disabled={busy || !data || updatingAll} onImport={importPackage} onError={setMessage} />
      {data && <WidgetBrowser items={localPackages}>
        {pkg => {
          const count = data.instances.filter(instance => instance.packageId === pkg.id).length;
          return <article className="package" key={pkg.id}>
            <div className="package-symbol" data-kind={pkg.id}><LayoutGrid aria-hidden /></div>
            <span className="badge">{pkg.category} · v{pkg.version}</span>
            <h2>{pkg.name}</h2>
            {pkg.summary && <p>{pkg.summary}</p>}
            <div className="package-actions">
              <button className="primary" disabled={busy || data.hiddenAll}
                onClick={() => void run(() => invoke('create_instance', { packageId: pkg.id }), '已添加到侧边面板')}><Plus aria-hidden />添加到面板</button>
              <small>{count} 个实例</small>
            </div>
            <div className="gallery-actions actions">
              {count ? <button disabled={busy} onClick={() => managePackageInstances(pkg.id)}>管理实例</button>
                : <button disabled={busy} onClick={() => unregister(pkg.id)}>卸载</button>}
            </div>
          </article>;
        }}
      </WidgetBrowser>}
      {data?.packages.length === 0 && <div className="empty"><h2>还没有组件</h2><p>从官方广场安装组件，或导入本地 ZIP。</p><button onClick={() => setTab('gallery')}>浏览官方广场</button></div>}
      <p className="muted">请从可信来源导入组件。部分联网组件需配置服务或登录。</p></> : tab === 'instances' ? <>
      {focusedPackage && <p className="notice">正在管理 {data?.packages.find(p => p.id === focusedPackage)?.name ?? '组件'} 的实例。
        <button onClick={() => setFocusedPackage(undefined)}>显示全部</button></p>}
      {data && !managedInstances.length && <div className="empty"><h2>{focusedPackage ? '这个组件还没有实例' : '桌面还很安静'}</h2><p>到组件库添加组件。</p><button onClick={() => setTab('library')}>浏览组件库</button></div>}
      {data && <WidgetBrowser key={focusedPackage ?? 'all-instances'} items={managedInstances} layout="list">
        {instance => {
          const { id, pkg, visible, pinned, name, category } = instance;
          const inPanel = instance.location === 'panel';
          const locationLocked = busy || data.hiddenAll;
          const layout = data.panelLayouts[id];
          const width = (inPanel ? layout?.width : undefined) ?? instance.width ?? pkg?.defaultSize.width;
          const height = (inPanel ? layout?.height : undefined) ?? instance.height ?? pkg?.defaultSize.height;
          return <article className="instance-row" key={id}>
            <span className="settings-item-icon"><LayoutGrid aria-hidden /></span><div className="instance-title">
              <h2>{name}</h2>
              <span className="badge">{category} · {inPanel ? '面板' : '桌面'} · {visible ? '已显示' : '已隐藏'}{pinned ? ' · 置顶' : ''}</span>
              <small>实例 {id.slice(0, 8)}{pkg && ' · v' + pkg.version}</small>
            </div>
            <div className="actions">
              <button disabled={locationLocked} onClick={() => void run(() => action(visible ? 'hide' : 'restore', id))}>{visible ? '隐藏' : '显示'}</button>
              <button disabled={locationLocked} onClick={() => void run(() => action(inPanel ? 'float' : 'embed', id))}>{inPanel ? '放回桌面' : '移入面板'}</button>
              {visible && !inPanel && <button disabled={locationLocked} onClick={() => void run(() => action('pin', id))}>{pinned ? '取消置顶' : '置顶'}</button>}
              {pkg?.id === 'local.souldesk.market' && <button disabled={locationLocked || !visible}
                onClick={() => void run(() => action('detail', id))}>自选与警报</button>}
            </div>
            <details>
              <summary>透明度、尺寸、排序与删除</summary>
              <WidgetOpacity instance={id} opacity={instance.opacity} run={run} />
              <form className="size-form" key={`${id}-${instance.location}-${layout?.width}-${layout?.height}-${instance.width}-${instance.height}`} onSubmit={event => {
                event.preventDefault();
                const form = new FormData(event.currentTarget);
                void run(() => invoke('manage_instance', {
                  instance: id, action: 'resize', width: Number(form.get('width')), height: Number(form.get('height')),
                }), '尺寸已保存');
              }}>
                <label>宽度<input name="width" type="number" min={pkg?.minSize.width} max={inPanel ? 16384 : 1600} defaultValue={width} required /></label>
                <label>高度<input name="height" type="number" min={pkg?.minSize.height} max={inPanel ? 16384 : 1200} defaultValue={height} required /></label>
                <button disabled={busy}>保存尺寸</button>
                <button type="button" disabled={busy || data.instances[0]?.id === id} onClick={() => {
                  const ids = data.instances.map(item => item.id);
                  const index = ids.indexOf(id);
                  [ids[index - 1], ids[index]] = [ids[index], ids[index - 1]];
                  void run(() => invoke('reorder_instances', { ids }));
                }}>列表前移</button>
                <button className="danger" type="button" disabled={busy} onClick={() => {
                  requestRemove(id);
                }}>删除实例</button>
              </form>
            </details>
          </article>;
        }}
      </WidgetBrowser>}</> : tab === 'general' ? <>
      <DesktopSettingsLink onClick={() => navigate('desktop')} />
      <SettingsGroup title="启动">
        <SettingsRow id="autostart" icon={Power} title="开机启动" description="登录 Windows 后自动运行 SoulDesk。">
          <SettingsSwitch label="开机启动" checked={data?.autostart === true} disabled={busy || data?.autostart == null}
            onChange={enabled => void run(() => invoke('set_autostart', { enabled }), '开机启动设置已保存')} />
        </SettingsRow>
        <SettingsRow id="silent-startup" icon={Moon} title="静默启动" description="启动时恢复组件与挂件，设置窗口和侧栏保持关闭。">
          <SettingsSwitch label="静默启动" checked={data?.silentStartup === true} disabled={busy || !data}
            onChange={silent => void run(() => invoke('set_autostart', { silent }), '静默启动设置已保存')} />
        </SettingsRow>
      </SettingsGroup>
      <SettingsGroup title="桌面可见性">
        <SettingsRow id="widget-visibility" icon={data?.hiddenAll ? EyeOff : Eye} title="组件显示"
          description={data?.hiddenAll ? '所有组件已隐藏。有效的价格警报继续运行。' : '可临时隐藏全部组件。有效的价格警报继续运行。'}>
          <button disabled={busy || !data} onClick={() => void run(() => action(data?.hiddenAll ? 'restore-all' : 'hide-all'))}>
            {data?.hiddenAll ? '恢复组件显示' : '隐藏全部'}
          </button>
        </SettingsRow>
        <SettingsRow id="side-panel-toggle" icon={PanelRight} title="组件侧栏" description="在屏幕边缘查看和使用已添加的组件。">
          <button data-panel-toggle disabled={busy || !data} onClick={() => void run(() => action('toggle'))}>
            {data?.panelOpen && !data.panelLowered ? '收起侧栏' : '打开侧栏'}
            {shortcutEnabled && data?.panelShortcutRegistered && <kbd>{configuredShortcut?.replace(/\bSuper\b/gi, 'Win')}</kbd>}
          </button>
        </SettingsRow>
      </SettingsGroup>
      </> : tab === 'appearance' ? <>
      <section id="app-theme" tabIndex={-1} className="settings-panel app-theme-settings">
        <fieldset className="app-theme-picker" disabled={!data}>
          <legend>应用主题</legend>
          <div className="app-theme-options">{appThemes.map(theme => <label className="app-theme-option" key={theme.id}>
            <span className="app-theme-sample" data-app-theme={theme.id} aria-hidden="true"><i /><i /><i /></span>
            <span className="app-theme-caption">
              <input type="radio" name="app-theme" value={theme.id} checked={appTheme === theme.id} aria-disabled={busy} onChange={() => {
                if (!busy) void run(() => invoke('window_action', { action: 'set-app-theme', theme: theme.id }));
              }} />
              <span>{theme.name}</span><small>{theme.tone}</small>
            </span>
          </label>)}</div>
        </fieldset>
        <p className="muted">应用于设置窗口、侧栏和桌面组件的宿主工具栏。</p>
      </section>
      <SettingsGroup title="组件外观">
        <SettingsRow id="widget-backdrop" icon={Layers} title="宿主衬底" description="为普通组件的透明区域铺上半透明主题底色。">
          <SettingsSwitch label="显示宿主衬底" checked={widgetBackdrop} disabled={busy || !data}
            onChange={enabled => void run(() => action(enabled ? 'enable-widget-backdrop' : 'disable-widget-backdrop'))} />
        </SettingsRow>
      </SettingsGroup>
      </> : tab === 'desktop' ? <>
      <section className="settings-panel" id="panel-preferences" tabIndex={-1}>
        <h2>侧栏行为</h2>
        <p>未锁定时，移出侧栏或失焦 3 秒后收起，点击外部立即收起。锁定时，点击外部会置底，点击挂件切换置顶和置底。</p>
        {panelControls}
      </section>
      <SettingsGroup title="桌面组件">
        <SettingsRow id="repair-windows" icon={Scan} title="找回屏幕外组件" description="将屏幕外的组件移回可操作的位置。">
          <button disabled={busy || !data} onClick={() => void run(() => action('repair'), '已校正可达位置')}>找回组件</button>
        </SettingsRow>
      </SettingsGroup>
      </> : tab === 'shortcuts' || tab === 'notifications' ? <>
      {tab === 'shortcuts' && <section className="settings-panel" id="panel-shortcuts" tabIndex={-1}>
        <h2>侧栏快捷键</h2>
        {shortcutUnavailable && <p role="alert" className="notice error">面板快捷键 {configuredShortcut} 未能注册。可更换键位，或释放原键后重新保存。</p>}
        <label className="check"><input type="checkbox" checked={shortcutEnabled} disabled={busy || !data} onChange={e => { const enabled = e.target.checked; void run(() => invoke('set_shortcut', { enabled }), '快捷键设置已保存'); }} />启用面板快捷键</label>
        <div className="setting-row">
          <label htmlFor="shortcut">开关辅助面板<small id="shortcut-help">点击输入框，按住 Ctrl、Alt、Shift 或 Win，再按一个主键。按 Esc 取消。当前键位 {configuredShortcut?.replace(/\bSuper\b/gi, 'Win') ?? '—'}</small></label>
          <input id="shortcut" className="shortcut-capture" aria-describedby="shortcut-help" readOnly
            disabled={busy || !data} value={(shortcutModifiers ? shortcutModifiers + '+…' : shortcutInput).replace(/\bSuper\b/gi, 'Win')}
            onKeyDown={captureShortcut} onKeyUp={event => { if (shortcutModifiers) setShortcutModifiers(heldShortcutModifiers(event)); }}
            onBlur={() => setShortcutModifiers('')} />
          <button disabled={busy || !data || !canSaveShortcut} onClick={() => void run(
            () => invoke('set_shortcut', { value: shortcutInput }), '快捷键已保存',
          ).then(saved => { if (saved) setShortcut(undefined); })}>保存</button>
        </div>
      </section>}
      <NotificationSettings shortcutsOnly={tab === 'shortcuts'} historyRequest={notificationHistory} />
      </> : tab === 'data' ? <>
      <BinanceAccountSettings />
      <NetworkSettings />
      <section className="settings-panel" id="local-data" tabIndex={-1}>
        <h2>本地数据与诊断</h2>
        <p>数据目录：{data?.diagnostics?.dataRoot ?? '未连接'}</p>
        <p>{data?.diagnostics?.views ?? 0} 个宿主窗口 · {data?.diagnostics?.sessions ?? 0} 个组件会话。</p>
        <div className="actions">
          <button disabled={busy || !data} onClick={() => void run(() => invoke('schedule_test', { notification: true, sound: false, delay: 3 }), '已安排通知测试')}>测试通知</button>
          <button disabled={busy || !data} onClick={() => void run(() => invoke('schedule_test', { notification: false, sound: true, delay: 3 }), '已安排声音测试')}>测试声音</button>
        </div>
      </section>
      <SettingsGroup title="数据备份">
        <SettingsRow id="backup" icon={DatabaseBackup} title="本地数据备份" description="备份并校验设置、组件实例、自选和警报等数据库内容。组件安装文件和桌面格子需另行保留。">
          <button disabled={busy || !data}
            onClick={() => void run(() => invoke<string>('business_settings', { action: 'backup' }), path => `备份已校验：${path}`)}>创建备份</button>
        </SettingsRow>
        <SettingsRow icon={Layers} title="格子布局快照" description="单独保存或导出格子的位置、外观和文件引用。原文件仍留在原处。">
          <button onClick={() => navigate('grid-extras')}>管理布局快照</button>
        </SettingsRow>
      </SettingsGroup>
      </> : <>
      <div id="app-updates" tabIndex={-1}><UpdateSettings state={data?.updates} refresh={refresh} /></div>
      <section className="settings-panel" id="licenses" tabIndex={-1}>
        <h2>开源许可</h2>
        <details><summary>Lucide 图标及许可</summary><pre className="settings-license">{lucideLicense}</pre></details>
      </section>
      </>}
      {updatingAll && <UpdateAllWidgets packages={data?.packages ?? []} onCatalog={setLocalCatalog}
        onClose={() => setUpdatingAll(false)} onInstalled={refresh} />}
      {removeDialog}
      </Suspense>
    </SettingsLayout>
  </main>;
}
