import { useEffect, useRef, useState, type ReactNode } from 'react';
import { isTauri } from '@tauri-apps/api/core';
import { Folder, Grid2X2, SlidersHorizontal } from 'lucide-react';
import catalog from 'virtual:desktop-grid-settings';
import { invoke } from './host';
import { gridPages, SettingsGroup, SettingsRow, SettingsSwitch, type GridTab } from './SettingsLayout';

type Preference = {
  Row: string; Key: string; Kind: string; Values: string[] | null; Labels: string[] | null;
  Min: number; Max: number; Step: number;
};
type GridFileTab = {
  Id: string; Name: string; Mapped: boolean; List: boolean; IconSize: number | null;
  Sort: string; FolderOpen: string | null; AutoStack: boolean | null; Artwork: Record<string, string>;
};
type GridBox = {
  OpacityOverride: number | null;
  Id: string; Name: string; Active: string | null; Hidden: boolean; DisplayMode: string;
  BoundMonitor: string | null; LocksPosition: boolean; LocksSize: boolean; ExpansionDirection: string | null;
  CapsuleWidth: number | null; GroupNavigation: string | null; GroupTitleDisplay: string | null;
  GroupWheel: boolean | null; GroupHover: boolean | null; Tabs: GridFileTab[];
};
type GridState = {
  SnapshotTime: string | null;
  NeedsRecovery: boolean; RecoveryBlocked: string | null;
  RecoveryBackupTime: string | null; RecoverySnapshotTime: string | null;
  Active: boolean; CanEnable: boolean; Status: string; Hotkey: boolean; Isolated: boolean; CanUndo: boolean;
  AutoSort: boolean; IncludePublic: boolean; SearchIndexed: boolean; EverythingCli: string | null;
  DefaultCollapseMode: string; CapsuleBar: string | null; CapsuleSpacing: number; CoordinatedMove: boolean;
  NewWidgetMonitor: string | null; StackRuleCount: number; Preferences: Record<string, string>;
  PreferenceRows: Preference[]; Displays: { Id: string; Name: string }[]; Boxes: GridBox[];
};
type Request = { Action: 'read' | 'setting' | 'box' | 'enabled' | 'command'; Key?: string; Value?: string | null; Box?: string; Tab?: string };
type Row = (typeof catalog.Pages)[string]['Rows'][number];
type Options = ReadonlyArray<readonly [string, string]>;

// 与 WinUI 格子默认设置对应。这里只在布局文件未存储相应覆盖值时显示默认值。
const defaults: Record<string, string> = {
  Theme: 'System', AccentColorMode: 'System', CustomAccentColor: '#0078D4',
  ShowFileExtensions: 'false', HideShortcutExtensionWhenShowingFileExtensions: 'true',
  ShowImageFilesAsIcons: 'false', HideShortcutArrowOverlay: 'true', ShowListItemDetails: 'false',
  ShowFileItemPathTooltips: 'true', FileNameWidthScale: '0.36', FileNameLineCount: '2', FileWidgetFolderOpenBehavior: 'Explorer',
  FileStackOpenMode: 'Inline', FileStackPopoverLayout: 'Grid3', FileStackPopoverStyle: 'Neutral',
  FileStackAutoStacking: 'false', FileStackThreshold: '3', FileStackGroupBy: 'Kind',
  FileStackUnmatchedBehavior: 'KeepLoose', FileStackOrderBy: 'Widget',
  WidgetCompactWidthMode: 'Aligned', WidgetCompactExpansionDirection: 'Down', WidgetCompactContentMode: 'Smart',
  WidgetCapsuleBarPlacement: 'Floating', WidgetCompactExpandDelayMs: '100', WidgetCompactCollapseDelayMs: '200',
  WidgetCompactAnimationEffect: 'Slow', WidgetCompactAnimationDurationMs: '360', WidgetCompactHideSensitiveContent: 'false',
  WidgetGroupDefaultNavigationStyle: 'Tabs', WidgetGroupDefaultTitleDisplayMode: 'IconAndText',
  WidgetGroupSwitchAnimationStyle: 'Auto', WidgetGroupWheelSwitchEnabled: 'true', WidgetGroupHoverSwitchEnabled: 'false',
  ResizeSnapEnabled: 'true', WidgetSnapSpacing: '5', DoubleClickToOpen: 'true', ShowHoverButtons: 'true',
  WidgetMaterialType: 'Mica', WidgetOpacity: '0.9', WidgetMaterialIntensity: '0.65', WidgetForegroundMode: 'FollowTheme',
  WidgetForegroundColor: '#F5F5F5', WidgetTextShadowEnabled: 'false', WidgetBackgroundMode: 'Material',
  WidgetBackgroundUnifiedFit: 'Fill', WidgetBackgroundDim: '35', WidgetBorderColorMode: 'Neutral',
  WidgetBorderStyle: 'Thin', WidgetCornerPreference: 'Round', LayoutDensity: 'Standard', LayoutDensityScale: '0.56',
  TextSize: '11.5', IconSize: '30', HorizontalSpacingScale: '0.40', VerticalSpacingScale: '0.60',
  WidgetTitleIconMode: 'Color', InteractiveWidgetChromeMode: 'Standard', DefaultWidgetWidth: '324', AutoSortDelaySeconds: '4',
};
const densityKeys = ['IconSize', 'TextSize', 'LayoutDensityScale', 'HorizontalSpacingScale', 'VerticalSpacingScale', 'FileNameWidthScale'];
const densities: Record<string, string[]> = {
  Compact: ['26', '10.5', '0.20', '0.20', '0.28', '0.30'],
  Standard: densityKeys.map(key => defaults[key]),
  Relaxed: ['36', '13', '0.84', '0.68', '0.82', '0.50'],
};
const hoverPresets = { Sensitive: ['100', '200'], Balanced: ['360', '620'], PreventAccidental: ['620', '900'] };
const collapseOptions: Options = [['Smart', '悬停自动展开'], ['Click', '单击展开'], ['Expanded', '始终展开']];
const inheritedSwitch: Options = [['', '跟随全局'], ['true', '开启'], ['false', '关闭']];

function preferenceValue(prefs: GridState['Preferences'], key: string): string {
  if (key === 'CompactHoverResponse') {
    if (prefs.CompactHoverResponse === 'Custom') return 'Custom';
    const pair = [preferenceValue(prefs, 'WidgetCompactExpandDelayMs'), preferenceValue(prefs, 'WidgetCompactCollapseDelayMs')];
    return Object.entries(hoverPresets).find(([, preset]) => preset.every((value, index) => value === pair[index]))?.[0] ?? 'Custom';
  }
  const delay = ['WidgetCompactExpandDelayMs', 'WidgetCompactCollapseDelayMs'].indexOf(key);
  const preset = hoverPresets[prefs.CompactHoverResponse as keyof typeof hoverPresets];
  const density = densities[prefs.LayoutDensity]?.[densityKeys.indexOf(key)];
  return prefs[key] ?? (delay >= 0 ? preset?.[delay] : density) ?? defaults[key] ?? '';
}

// 已在当前分类有操作入口的目录项只显示一次。
const integratedRows = new Set([
  'Settings.TrayIcon.Title', 'Settings.Capsule.Direction.Title', 'Settings.Displays.Title',
  'Settings.AutoStart.Title', 'Settings.SilentStartup.Title', 'Settings.Performance.Title',
  'Settings.FileStacks.Custom.Rules.Title', 'DesktopOrganization.Settings.Title', 'DesktopOrganization.OneClick.Action',
  'DesktopOrganization.Notification.Undo', 'DesktopOrganization.Auto.SetupTitle', 'DesktopOrganization.Rule.Enable.Title',
  'DesktopOrganization.Rule.Extensions',
]);

function NumberEditor({ label, value, min, max, step, disabled, save }: {
  label: string; value: string; min: number; max: number; step: number; disabled: boolean; save: (value: string) => void;
}) {
  return <input key={value} type="number" aria-label={label} defaultValue={value}
    min={min} max={max} step={step} disabled={disabled} onKeyDown={event => {
      if (event.key === 'Enter') event.currentTarget.blur();
    }} onBlur={event => {
      const input = event.currentTarget;
      if (!input.value || input.valueAsNumber < min || input.valueAsNumber > max) input.value = value;
      else if (Number(value) !== input.valueAsNumber) {
        const next = input.valueAsNumber.toString();
        input.value = value;
        save(next);
      }
    }} />;
}

export function DesktopGridSettings({ tab, onComponents }: { tab: GridTab; onComponents: () => void }) {
  const [state, setState] = useState<GridState>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [boxId, setBoxId] = useState('');
  const [fileTabId, setFileTabId] = useState('');
  const [pending, setPending] = useState<{ action: 'save' | 'restore'; stamp: string } | null>(null);
  const [repair, setRepair] = useState<{ key: string; stamp: string }>();
  const snapshotAction = pending && pending.stamp === state?.SnapshotTime ? pending.action : null;
  const queue = useRef(Promise.resolve());
  const reading = useRef(false);
  const changing = useRef(false);
  const mounted = useRef(false);
  const inHost = isTauri();

  async function run(request: Request, quiet = false) {
    if (!inHost || changing.current || (quiet && reading.current)) return;
    if (quiet) reading.current = true;
    else {
      changing.current = true;
      setBusy(true);
      setError('');
    }
    queue.current = queue.current.then(async () => {
      try {
        const next = await invoke<GridState>('desktop_grid_settings', { request });
        if (mounted.current) setState(next);
      } catch (reason) {
        if (mounted.current && (!quiet || !state)) setError(String(reason));
      } finally {
        if (quiet) reading.current = false;
        else {
          changing.current = false;
          if (mounted.current) setBusy(false);
        }
      }
    });
    await queue.current;
  }

  useEffect(() => {
    mounted.current = true;
    setPending(null);
    setRepair(undefined);
    const read = () => { void run({ Action: 'read' }, true); };
    read();
    window.addEventListener('focus', read);
    const interval = window.setInterval(() => {
      if (tab === 'grid-general' && document.visibilityState === 'visible' && document.hasFocus()) read();
    }, 1400);
    return () => {
      mounted.current = false;
      window.removeEventListener('focus', read);
      window.clearInterval(interval);
    };
  }, [tab]);

  const disabled = !state || busy;
  if (state?.NeedsRecovery) {
    const source = (title: string, key: string, stamp: string | null) => {
      if (!stamp) return null;
      const confirming = repair?.key === key && repair.stamp === stamp;
      return <SettingsRow title={title} description={new Date(stamp).toLocaleString()} icon={Folder}>
        {confirming ? <>
          <button type="button" disabled={busy} onClick={() => setRepair(undefined)}>取消</button>
          <button type="button" disabled={busy} onClick={() => {
            setRepair(undefined);
            void run({ Action: 'command', Key: key, Value: stamp });
          }}>确认恢复布局</button>
        </> : <button type="button" disabled={busy} onClick={() => setRepair({ key, stamp })}>使用{title}</button>}
      </SettingsRow>;
    };
    return <div className="desktop-grid-settings">
      <SettingsGroup title="无法读取格子布局" id="grid-status">
        <SettingsRow title="格子已暂停" icon={Grid2X2}
          description={state.RecoveryBlocked || '恢复会保留损坏的原件，不移动桌面文件。自动整理、公共桌面和搜索来源需要重新开启。'}>
          <button type="button" disabled={busy} onClick={() => {
            setRepair(undefined);
            void run({ Action: 'command', Key: 'layout-reload' });
          }}>重新读取布局</button>
        </SettingsRow>
        {source('自动备份', 'layout-recover-backup', state.RecoveryBackupTime)}
        {source('本机快照', 'layout-recover-snapshot', state.RecoverySnapshotTime)}
        {!state.RecoveryBlocked && !state.RecoveryBackupTime && !state.RecoverySnapshotTime &&
          <p className="notice" role="status">没有通过校验的备份。请保留原文件，修复布局后重新读取。</p>}
      </SettingsGroup>
      {error && <p className="notice error" role="alert">{error}</p>}
    </div>;
  }
  const setting = (Key: string, Value: string | null) => { void run({ Action: 'setting', Key, Value }); };
  const command = (Key: string) => { void run({ Action: 'command', Key }); };
  const box = state?.Boxes.find(item => item.Id === boxId) ?? state?.Boxes[0];
  const fileTab = box?.Tabs.find(item => item.Id === fileTabId) ?? box?.Tabs.find(item => item.Id === box.Active) ?? box?.Tabs[0];
  const boxAction = (Action: 'box' | 'command', Key: string, Value?: string | null) => {
    if (box && fileTab) void run({ Action, Key, Value, Box: box.Id, Tab: fileTab.Id });
  };
  const row = (title: string, children: ReactNode, description?: string) =>
    <SettingsRow title={title} icon={SlidersHorizontal} description={description}>{children}</SettingsRow>;
  const select = (label: string, value: string, options: Options, save: (value: string) => void, blocked = disabled) =>
    <select aria-label={label} value={value} disabled={blocked} onChange={event => save(event.target.value)}>
      {options.map(([key, text]) => <option key={key} value={key}>{text}</option>)}
    </select>;
  const toggle = (label: string, checked: boolean, save: (value: string) => void, blocked = disabled) =>
    <SettingsSwitch label={label} checked={checked} disabled={blocked} onChange={value => save(String(value))} />;
  const button = (label: string, key: string, blocked = disabled) =>
    <button type="button" disabled={blocked} onClick={() => command(key)}>{label}</button>;
  const monitorOptions: Options = state?.Displays.map(display => [display.Id, display.Name]) ?? [];
  const numeric = (label: string, value: string, min: number, max: number, step: number, save: (value: string) => void) =>
    <NumberEditor label={label} value={value} min={min} max={max} step={step} disabled={disabled} save={save} />;
  const readPreference = (key: string) => preferenceValue(state?.Preferences ?? {}, key);
  const globalOpacity = Math.round(Number(readPreference('WidgetOpacity')) * 100);
  const capsuleOverrides = state?.Boxes.filter(box =>
    box.DisplayMode !== 'System' || box.ExpansionDirection !== null || box.CapsuleWidth !== null).length ?? 0;

  function editorFor(item: Row): ReactNode {
    const option = state?.PreferenceRows.find(option => option.Row === item.Key);
    if (option) {
      const value = readPreference(option.Key);
      const save = (value: string) => setting(option.Key, value);
      if (option.Values) return select(item.Title, value, option.Values.map((key, index) => [key, option.Labels?.[index] ?? key]), save);
      if (option.Kind === 'toggle') return toggle(item.Title, value === 'true', save);
      if (option.Kind === 'color') return <input type="color" aria-label={item.Title} defaultValue={value}
        key={value} disabled={disabled} onBlur={event => {
          const chosen = event.currentTarget.value;
          if (chosen.toLowerCase() !== value.toLowerCase()) {
            event.currentTarget.value = value;
            save(chosen);
          }
        }} />;
      return numeric(item.Title, value, option.Min, option.Max, option.Step, save);
    }
    switch (item.Key) {
      case 'Settings.CollapseBehavior.Title':
        return select(item.Title, state?.DefaultCollapseMode ?? 'Smart', collapseOptions, value => setting('default-collapse', value));
      case 'Settings.Capsule.Arrangement.Title':
        return select('胶囊排列', state?.CapsuleBar ?? '', [['', '自由摆放'], ['Horizontal', '横向排列'], ['Vertical', '纵向排列']],
          value => setting('capsule-bar', value || null));
      case 'Settings.Capsule.Spacing.Title':
        return <NumberEditor label={item.Title} value={String(state?.CapsuleSpacing ?? 8)} min={0} max={32} step={1}
          disabled={disabled || !state?.CapsuleBar} save={value => setting('capsule-spacing', value)} />;
      case 'DesktopOrganization.Auto.Title':
        return toggle(item.Title, !!state?.AutoSort, value => setting('auto-sort', value));
      case 'Settings.Displays.NewWidgets.Header': {
        const selected = state?.NewWidgetMonitor ?? '';
        return select(item.Title, selected, [['', '默认'], ['@cursor', '跟随光标'], ['@primary', '主屏'], ...monitorOptions,
          ...(selected && !selected.startsWith('@') && !monitorOptions.some(([id]) => id === selected) ? [[selected, '已绑定的显示器离线'] as const] : [])],
        value => setting('new-widget-monitor', value || null));
      }
      case 'Settings.Displays.MoveAll': return button('选择显示器', 'display-move-all');
      case 'Settings.Capsule.Overrides.Empty.Title':
        return state && <span>{capsuleOverrides ? `${capsuleOverrides} 个格子已单独设置` : '均跟随全局'}</span>;
      case 'Settings.Capsule.Overrides.ResetAll.Title':
        return button('全部恢复', 'capsule-overrides-reset', disabled || !capsuleOverrides);
      case 'Settings.WidgetGroups.Existing.Empty.Title':
        return state && <span>{state.Boxes.filter(box => box.Tabs.length > 1).length} 个格子组</span>;
      case 'Settings.WidgetBackground.PerWidget.Title': return button('清除独立背景', 'background-clear-overrides');
      case 'Settings.WidgetBackground.Image.Title': {
        const mode = readPreference('WidgetBackgroundMode');
        const key = mode === 'Panorama' ? 'WidgetBackgroundPanoramaImage' : 'WidgetBackgroundUnifiedImage';
        return <>{button('选择图片', 'background-pick', disabled || mode === 'Material')}
          <button type="button" disabled={disabled || mode === 'Material' || !state?.Preferences[key]}
            onClick={() => setting(key, null)}>清除</button></>;
      }
      case 'Settings.Search.Everything.Title':
        return <>{button('选择 es.exe', 'everything-pick', disabled || !!state?.Isolated)}
          <button type="button" disabled={disabled || !state?.EverythingCli} onClick={() => setting('everything-clear', null)}>清除</button></>;
      case 'Settings.DataBackup.Snapshots.Title': {
        const stamp = state?.SnapshotTime ?? null;
        const apply = (action: 'save' | 'restore') => {
          setPending(null);
          void run({ Action: 'command', Key: `snapshot-${action}`, Value: stamp });
        };
        return snapshotAction ? <>
          <button type="button" disabled={disabled} onClick={() => setPending(null)}>取消</button>
          <button type="button" disabled={disabled || !stamp} onClick={() => apply(snapshotAction)}>
            {snapshotAction === 'restore' ? '确认恢复布局' : '确认替换快照'}
          </button>
        </> : <>
          <button type="button" disabled={disabled} onClick={() => stamp ? setPending({ action: 'save', stamp }) : apply('save')}>保存快照</button>
          <button type="button" disabled={disabled || !stamp} onClick={() => stamp && setPending({ action: 'restore', stamp })}>恢复快照</button>
          {button('撤销上次布局', 'undo', disabled || !state?.CanUndo)}
        </>;
      }
      case 'Settings.DataBackup.Export': return <>{button('导入布局', 'backup-import')}{button('导出布局', 'backup-export')}</>;
      default: return null;
    }
  }

  function renderRows(items: Row[], path: string): ReactNode[] {
    return items.flatMap((item, index) => {
      const key = `${path}-${index}`;
      const children = renderRows(item.Children ?? [], key);
      if (integratedRows.has(item.Key)) return children;
      const editor = editorFor(item);
      if (!editor) return children;
      const description = item.Key === 'Settings.DataBackup.Snapshots.Title'
        ? snapshotAction === 'restore' ? '将恢复格子、位置、外观和文件引用。原文件、自动整理和搜索来源保持不变。'
          : snapshotAction === 'save' ? '仅保留一份本机快照。确认后会替换旧快照。'
          : `${state?.SnapshotTime ? '保存于 ' + new Date(state.SnapshotTime).toLocaleString() + '。' : ''}只保存布局、外观和文件引用，不复制原文件。`
        : item.Key === 'Settings.Search.Everything.Title' && state?.EverythingCli
        ? state.EverythingCli : item.Description;
      const title = item.Key === 'Settings.Capsule.Overrides.Empty.Title' ? '单格覆盖' :
        item.Key === 'Settings.WidgetGroups.Existing.Empty.Title' ? '已有格子组' : item.Title;
      return [<SettingsRow key={key} title={title}
        description={description} icon={SlidersHorizontal}>
        {editor}
      </SettingsRow>, ...children];
    });
  }
  const page = (id: string) => {
    const config = catalog.Pages[id];
    const rows = renderRows(config.Rows, id);
    if (!rows.length) return null;
    return <SettingsGroup key={id} id={`grid-section-${id}`} title={config.Title}>{rows}</SettingsGroup>;
  };

  return <div className="desktop-grid-settings">
    {error && <div className="notice error" role="alert"><span>{error}</span>
      <button type="button" onClick={() => void run({ Action: 'read' })}>刷新状态</button></div>}
    {tab === 'grid-general' && <>
      <SettingsGroup title="运行状态" id="grid-status">
        <SettingsRow title={!state ? '桌面格子' : state.Active ? '桌面格子已启用' : '桌面格子已暂停'} icon={Grid2X2}
          description={state ? (!state.CanEnable ? '当前安装包缺少格子运行文件，仍可编辑设置。' : state.Status) :
            inHost ? '正在连接桌面格子。' : '在 SoulDesk 中运行后可启用格子。'}>
          <button type="button" className="primary" disabled={disabled || (!state?.CanEnable && !state?.Active)}
            onClick={() => void run({ Action: 'enabled', Value: String(!state?.Active) })}>{state?.Active ? '暂停格子' : '启用格子'}</button>
        </SettingsRow>
        {row('Windows 桌面图标', <button type="button" disabled={!inHost || busy} onClick={async () => {
          try { await invoke('window_action', { action: 'desktop-grid-restore' }); }
          catch (reason) { setError(String(reason)); }
        }}>恢复 Windows 桌面图标</button>, '结束格子接管，将原生图标交还给资源管理器。')}
      </SettingsGroup>
      <SettingsGroup title="格子与目录">
        <SettingsRow title="管理格子" icon={Folder} description={`共 ${state?.Boxes.length ?? 0} 个格子，可管理标签和引用。`}>
          {button('新建格子', 'new')}{button('映射目录', 'map')}{button('打开管理', 'manager')}
        </SettingsRow>
        {box && fileTab && <>
          {row('当前格子', select('当前格子', box.Id, state!.Boxes.map(item => [item.Id, item.Name]), value => {
            setBoxId(value); setFileTabId('');
          }))}
          {row('展开方式', select('单格展开方式', box.DisplayMode, [['System', '跟随默认'], ...collapseOptions], value => boxAction('box', 'collapse-mode', value)))}
          {row('显示器绑定', select('显示器绑定', box.BoundMonitor ?? '', [['', '跟随拖动'], ['@primary', '始终在主屏'], ...monitorOptions,
            ...(box.BoundMonitor && box.BoundMonitor !== '@primary' && !monitorOptions.some(([id]) => id === box.BoundMonitor)
              ? [[box.BoundMonitor, '已绑定的显示器离线'] as const] : [])], value => boxAction('box', 'bind', value || null)))}
          {row('显示格子', toggle('显示格子', !box.Hidden, value => boxAction('box', 'hidden', String(value !== 'true'))))}
          {row('锁定位置', toggle('锁定位置', box.LocksPosition, value => boxAction('box', 'position-lock', value)))}
          {row('锁定大小', toggle('锁定大小', box.LocksSize, value => boxAction('box', 'size-lock', value)))}
          {row('单格胶囊', <>{select('单格展开方向', box.ExpansionDirection ?? '',
            [['', '跟随全局'], ['Auto', '自动'], ['Down', '向下'], ['Up', '向上']], value => boxAction('box', 'direction', value || null))}
            <button type="button" disabled={disabled || box.CapsuleWidth === null} onClick={() => boxAction('box', 'reset-width')}>恢复默认宽度</button></>)}
          <SettingsRow id="grid-opacity" title="单格不透明度" icon={SlidersHorizontal}
            description="独立设置范围为 35%～100%。恢复跟随全局会保留底色和材质。">
            {select('不透明度来源', box.OpacityOverride == null ? 'global' : 'custom',
              [['global', `跟随全局（${globalOpacity}%）`], ['custom', '独立设置']],
              value => boxAction('box', 'opacity', value === 'global' ? null : String(Math.max(35, globalOpacity))))}
            {box.OpacityOverride != null && <><NumberEditor key={box.Id} label="单格不透明度百分比"
              value={String(box.OpacityOverride)} min={35} max={100} step={1} disabled={disabled}
              save={value => boxAction('box', 'opacity', value)} />%</>}
          </SettingsRow>
          {row('底色与透明度', <button type="button" disabled={disabled} onClick={() => boxAction('command', 'appearance')}>调整</button>)}
        </>}
        {state && !box && <SettingsRow id="grid-opacity" title="单格不透明度" icon={SlidersHorizontal}
          description="新建格子后，可单独设置不透明度或跟随全局。">{null}</SettingsRow>}
      </SettingsGroup>
      {box && fileTab && <SettingsGroup title="标签与文件">
        {box.Tabs.length > 1 && row('当前标签', select('当前标签', fileTab.Id, box.Tabs.map(item => [item.Id, item.Name]), setFileTabId))}
        {row('标签名称', <input type="text" aria-label="当前标签名称" defaultValue={fileTab.Name}
          key={fileTab.Id + ':' + fileTab.Name} maxLength={64} disabled={disabled}
          onKeyDown={event => { if (event.key === 'Enter') event.currentTarget.blur(); }}
          onBlur={event => {
            const next = event.currentTarget.value.trim();
            event.currentTarget.value = fileTab.Name;
            if (next && next !== fileTab.Name) boxAction('box', 'name', next);
          }} />)}
        {row('显示方式', select('文件显示方式', String(fileTab.List), [['false', '图标'], ['true', '列表']], value => boxAction('box', 'list', value)))}
        {row('排序', <>{select('文件排序', fileTab.Sort, [['manual', '手动'], ['name', '名称'], ['type', '类型'], ['date', '日期'], ['size', '大小']],
          value => boxAction('box', 'sort', value))}
          <button type="button" disabled={disabled || fileTab.Sort === 'manual'} onClick={() => boxAction('box', 'sort', fileTab.Sort)}>反转顺序</button></>)}
        {row('图标大小', <>{numeric('单格图标大小', String(fileTab.IconSize ?? Number(readPreference('IconSize'))), 24, 56, 1,
          value => boxAction('box', 'icon-size', value))}
          <button type="button" disabled={disabled || fileTab.IconSize === null} onClick={() => boxAction('box', 'icon-size', null)}>跟随全局</button></>)}
        {row('自动叠放', select('单格自动叠放', String(fileTab.AutoStack ?? ''), inheritedSwitch, value => boxAction('box', 'stack', value || null)))}
        {fileTab.Mapped && row('文件夹打开方式', select('单格文件夹打开方式', fileTab.FolderOpen ?? '',
          [['', '跟随全局'], ['Embedded', '在格子内打开'], ['Explorer', '在资源管理器中打开']], value => boxAction('box', 'folder-open', value || null)))}
        {row('桌面引用与规则', <>{!fileTab.Mapped && <button type="button" disabled={disabled} onClick={() => boxAction('command', 'pick')}>添加桌面项目</button>}
          <button type="button" disabled={disabled} onClick={() => boxAction('command', 'rules')}>编辑归类规则</button></>)}
        {row('标签标题图标', <>
          <input type="text" className="grid-title-emoji" aria-label="标题表情" placeholder="表情"
            key={fileTab.Id + ':' + (fileTab.Artwork.TitleIconEmoji ?? '')}
            defaultValue={fileTab.Artwork.TitleIconEmoji ?? ''} maxLength={24} disabled={disabled}
            onKeyDown={event => { if (event.key === 'Enter') event.currentTarget.blur(); }}
            onBlur={event => {
              const previous = fileTab.Artwork.TitleIconEmoji ?? '';
              if (previous !== event.currentTarget.value.trim()) boxAction('box', 'title-emoji', event.currentTarget.value.trim());
            }} />
          <button type="button" disabled={disabled} onClick={() => boxAction('command', 'pick-title')}>选择图片</button>
          <button type="button" disabled={disabled || !(fileTab.Artwork.TitleIconEmoji || fileTab.Artwork.TitleIconImage)}
            onClick={() => boxAction('box', 'clear-title')}>重置</button>
        </>, fileTab.Artwork.TitleIconImage ? '当前使用自定义标题图片。' : undefined)}
        {row('标签背景图', <>
          <button type="button" disabled={disabled} onClick={() => boxAction('command', 'pick-background')}>选择图片</button>
          <button type="button" disabled={disabled || !fileTab.Artwork.BackgroundImage} onClick={() => boxAction('box', 'clear-background')}>清除</button>
        </>, fileTab.Artwork.BackgroundImage ? '当前使用自定义背景图。' : undefined)}
        {fileTab.Artwork.BackgroundImage && <>
          {row('标签背景契合度', select('标签背景契合度', fileTab.Artwork.BackgroundFit ?? 'Fill',
            [['Fill', '填满'], ['Contain', '完整显示']], value => boxAction('box', 'background-fit', value)))}
          {row('标签背景明暗', numeric('标签背景明暗', fileTab.Artwork.BackgroundDim ?? '35', 0, 100, 5,
            value => boxAction('box', 'background-dim', value)))}
        </>}
        {box.Tabs.length > 1 && <>
          {row('标签栏布局', select('单组标签栏布局', box.GroupNavigation ?? '', [['', '跟随全局'], ['Tabs', '并排标签'], ['Stack', '堆叠标签']],
            value => boxAction('box', 'group-navigation', value || null)))}
          {row('标签名称显示', select('单组标签名称显示', box.GroupTitleDisplay ?? '', [['', '跟随全局'], ['IconAndText', '图标和标题'],
            ['IconOnly', '仅图标'], ['TextOnly', '仅标题']], value => boxAction('box', 'group-title', value || null)))}
          {row('滚轮切换', select('单组滚轮切换', String(box.GroupWheel ?? ''), inheritedSwitch, value => boxAction('box', 'group-wheel', value || null)))}
          {row('悬停切换', select('单组悬停切换', String(box.GroupHover ?? ''), inheritedSwitch, value => boxAction('box', 'group-hover', value || null)))}
        </>}
      </SettingsGroup>}
    </>}
    {tab === 'grid-layout' && <SettingsGroup title="联动">
      {row('Ctrl 联动拖动', toggle('Ctrl 联动拖动', !!state?.CoordinatedMove, value => setting('coordinated-move', value)), '按住 Ctrl 拖动标题，同一屏幕未锁定的格子一起移动。')}
    </SettingsGroup>}
    {tab === 'grid-files' && <SettingsGroup title="叠放规则">
      {row('自定义格式规则', button('编辑规则', 'stack-rules'), `已设置 ${state?.StackRuleCount ?? 0} 条扩展名规则。`)}
    </SettingsGroup>}
    {tab === 'grid-organize' && <SettingsGroup title="整理操作" id="grid-organize-actions">
      {row('桌面文件', <>{button('预览归类', 'preview-organize')}{button('预览搬移', 'preview-move')}</>, '归类保留原路径。搬移需明确确认，可在整理历史中恢复。')}
      {row('记录与收纳', <>{button('整理历史', 'organization-history')}{button('打开收纳目录', 'storage')}
        {button('撤销上次布局', 'undo', disabled || !state?.CanUndo)}</>)}
      {row('包含公共桌面', toggle('包含公共桌面', !!state?.IncludePublic, value => setting('include-public', value)), '整理时也检查公共桌面项目。')}
    </SettingsGroup>}
    {tab === 'grid-extras' && <SettingsGroup title="桌面搜索" id="grid-search">
      {row('全局搜索', button('打开搜索', 'search'), state?.Hotkey ? '快捷键 Ctrl + Alt + F。' : '可从此处打开文件与程序搜索。')}
      {row('Windows 搜索索引', toggle('Windows 搜索索引', !!state?.SearchIndexed, value => setting('search-index', value),
        disabled || !!state?.Isolated), '补充 Windows 已索引的文件。')}
      {row('SoulDesk 组件', <button type="button" onClick={onComponents}>打开组件库</button>, '从组件库添加独立桌面组件。')}
    </SettingsGroup>}
    {gridPages[tab].map(page)}
  </div>;
}
