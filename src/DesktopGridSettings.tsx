import { useEffect, useRef, useState, type ReactNode } from 'react';
import { isTauri } from '@tauri-apps/api/core';
import {
  ChevronDown, EyeOff, Files, Folder, FolderOpen, Grid2X2, HardDrive, Layers, ListFilter,
  Monitor, Moon, Palette, Plus, Search, SlidersHorizontal, Sun, type LucideIcon,
} from 'lucide-react';
import catalog from 'virtual:desktop-grid-settings';
import { invoke } from './host';
import { GridDisplayMap, GridShortcut, type GridDisplay, type GridPlacement } from './DesktopGridTools';
import { gridPages, SettingsGroup, SettingsRow, SettingsSwitch, type GridTab } from './SettingsLayout';

type Preference = {
  Row: string; Key: string; Kind: string; Values: string[] | null; Labels: string[] | null;
  Min: number; Max: number; Step: number;
};
type GridFileTab = {
  Id: string; Name: string; Mapped: boolean; List: boolean; IconSize: number | null;
  Count: number; Folder: string | null; Rules: string | null; Descending: boolean; Search: boolean;
  Sort: string; FolderOpen: string | null; AutoStack: boolean | null; Artwork: Record<string, string>;
};
type GridBox = {
  OpacityOverride: number | null; Color: string;
  Id: string; Name: string; Active: string | null; Hidden: boolean; DisplayMode: string;
  BoundMonitor: string | null; LocksPosition: boolean; LocksSize: boolean; ExpansionDirection: string | null;
  CapsuleWidth: number | null; GroupNavigation: string | null; GroupTitleDisplay: string | null;
  GroupWheel: boolean | null; GroupHover: boolean | null; Tabs: GridFileTab[];
};
type GridRule = { Id: string; Name: string; Extensions: string[] };
type Choice = { Path: string; Name: string; Tab: string | null; Group: string | null };
type Picker = { id: number; mode: 'pick' | 'release' | 'organize'; box?: string; tab?: string; choices: Choice[]; categories: boolean };
type LocalOptions = {
  SearchShortcut: string; VisibilityShortcut: string; SearchCategory: string; SearchLimit: number;
  RecentSearches: boolean; SearchStartMenu: boolean; SearchFolders: boolean; SkipPatterns: string;
  BackupHours: number; BackupCount: number; OfflineDisplay: string;
};
type GridBackup = { Id: string; Time: string; Count: number };
type GridState = {
  Focus: { Key: string; Box: string; Tab: string } | null; Choices: Choice[] | null; HasHistory: boolean;
  Snapshot: { Id: string | null; Time: string; Invalid: boolean } | null; BackupError: string | null;
  AutomaticBackups: GridBackup[] | null;
  Phase: string; Options: LocalOptions; QuickHidden: boolean; VisibilityHotkey: boolean; Overview: GridPlacement[] | null;
  CapsuleGroups: string[][] | null; CapsuleOrdered: boolean;
  NeedsRecovery: boolean; RecoveryBlocked: string | null;
  RecoveryBackup: GridBackup | null; RecoverySnapshot: GridBackup | null;
  Active: boolean; ResumeEnabled: boolean; CanEnable: boolean; Status: string; Hotkey: boolean; Isolated: boolean; CanUndo: boolean;
  AutoSort: boolean; IncludePublic: boolean; SearchIndexed: boolean; EverythingCli: string | null;
  DefaultCollapseMode: string; CapsuleBar: string | null; CapsuleSpacing: number; CoordinatedMove: boolean;
  NewWidgetMonitor: string | null; StackRules: GridRule[]; Preferences: Record<string, string>;
  PreferenceRows: Preference[]; Displays: GridDisplay[]; Boxes: GridBox[];
};
type Request = {
  Action: 'read' | 'setting' | 'box' | 'enabled' | 'command' | 'stack' | 'local';
  Key?: string; Value?: string | null; Box?: string; Tab?: string;
  Selection?: Pick<Choice, 'Path' | 'Tab'>[]; Rule?: Omit<GridRule, 'Id'>;
};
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

const sectionIcons: Record<string, LucideIcon> = {
  Appearance: Palette, AppearanceMaterialSettings: Layers, AppearanceWindowSettings: Grid2X2,
  AppearanceDetail: Folder, FileDisplaySettings: Files, FileStackSettings: Layers,
  WidgetGroups: Layers, Displays: Monitor, DesktopOrganizationSettings: ListFilter,
  SearchSettings: Search, BackupRestoreSettings: HardDrive,
};

function PercentEditor({ title, value, disabled, save }: {
  title: string; value: string; disabled: boolean; save: (next: string) => void;
}) {
  const original = Math.round(Number(value) * 100);
  const [draft, setDraft] = useState(original);
  const commit = () => {
    if (draft !== original) { setDraft(original); save(String(draft / 100)); }
  };
  return <><input type="range" aria-label={title} min="0" max="100" step="1" value={draft} disabled={disabled}
    onChange={event => setDraft(event.target.valueAsNumber)} onPointerUp={commit} onPointerCancel={() => setDraft(original)}
    onKeyUp={commit} onBlur={commit} /><output>{draft}%</output></>;
}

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

function GridFold({ title, hint, icon: Icon, children, id, expanded = false }: {
  title: string; hint?: string; icon: LucideIcon; children: ReactNode; id?: string; expanded?: boolean;
}) {
  return <details className="grid-fold" id={id} tabIndex={id ? -1 : undefined} open={expanded}>
    <summary><Icon aria-hidden /><strong>{title}</strong><span>{hint}</span><ChevronDown aria-hidden /></summary>
    <div>{children}</div>
  </details>;
}

function FilePicker({ picker, busy, cancel, apply, boxes }: {
  picker: Picker; busy: boolean; cancel: () => void; apply: (request: Request) => void; boxes: GridBox[];
}) {
  const { mode, choices } = picker;
  const [query, setQuery] = useState('');
  const [limit, setLimit] = useState(80);
  const [targets, setTargets] = useState<Record<string, string>>({});
  const groups = picker.categories ? [...new Set(choices.map(row => row.Group!))] : [];
  const existing = picker.categories ? boxes.flatMap(owner => owner.Tabs.filter(member => !member.Mapped && !member.Search)
    .map(member => ({ id: member.Id, name: owner.Tabs.length > 1 ? owner.Name + ' / ' + member.Name : member.Name }))) : [];
  const destination = (row: Choice) => targets[row.Group!] ?? row.Tab;
  const [selected, setSelected] = useState(() => new Set(mode === 'organize' ? choices.map(row => row.Path) : []));
  const filter = query.trim().toLowerCase();
  const matches = filter ? choices.filter(row => [row.Name, row.Path, row.Group].join(' ').toLowerCase().includes(filter)) : choices;
  const all = matches.length > 0 && matches.every(row => selected.has(row.Path));
  const change = (rows: Choice[], checked: boolean) => {
    const next = new Set(selected);
    for (const row of rows) checked ? next.add(row.Path) : next.delete(row.Path);
    setSelected(next);
  };
  const title = picker.categories ? '按类型整理' : { pick: '添加桌面项目', release: '移出格子', organize: '预览归类' }[mode];
  return <section className="grid-picker" aria-label={title}>
    <div className="grid-bar"><strong>{title}</strong>
      <input type="search" placeholder="搜索名称或路径" aria-label="筛选桌面项目" value={query} onChange={event => { setQuery(event.target.value); setLimit(80); }} />
    </div>
    {!!groups.length && <div className="grid-categories">{groups.map(group => {
      const rows = choices.filter(row => row.Group === group);
      const count = rows.filter(row => selected.has(row.Path)).length;
      return <div key={group}>
        <label><input type="checkbox" aria-label={'选择' + group} disabled={busy} checked={count === rows.length}
          ref={node => { if (node) node.indeterminate = count > 0 && count < rows.length; }}
          onChange={event => change(rows, event.target.checked)} />{group} <small>{count}/{rows.length}</small></label>
        <select aria-label={group + '归入'} disabled={busy} value={destination(rows[0]) ?? ''}
          onChange={event => setTargets({ ...targets, [group]: event.target.value })}>
          {rows[0].Tab?.startsWith('@') && <option value={rows[0].Tab}>新建「{group}」</option>}
          {existing.map(item => <option key={item.id} value={item.id}>{item.name}</option>)}
        </select>
      </div>;
    })}</div>}
    <div className="grid-file-list">
      {matches.slice(0, limit).map(row => <label key={row.Path}>
        <input type="checkbox" checked={selected.has(row.Path)} disabled={busy}
          onChange={event => change([row], event.target.checked)} />
        <span><b>{row.Name}</b><small title={row.Path}>{row.Path}</small></span>
        {row.Group && <small>{mode === 'pick' ? '来自 ' : '→ '}{existing.find(item => item.id === destination(row))?.name ?? row.Group}</small>}
      </label>)}
      {matches.length > limit && <button type="button" onClick={() => setLimit(limit + 80)}>显示更多（余 {matches.length - limit} 项）</button>}
      {!matches.length && <p>{query ? '没有符合筛选条件的项目。' : picker.categories ? '没有可整理的未分组项目。' : mode === 'organize'
        ? '没有匹配的未分组项目。可先在下方填写归类规则。' : '没有可选项目。'}</p>}
    </div>
    <div className="grid-bar">
      <button type="button" disabled={busy || !matches.length} onClick={() => change(matches, !all)}>{all ? '取消全选' : '全选当前结果'}</button>
      <span>{selected.size > 4096 ? '单次最多 4096 项' : `已选 ${selected.size} 项`}</span>
      <button type="button" disabled={busy} onClick={cancel}>取消</button>
      <button type="button" className="primary" disabled={busy || !selected.size || selected.size > 4096} onClick={() => apply({
        Action: 'command', Key: mode, Box: picker.box, Tab: picker.tab,
        ...(picker.categories ? { Value: 'categories' } : {}),
        Selection: choices.filter(row => selected.has(row.Path)).map(row => ({ Path: row.Path, Tab: destination(row) })),
      })}>{mode === 'pick' ? '加入格子' : mode === 'release' ? '移出所选' : '应用归类'}</button>
    </div>
  </section>;
}

function RuleEditor({ rule, busy, cancel, save }: {
  rule?: GridRule; busy: boolean; cancel: () => void; save: (rule: Request) => void;
}) {
  const [name, setName] = useState(rule?.Name ?? '');
  const [types, setTypes] = useState(rule?.Extensions.join(', ') ?? '');
  return <form className="grid-bar grid-edit" onSubmit={event => {
    event.preventDefault();
    save({ Action: 'stack', Key: 'save', Value: rule?.Id, Rule: {
      Name: name.trim(), Extensions: types.split(/[,，;；\s]+/).filter(Boolean),
    } });
  }}>
    <input aria-label="叠放名称" value={name} maxLength={64} placeholder="名称" onChange={event => setName(event.target.value)} />
    <input aria-label="文件扩展名" value={types} maxLength={512} placeholder="例如 pdf, docx, txt" onChange={event => setTypes(event.target.value)} />
    <button type="button" disabled={busy} onClick={cancel}>取消</button>
    <button className="primary" disabled={busy || !name.trim() || !types.trim()}>保存规则</button>
  </form>;
}

export function DesktopGridSettings({ tab }: { tab: GridTab }) {
  const [state, setState] = useState<GridState>();
  const [busy, setBusy] = useState(false);
  const [actionError, setError] = useState('');
  const [readError, setReadError] = useState('');
  const error = actionError || readError;
  const [boxId, setBoxId] = useState('');
  const [fileTabId, setFileTabId] = useState('');
  const [creating, setCreating] = useState(false);
  const [newName, setNewName] = useState('');
  const [removing, setRemoving] = useState<{
    key: 'remove' | 'remove-box' | 'dissolve'; box: string; tab: string; members: string;
  }>();
  const [ruleEdit, setRuleEdit] = useState<string>();
  const [picker, setPicker] = useState<Picker>();
  const [reveal, setReveal] = useState<string>();
  const [target, setTarget] = useState('');
  const [display, setDisplay] = useState('');
  const [pending, setPending] = useState<{ action: 'save' | 'restore'; stamp: string } | null>(null);
  const [repair, setRepair] = useState<{ key: string; stamp: string }>();
  const snapshotAction = pending && pending.stamp === state?.Snapshot?.Id ? pending.action : null;
  const queue = useRef(Promise.resolve());
  const pickerId = useRef(0);
  const pageVersion = useRef(0);
  const reading = useRef<number | null>(null);
  const changing = useRef(false);
  const mounted = useRef(false);
  const inHost = isTauri();

  async function run(request: Request, quiet = false) {
    // 切换分类时让新页的读取排在未完成的保存后，旧页的选择器和焦点不能带到新页。
    const page = pageVersion.current;
    if (!inHost || (quiet ? reading.current === page : changing.current)) return;
    if (quiet) reading.current = page;
    else {
      changing.current = true;
      setBusy(true);
      setError('');
    }
    queue.current = queue.current.then(async () => {
      try {
        if (quiet && (!mounted.current || page !== pageVersion.current)) return;
        const next = await invoke<GridState>('desktop_grid_settings', { request });
        if (!mounted.current || page !== pageVersion.current) return;
        setState(previous => ({ ...next,
          Snapshot: next.AutomaticBackups === null ? previous?.Snapshot ?? null : next.Snapshot,
          AutomaticBackups: next.AutomaticBackups ?? previous?.AutomaticBackups ?? null }));
        setReadError('');
        if (next.Focus) {
          const { Key, Box, Tab } = next.Focus;
          setBoxId(Box ?? '');
          setFileTabId(Tab ?? '');
          setCreating(Key === 'new');
          setPicker(undefined);
          setRemoving(undefined);
          setReveal(({ appearance: 'grid-opacity', rules: 'grid-rules', 'stack-rules': 'grid-stack-rules',
            manager: 'grid-boxes', pick: 'grid-members', new: 'grid-create', layout: 'grid-section-Displays',
            'search-settings': 'grid-search' } as Record<string, string>)[Key]);
        }
        if (next.Choices) {
          const source = next.Focus ?? request;
          const mode = source.Key;
          if (mode === 'pick' || mode === 'release' || mode === 'organize')
            setPicker({ id: ++pickerId.current, mode, box: source.Box, tab: source.Tab, choices: next.Choices, categories: request.Value === 'categories' });
        }
        if (request.Selection) setPicker(undefined);
        if (request.Action === 'stack') setRuleEdit(undefined);
        if (request.Action === 'box' && (request.Key === 'move-tab' || request.Key === 'dissolve' ||
          request.Key === 'remove' || request.Key === 'remove-box')) {
          const moved = next.Boxes.find(item => item.Tabs.some(member => member.Id === request.Tab));
          choose(moved?.Id ?? request.Box ?? '', moved ? request.Tab : '');
        }
        if (request.Action === 'command' && (request.Key === 'new' || request.Key === 'search-grid')) {
          setBoxId(next.Boxes.at(-1)?.Id ?? '');
          setFileTabId('');
          setCreating(false);
          setNewName('');
        }
      } catch (reason) {
        if (mounted.current) {
          if (!quiet) setError(String(reason));
          else if (page === pageVersion.current) setReadError(String(reason));
        }
      } finally {
        if (quiet) {
          if (reading.current === page) reading.current = null;
        }
        else {
          changing.current = false;
          if (mounted.current) setBusy(false);
        }
      }
    });
    await queue.current;
  }

  useEffect(() => {
    pageVersion.current++;
    mounted.current = true;
    setReadError('');
    setPending(null);
    setRepair(undefined);
    setPicker(undefined);
    setCreating(false);
    setRemoving(undefined);
    setRuleEdit(undefined);
    const read = () => { void run({ Action: 'read', Value: tab }, true); };
    read();
    window.addEventListener('focus', read);
    const interval = tab === 'grid-general' ? window.setInterval(() => {
      if (document.visibilityState === 'visible' && document.hasFocus()) read();
    }, 1400) : undefined;
    return () => {
      mounted.current = false;
      window.removeEventListener('focus', read);
      window.clearInterval(interval);
    };
  }, [tab]);

  useEffect(() => {
    if (!reveal) return;
    const node = document.getElementById(reveal);
    const fold = node?.closest<HTMLDetailsElement>('details.grid-fold');
    if (fold) fold.open = true;
    node?.scrollIntoView?.({ block: 'nearest' });
    node?.focus({ preventScroll: true });
    setReveal(undefined);
  }, [reveal]);

  const disabled = !state || busy;
  if (state?.NeedsRecovery) {
    const source = (title: string, key: string, backup: GridBackup | null) => {
      if (!backup) return null;
      const { Id: stamp, Time: time } = backup;
      const confirming = repair?.key === key && repair.stamp === stamp;
      return <SettingsRow key={key + stamp} title={title} description={new Date(time).toLocaleString()} icon={Folder}>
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
        {source('自动备份', 'layout-recover-backup', state.RecoveryBackup)}
        {source('本机快照', 'layout-recover-snapshot', state.RecoverySnapshot)}
        {!state.RecoveryBlocked && state.AutomaticBackups?.map(item =>
          source('定时快照 · ' + item.Count + ' 个格子', 'layout-recover-timed', item))}
        {!state.RecoveryBlocked && !state.RecoveryBackup && !state.RecoverySnapshot && !state.AutomaticBackups?.length &&
          <p className="notice" role="status">没有通过校验的备份。请保留原文件，修复布局后重新读取。</p>}
      </SettingsGroup>
      {error && <p className="notice error" role="alert">{error}</p>}
    </div>;
  }
  const setting = (Key: string, Value: string | null) => { void run({ Action: 'setting', Key, Value }); };
  const options = state?.Options;
  const local = (Key: string) => (Value: string) => { void run({ Action: 'local', Key, Value }); };
  const running = state?.Phase === 'attached' || state?.Phase === 'preview';
  const visibility = () => button(state?.QuickHidden ? '重新显示格子' : '临时隐藏格子', 'toggle-visibility', disabled || !running);
  const command = (Key: string) => { void run({ Action: 'command', Key }); };
  const box = state?.Boxes.find(item => item.Id === boxId) ?? state?.Boxes[0];
  const searchBox = state?.Boxes.find(item => item.Tabs.some(member => member.Search));
  const fileTab = box?.Tabs.find(item => item.Id === fileTabId) ?? box?.Tabs.find(item => item.Id === box.Active) ?? box?.Tabs[0];
  const currentIndex = box && fileTab ? box.Tabs.indexOf(fileTab) : -1;
  const members = box?.Tabs.map(item => item.Id).join(',') ?? '';
  const pendingAction = removing && removing.box === box?.Id && removing.tab === fileTab?.Id &&
    removing.members === members ? removing.key : undefined;
  function choose(id: string, member = '') {
    setBoxId(id);
    setFileTabId(member);
    setPicker(undefined);
    setTarget('');
    setRemoving(undefined);
  }
  const files = (mode: Picker['mode'], categories = false) => void run({ Action: 'read', Key: mode,
    ...(categories ? { Value: 'categories' } : mode === 'organize' ? {} : { Box: box?.Id, Tab: fileTab?.Id }) });
  const picked = picker && (picker.mode === 'organize' ? tab === 'grid-organize'
    : tab === 'grid-general' && picker.box === box?.Id && picker.tab === fileTab?.Id)
    ? <FilePicker key={picker.id} picker={picker} boxes={state?.Boxes ?? []} busy={busy}
        cancel={() => setPicker(undefined)} apply={request => void run(request)} /> : null;
  const boxAction = (Action: 'box' | 'command', Key: string, Value?: string | null) => {
    if (box && fileTab) void run({ Action, Key, Value, Box: box.Id, Tab: fileTab.Id });
  };
  const row = (title: string, children: ReactNode, description?: string, icon: LucideIcon = SlidersHorizontal) =>
    <SettingsRow title={title} icon={icon} description={description}>{children}</SettingsRow>;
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
  const editRules = (owner: GridBox, member: GridFileTab) =>
    <input type="text" className="grid-rule" aria-label={`归类规则 ${member.Name}`} defaultValue={member.Rules ?? ''}
      key={member.Id + ':' + member.Rules} placeholder="*.lnk; 报告*.pdf" disabled={disabled} maxLength={512}
      onKeyDown={event => {
        if (event.key === 'Escape') { event.currentTarget.value = member.Rules ?? ''; event.currentTarget.blur(); }
        if (event.key === 'Enter' && !event.nativeEvent.isComposing) event.currentTarget.blur();
      }}
      onBlur={event => {
        const value = event.currentTarget.value.trim();
        if (value === (member.Rules ?? '')) return;
        event.currentTarget.value = member.Rules ?? '';
        void run({ Action: 'box', Key: 'rules', Box: owner.Id, Tab: member.Id, Value: value });
      }} />;
  const capsuleOverrides = state?.Boxes.filter(box =>
    box.DisplayMode !== 'System' || box.ExpansionDirection !== null || box.CapsuleWidth !== null).length ?? 0;

  function editorFor(item: Row): ReactNode {
    const option = state?.PreferenceRows.find(option => option.Row === item.Key);
    if (option) {
      const label = item.Title;
      const value = readPreference(option.Key);
      const save = (value: string) => setting(option.Key, value);
      if (option.Key === 'Theme') return <div className="grid-themes" role="group" aria-label="格子主题">
        {([['System', '跟随系统', Monitor], ['Light', '浅色', Sun], ['Dark', '深色', Moon]] as const).map(([key, text, Icon]) =>
          <button type="button" key={key} aria-pressed={value === key} disabled={disabled}
            onClick={() => save(key)}><Icon aria-hidden />{text}</button>)}
      </div>;
      if (option.Values) return select(label, value, option.Values.map((key, index) => [key, option.Labels?.[index] ?? key]), save);
      if (option.Kind === 'toggle') return toggle(label, value === 'true', save);
      if (option.Kind === 'color') return <input type="color" aria-label={label} defaultValue={value}
        key={value} disabled={disabled} onBlur={event => {
          const chosen = event.currentTarget.value;
          if (chosen.toLowerCase() !== value.toLowerCase()) {
            event.currentTarget.value = value;
            save(chosen);
          }
        }} />;
      if (option.Min === 0 && option.Max === 1)
        return <PercentEditor key={value} title={label} value={value} disabled={disabled} save={save} />;
      return <>{numeric(label, value, option.Min, option.Max, option.Step, save)}
        {option.Key.endsWith('Ms') ? '毫秒' : option.Key.endsWith('Dim') ? '%' : '像素'}</>;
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
      case 'Settings.Displays.MoveAll': return <>
        {select('目标显示器', display, [['', '选择显示器'], ...monitorOptions], setDisplay)}
        <button type="button" disabled={disabled || !state?.Boxes.length || !monitorOptions.some(([id]) => id === display)}
          onClick={() => void run({ Action: 'command', Key: 'display-move-all', Value: display })}>全部移到此处</button>
      </>;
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
        const stamp = state?.Snapshot?.Id ?? null;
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
          <button type="button" disabled={disabled || (!!state?.Snapshot && !stamp)} onClick={() => stamp ? setPending({ action: 'save', stamp }) : apply('save')}>保存快照</button>
          <button type="button" disabled={disabled || !stamp || state?.Snapshot?.Invalid} onClick={() => stamp && setPending({ action: 'restore', stamp })}>恢复快照</button>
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
      const hidden =
        (item.Key === 'Settings.Accent.Title' && readPreference('AccentColorMode') !== 'Custom') ||
        (item.Key === 'Settings.WidgetForeground.CustomColor.Title' && readPreference('WidgetForegroundMode') !== 'Custom') ||
        (item.Key === 'Settings.HideShortcutExtension.Title' && readPreference('ShowFileExtensions') !== 'true') ||
        (item.Key.startsWith('Settings.FileStacks.Popover') && readPreference('FileStackOpenMode') !== 'Popover') ||
        (item.Key === 'Settings.WidgetSnap.Spacing.Title' && readPreference('ResizeSnapEnabled') !== 'true') ||
        (item.Key === 'DesktopOrganization.Auto.Interval.Title' && !state?.AutoSort) ||
        (item.Key === 'Settings.Capsule.AnimationDuration.Title' && readPreference('WidgetCompactAnimationEffect') === 'None') ||
        (['Settings.Capsule.Spacing.Title', 'Settings.Capsule.ArrangementDetails.Title'].includes(item.Key) && !state?.CapsuleBar) ||
        (['Settings.WidgetBackground.Image.Title', 'Settings.WidgetBackground.Dim.Title', 'Settings.WidgetBackground.Fit.Title'].includes(item.Key)
          && readPreference('WidgetBackgroundMode') === 'Material');
      if (hidden) return [];
      const editor = editorFor(item);
      if (!editor) return children;
      const description = item.Key === 'Settings.DataBackup.Snapshots.Title'
        ? snapshotAction === 'restore' ? '将恢复格子、位置、外观和文件引用。原文件、自动整理和搜索来源保持不变。'
          : snapshotAction === 'save' ? '仅保留一份本机快照。确认后会替换旧快照。'
          : state?.Snapshot?.Invalid ? state.Snapshot.Id ? '快照已损坏，确认替换前会保留原件。' : '无法读取快照，请检查文件权限或占用情况。'
          : `${state?.Snapshot ? '保存于 ' + new Date(state.Snapshot.Time).toLocaleString() + '。' : ''}只保存布局、外观和文件引用，不复制原文件。`
        : item.Key === 'Settings.Search.Everything.Title' && state?.EverythingCli
        ? state.EverythingCli : item.Description;
      return [<SettingsRow key={key} title={item.Title}
        description={description} icon={SlidersHorizontal}>
        {editor}
      </SettingsRow>, ...children];
    });
  }
  const page = (id: string) => {
    const config = catalog.Pages[id];
    const rows = renderRows(config.Rows, id);
    if (!rows.length) return null;
    const title = config.Title;
    if (id === 'Displays')
      return <GridFold key={id} id="grid-section-Displays" title="显示器与格子位置" icon={Monitor} hint={(state?.Displays.length ?? 0) + ' 块屏幕'}>
        <GridDisplayMap screens={state?.Displays ?? []} placements={state?.Overview ?? []} boxes={state?.Boxes ?? []}
          selected={display} onSelect={setDisplay} />
        {row('当前布局', <>
          {button('自动排布', 'display-arrange', disabled || !state?.Boxes.some(item => !item.Hidden && !item.LocksPosition))}
          {button('固定到当前屏幕', 'display-pin', disabled || !state?.Boxes.some(item => !item.Hidden))}
          {button('撤销上次布局', 'undo', disabled || !state?.CanUndo)}
        </>, '自动排布保留已锁定和已隐藏的格子。固定后，各格子跟随当前所在的显示器。', Monitor)}
        {rows}
        {row('绑定屏幕断开时', select('绑定屏幕断开时', options?.OfflineDisplay ?? 'move',
          [['move', '临时移入可用屏幕'], ['collapse', '移入并收起为胶囊']], local('offline-display')),
          '原屏幕重新连接后恢复其布局。')}
      </GridFold>;
    if (['grid-organize', 'grid-extras'].includes(tab) || id === 'Appearance')
      return <SettingsGroup key={id} id={`grid-section-${id}`} title={title}>{rows}</SettingsGroup>;
    return <GridFold key={id} id={`grid-section-${id}`} icon={sectionIcons[id] ?? SlidersHorizontal} title={title}
      expanded={['FileDisplaySettings', 'CapsuleMode', 'AppearanceMaterialSettings'].includes(id)}>{rows}</GridFold>;
  };

  return <div className="desktop-grid-settings">
    {error && <div className="notice error" role="alert"><span>{error}</span>
      <button type="button" onClick={() => void run({ Action: 'read', Value: tab })}>刷新状态</button></div>}
    {tab === 'grid-general' && <>
      <SettingsGroup title="运行状态" id="grid-status">
        <SettingsRow title={!state ? '桌面格子' : state.Active ? '桌面格子已启用' : '桌面格子已暂停'} icon={Grid2X2}
          description={state ? (!state.CanEnable ? '当前安装包缺少格子运行文件，仍可编辑设置。' :
            state.Status === '桌面格子已启用' || state.Status === 'Windows 桌面图标正在显示'
              ? '重启或保留数据重装后沿用上次开关。暂停会保留格子布局。' : state.Status) :
            inHost ? '正在连接桌面格子。' : '在 SoulDesk 中运行后可启用格子。'}>
          <button type="button" className="primary" disabled={disabled || state?.Phase === 'detaching' || (!state?.CanEnable && !state?.Active)}
            onClick={() => void run({ Action: 'enabled', Value: String(!state?.Active) })}>{state?.Active ? '暂停格子' : '启用格子'}</button>
        </SettingsRow>
        {running && row('快速显隐', visibility(), state?.QuickHidden
          ? '临时隐藏不改变开关，下次启动会重新显示。'
          : options?.VisibilityShortcut && state?.VisibilityHotkey ? `快捷键 ${options.VisibilityShortcut}` : '在「胶囊与布局」中可设置快捷键。', EyeOff)}
        {row('Windows 桌面图标', <button type="button" disabled={!inHost || busy} onClick={async () => {
          try { await invoke('window_action', { action: 'desktop-grid-restore' }); }
          catch (reason) { setError(String(reason)); }
        }}>恢复 Windows 桌面图标</button>, state?.ResumeEnabled && !state.Active
          ? '下次启动仍会尝试启用格子。恢复 Windows 桌面图标可取消自动恢复。'
          : '暂停格子并记住关闭状态，重新显示已加入格子的桌面项目。')}
      </SettingsGroup>
      <section id="grid-boxes" className="grid-collection" tabIndex={-1}>
        <div className="grid-bar">
          <h2>我的格子 <small>{state?.Boxes.length ?? 0}</small></h2>
          <button type="button" disabled={disabled} onClick={() => { setCreating(true); setNewName(''); setReveal('grid-create'); }}>
            <Plus aria-hidden />新建格子</button>
          <button type="button" disabled={disabled} onClick={() => command('map')}><FolderOpen aria-hidden />映射目录</button>
          {!searchBox && <button type="button" disabled={disabled} onClick={() => command('search-grid')}><Search aria-hidden />添加搜索格子</button>}
        </div>
        {creating && <form className="grid-edit grid-bar" onSubmit={event => {
          event.preventDefault();
          if (newName.trim()) void run({ Action: 'command', Key: 'new', Value: newName.trim() });
        }}>
          <input id="grid-create" type="text" aria-label="新格子名称" maxLength={64} placeholder="输入格子名称"
            value={newName} onChange={event => setNewName(event.target.value)}
            onKeyDown={event => { if (event.key === 'Escape') setCreating(false); }} />
          <button type="button" disabled={busy} onClick={() => setCreating(false)}>取消</button>
          <button type="submit" className="primary" disabled={disabled || !newName.trim()}>创建</button>
        </form>}
        {state && !box && <div className="grid-empty">
          <Grid2X2 aria-hidden /><strong>还没有格子</strong>
          <p id="grid-sorting" tabIndex={-1}>新建格子后，将桌面图标拖入即可。映射目录会直接显示该文件夹的内容。</p>
          <p id="grid-opacity" tabIndex={-1}>每个格子都能单独设置不透明度和背景。</p>
        </div>}
        {box && <div className="grid-boxes" role="group" aria-label="选择格子">
          {state?.Boxes.map(item => {
            const active = item.Tabs.find(member => member.Id === item.Active) ?? item.Tabs[0];
            const Icon = item.Tabs.length > 1 ? Layers : active.Search ? Search : active.Mapped ? Folder : Grid2X2;
            return <button type="button" disabled={busy} key={item.Id} aria-pressed={item.Id === box.Id}
              onClick={() => choose(item.Id)} title={item.Name}>
              <span className="grid-box-icon">{active.Artwork.TitleIconEmoji || <Icon aria-hidden />}</span>
              <span><strong>{item.Name}</strong><small>
                {item.Tabs.length > 1 ? `${item.Tabs.length} 个标签` : active.Search ? '搜索格子' : active.Mapped ? '映射目录' : `${active.Count ?? 0} 个项目`}
                {item.Hidden && ' · 已隐藏'}</small></span>
              {item.Hidden && <EyeOff aria-hidden />}
            </button>;
          })}
        </div>}
      </section>
      {box && fileTab && <div className="grid-detail" key={box.Id}>
        {box.Tabs.length > 1 && <div className="grid-tabs" role="group" aria-label="选择标签">
          {box.Tabs.map(member => <button key={member.Id} type="button" disabled={busy} aria-pressed={member.Id === fileTab.Id}
            onClick={() => choose(box.Id, member.Id)}>{member.Name}</button>)}
        </div>}
        <div className="settings-rows grid-common">
          <SettingsRow title={box.Tabs.length > 1 ? '标签名称' : '格子名称'} icon={Grid2X2}
            description={fileTab.Search ? '搜索格子' : fileTab.Mapped ? fileTab.Folder ?? '映射目录' : `桌面引用 · ${fileTab.Count ?? 0} 个项目`}>
            <input type="text" aria-label="当前标签名称" defaultValue={fileTab.Name}
              key={fileTab.Id + ':' + fileTab.Name} maxLength={64} disabled={disabled}
              onKeyDown={event => {
                if (event.key === 'Escape') { event.currentTarget.value = fileTab.Name; event.currentTarget.blur(); }
                if (event.key === 'Enter' && !event.nativeEvent.isComposing) event.currentTarget.blur();
              }}
              onBlur={event => {
                const next = event.currentTarget.value.trim();
                event.currentTarget.value = fileTab.Name;
                if (next && next !== fileTab.Name) boxAction('box', 'name', next);
              }} />
            {box.Tabs.length > 1 && box.Active !== fileTab.Id &&
              <button type="button" disabled={disabled} onClick={() => boxAction('box', 'activate')}>切换到此标签</button>}
          </SettingsRow>
          {fileTab.Search ? <SettingsRow id="grid-sorting" title="搜索文件和应用" icon={Search}
            description="点击格子中的搜索框，即可打开桌面搜索。">{button('打开搜索', 'search')}</SettingsRow>
            : <SettingsRow id="grid-members" title={fileTab.Mapped ? '映射目录' : '格内项目'} icon={Folder}
            description={fileTab.Mapped ? '与目录内容保持一致。' : '移出仅取消引用，文件仍在原路径。'}>
            {fileTab.Mapped ? <button type="button" disabled={disabled} onClick={() => boxAction('command', 'open-folder')}>打开目录</button>
              : <><button type="button" disabled={disabled} onClick={() => files('pick')}>添加桌面项目</button>
                <button type="button" disabled={disabled} onClick={() => boxAction('command', 'pick-local')}>选择本机文件</button>
                <button type="button" disabled={disabled || !fileTab.Count} onClick={() => files('release')}>移出格子</button></>}
          </SettingsRow>}
          {picked}
          {row('显示格子', toggle('显示格子', !box.Hidden, value => boxAction('box', 'hidden', String(value !== 'true'))),
            box.Hidden ? '已隐藏，重新打开即可恢复。' : undefined, Monitor)}
        </div>
        <div className="grid-bar grid-remove">
          {pendingAction ? <>
            <span>{pendingAction === 'dissolve'
              ? `将 ${box.Tabs.length} 个标签拆成独立格子？每个标签的内容和设置都会保留。`
              : pendingAction === 'remove'
                ? `移除标签「${fileTab.Name}」？保留其他标签和原文件。`
                : box.Tabs.length > 1
                  ? `删除整个格子及全部 ${box.Tabs.length} 个标签？保留原文件和目录。`
                  : `删除格子「${fileTab.Name}」？只移除布局和引用，保留原文件和目录。`}</span>
            <button type="button" disabled={busy} onClick={() => setRemoving(undefined)}>取消</button>
            <button type="button" className={pendingAction === 'dissolve' ? '' : 'grid-danger'} disabled={disabled}
              onClick={() => boxAction('box', pendingAction, members)}>
              {pendingAction === 'dissolve' ? '确认解散' : '确认移除'}</button>
          </> : <>
            {button('撤销上次布局', 'undo', disabled || !state?.CanUndo)}
            {box.Tabs.length > 1 && <>
              <button type="button" disabled={disabled}
                onClick={() => setRemoving({ key: 'dissolve', box: box.Id, tab: fileTab.Id, members })}>解散分组</button>
              <button type="button" disabled={disabled}
                onClick={() => setRemoving({ key: 'remove', box: box.Id, tab: fileTab.Id, members })}>移除当前标签</button>
            </>}
            <button type="button" className="grid-danger" disabled={disabled}
              onClick={() => setRemoving({ key: 'remove-box', box: box.Id, tab: fileTab.Id, members })}>
              {box.Tabs.length > 1 ? '删除整个格子' : '删除格子'}</button>
          </>}
        </div>
        {!fileTab.Search && <GridFold id="grid-sorting" title="文件与排序" icon={Files}
          hint={fileTab.List ? '列表' : '图标'}>
          {row('显示方式', select('文件显示方式', String(fileTab.List), [['false', '图标'], ['true', '列表']], value => boxAction('box', 'list', value)))}
          {row('排序', <>{select('文件排序', fileTab.Sort, [['manual', '手动'], ['name', '名称'], ['type', '类型'], ['date', '日期'], ['size', '大小']],
            value => boxAction('box', 'sort', value))}
            {fileTab.Sort !== 'manual' && <button type="button" disabled={disabled} onClick={() => boxAction('box', 'sort', fileTab.Sort)}>
              {fileTab.Descending ? '改为升序' : '改为降序'}</button>}</>,
            fileTab.Mapped ? '映射目录按目录内容显示。' : '拖动项目即可调整位置，松开后自动切换为手动排序。')}
          {row('图标大小', <>{numeric('单格图标大小', String(fileTab.IconSize ?? Number(readPreference('IconSize'))), 24, 56, 1,
            value => boxAction('box', 'icon-size', value))}
            <button type="button" disabled={disabled || fileTab.IconSize == null} onClick={() => boxAction('box', 'icon-size', null)}>跟随全局</button></>)}
          {row('自动叠放', select('单格自动叠放', String(fileTab.AutoStack ?? ''), inheritedSwitch, value => boxAction('box', 'stack', value || null)))}
          {fileTab.Mapped ? row('文件夹打开方式', select('单格文件夹打开方式', fileTab.FolderOpen ?? '',
            [['', '跟随全局'], ['Embedded', '在格子内打开'], ['Explorer', '在资源管理器中打开']], value => boxAction('box', 'folder-open', value || null)))
            : <SettingsRow id="grid-rules" title="归类规则" icon={ListFilter} description="多条规则用中英文分号分隔，留空则不自动归类。">
              {editRules(box, fileTab)}</SettingsRow>}
        </GridFold>}
        <GridFold title="位置与展开" icon={Monitor} hint={collapseOptions.find(([key]) => key === box.DisplayMode)?.[1] ?? '跟随默认'}>
          {row('展开方式', select('单格展开方式', box.DisplayMode, [['System', '跟随默认'], ...collapseOptions], value => boxAction('box', 'collapse-mode', value)))}
          {row('显示器绑定', select('显示器绑定', box.BoundMonitor ?? '', [['', '跟随拖动'], ['@primary', '始终在主屏'], ...monitorOptions,
            ...(box.BoundMonitor && box.BoundMonitor !== '@primary' && !monitorOptions.some(([id]) => id === box.BoundMonitor)
              ? [[box.BoundMonitor, '已绑定的显示器离线'] as const] : [])], value => boxAction('box', 'bind', value || null)))}
          {row('锁定位置', toggle('锁定位置', box.LocksPosition, value => boxAction('box', 'position-lock', value)))}
          {row('锁定大小', toggle('锁定大小', box.LocksSize, value => boxAction('box', 'size-lock', value)))}
          {row('单格胶囊', <>{select('单格展开方向', box.ExpansionDirection ?? '',
            [['', '跟随全局'], ['Auto', '自动'], ['Down', '向下'], ['Up', '向上']], value => boxAction('box', 'direction', value || null))}
            <button type="button" disabled={disabled || box.CapsuleWidth === null} onClick={() => boxAction('box', 'reset-width')}>恢复默认宽度</button></>)}
        </GridFold>
        <GridFold title="单格外观" icon={Palette} hint={box.OpacityOverride == null ? '跟随全局不透明度' : `不透明度 ${box.OpacityOverride}%`}>
          {row('格子底色', <><input type="color" aria-label="格子底色" key={box.Color} defaultValue={box.Color ?? '#283635'}
            disabled={disabled} onBlur={event => {
              const color = event.currentTarget.value;
              if (color.toLowerCase() !== box.Color.toLowerCase()) boxAction('box', 'color', color);
            }} />
            <button type="button" disabled={disabled || box.Color === '#283635'} onClick={() => boxAction('box', 'color', '#283635')}>恢复默认</button></>)}
          <SettingsRow id="grid-opacity" title="单格不透明度" icon={SlidersHorizontal}
            description="独立设置范围为 35%～100%。恢复跟随全局会保留底色和材质。">
            {select('不透明度来源', box.OpacityOverride == null ? 'global' : 'custom',
              [['global', `跟随全局（${globalOpacity}%）`], ['custom', '独立设置']],
              value => boxAction('box', 'opacity', value === 'global' ? null : String(Math.max(35, globalOpacity))))}
            {box.OpacityOverride != null && <><NumberEditor key={box.Id} label="单格不透明度百分比"
              value={String(box.OpacityOverride)} min={35} max={100} step={1} disabled={disabled}
              save={value => boxAction('box', 'opacity', value)} />%</>}
          </SettingsRow>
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
        </GridFold>
        <GridFold title="标签分组" icon={Layers} hint={`${box.Tabs.length} 个标签`}>
          {row('移入其他格子', <>{select('接收标签的格子', target, [['', '选择格子'], ...(state?.Boxes ?? [])
            .filter(item => item.Id !== box.Id && item.Tabs.length < 24).map(item => [item.Id, item.Name] as const)], setTarget)}
            <button type="button" disabled={disabled || !target} onClick={() => boxAction('box', 'move-tab', target)}>移入</button></>,
            '将当前标签并入另一个格子，保留文件引用。')}
          {box.Tabs.length > 1 && row('调整当前标签', <>
            <button type="button" disabled={disabled || currentIndex === 0}
              onClick={() => boxAction('box', 'reorder-tab', box.Tabs[currentIndex - 1].Id)}>向前</button>
            <button type="button" disabled={disabled || currentIndex === box.Tabs.length - 1}
              onClick={() => boxAction('box', 'reorder-tab', box.Tabs[currentIndex + 1].Id)}>向后</button>
            <button type="button" disabled={disabled} onClick={() => boxAction('box', 'move-tab', null)}>拆为独立格子</button>
          </>)}
          {box.Tabs.length > 1 && <>
            {row('标签栏布局', select('单组标签栏布局', box.GroupNavigation ?? '', [['', '跟随全局'], ['Tabs', '并排标签'], ['Stack', '堆叠标签']],
              value => boxAction('box', 'group-navigation', value || null)))}
            {row('标签名称显示', select('单组标签名称显示', box.GroupTitleDisplay ?? '', [['', '跟随全局'], ['IconAndText', '图标和标题'],
              ['IconOnly', '仅图标'], ['TextOnly', '仅标题']], value => boxAction('box', 'group-title', value || null)))}
            {row('滚轮切换', select('单组滚轮切换', String(box.GroupWheel ?? ''), inheritedSwitch, value => boxAction('box', 'group-wheel', value || null)))}
            {row('悬停切换', select('单组悬停切换', String(box.GroupHover ?? ''), inheritedSwitch, value => boxAction('box', 'group-hover', value || null)))}
          </>}
        </GridFold>
      </div>}
      {!box && state?.CanUndo && button('撤销上次布局', 'undo', disabled)}
    </>}
    {tab === 'grid-layout' && <SettingsGroup title="快捷操作" id="grid-quick">
      {row('显隐快捷键', <GridShortcut label="显隐快捷键" value={options?.VisibilityShortcut ?? ''}
        disabled={disabled} change={local('visibility-shortcut')} />, options?.VisibilityShortcut && running && !state?.VisibilityHotkey && !state?.Isolated
        ? '快捷键未注册，请检查占用或重新录入。' : '仅启用格子时生效。可按 F7，或使用两个修饰键加字母或数字。', EyeOff)}
      {row('Ctrl 联动拖动', toggle('Ctrl 联动拖动', !!state?.CoordinatedMove, value => setting('coordinated-move', value)), '按住 Ctrl 拖动标题，同一屏幕未锁定的格子一起移动。')}
    </SettingsGroup>}
    {tab === 'grid-organize' && <SettingsGroup title="整理操作" id="grid-organize-actions">
      {row('按类型整理', <button type="button" disabled={disabled} onClick={() => files('organize', true)}>预览分类</button>,
        '按快捷方式、文档、图片等分类。可选已有格子或按类别新建。', Grid2X2)}
      {row('按规则整理', <><button type="button" disabled={disabled} onClick={() => files('organize')}>预览归类</button>
        {button('撤销上次布局', 'undo', disabled || !state?.CanUndo)}</>, '确认后只更新格子中的引用。', ListFilter)}
      {picked}
      {row('跳过这些项目', <input className="grid-rule" type="text" aria-label="整理排除规则" maxLength={512}
        placeholder="临时*; *.log" key={options?.SkipPatterns} defaultValue={options?.SkipPatterns ?? ''} disabled={disabled}
        onKeyDown={event => {
          if (event.key === 'Escape') event.currentTarget.value = options?.SkipPatterns ?? '';
          if (!event.nativeEvent.isComposing && ['Enter', 'Escape'].includes(event.key)) event.currentTarget.blur();
        }}
        onBlur={event => {
          const next = event.currentTarget.value.trim();
          event.currentTarget.value = options?.SkipPatterns ?? '';
          if (next !== (options?.SkipPatterns ?? '')) local('skip-patterns')(next);
        }} />, '手动预览和自动整理都跳过匹配的文件。多条用分号分隔。', ListFilter)}
      {row('包含公共桌面', toggle('包含公共桌面', !!state?.IncludePublic, value => setting('include-public', value)), '整理时也检查公共桌面项目。', Folder)}
      {state?.HasHistory && row('旧版整理历史', button('查看历史', 'organization-history'), '查看旧版搬移记录，按需恢复到原路径。', HardDrive)}
    </SettingsGroup>}
    {tab === 'grid-extras' && <SettingsGroup title="桌面搜索" id="grid-search">
      {row('文件和应用', button('打开搜索', 'search'), '输入算式可计算，输入 > 查找格子操作，Ctrl+D 收藏选中项。', Search)}
      {row('搜索格子', searchBox ? <span>{searchBox.Hidden ? '已隐藏' : '已添加'}</span> : button('添加搜索格子', 'search-grid'),
        searchBox ? '在格子管理中调整显示状态、位置和外观。' : '在桌面放置一个可折叠的搜索框。', Grid2X2)}
      {row('搜索快捷键', <GridShortcut label="搜索快捷键" value={options?.SearchShortcut ?? 'Ctrl+Alt+F'}
        disabled={disabled} change={local('search-shortcut')} />, options?.SearchShortcut && !state?.Hotkey && !state?.Isolated
          ? '快捷键未注册，请检查占用或重新录入。' : '清除后仍可从格子菜单或这里打开搜索。', Search)}
    </SettingsGroup>}
    {tab === 'grid-extras' && <GridFold title="搜索结果与来源" icon={ListFilter} id="grid-search-options"
      hint={`最多 ${options?.SearchLimit ?? 100} 项`}>
      {row('默认分类', select('默认搜索分类', options?.SearchCategory ?? 'all',
        [['all', '全部'], ['app', '应用'], ['folder', '文件夹'], ['file', '文件']], local('search-category')))}
      {row('结果上限', select('搜索结果上限', String(options?.SearchLimit ?? 100),
        [['30', '30 项'], ['100', '100 项'], ['200', '200 项']], local('search-limit')))}
      {row('最近搜索', toggle('最近搜索', !!options?.RecentSearches, local('recent-searches')),
        '仅在本次运行中保留最近 12 次打开结果的搜索词。关闭后清空。')}
      {row('开始菜单应用', toggle('搜索开始菜单', options?.SearchStartMenu ?? true, local('search-start-menu')))}
      {row('文件夹内项目', toggle('搜索文件夹内项目', options?.SearchFolders ?? true, local('search-folders')),
        '额外查找格子和桌面文件夹中的第一层内容。')}
      {row('Windows 搜索索引', toggle('Windows 搜索索引', !!state?.SearchIndexed, value => setting('search-index', value),
        disabled || !!state?.Isolated), '补充 Windows 已索引的文件。', HardDrive)}
    </GridFold>}
    {gridPages[tab].map(page)}
    {tab === 'grid-layout' && state?.CapsuleBar && <GridFold title="胶囊栏顺序" icon={Layers} id="grid-capsule-order"
      hint={state.CapsuleOrdered ? '手动排序' : '按位置排序'}>
      {row('排列方式', button('恢复按位置排序', 'capsule-reset-order', disabled || !state.CapsuleOrdered),
        '拖动胶囊调整顺序，拖动把手移动同屏胶囊栏。锁定位置、已隐藏和始终展开的格子不参与。')}
      {state.CapsuleGroups?.flatMap(group => group.map((id, index) => {
        const member = state.Boxes.find(item => item.Id === id);
        const screen = state.Overview?.find(item => item.Id === id)?.Monitor;
        const move = (offset: number) => void run({ Action: 'command', Key: 'capsule-order', Box: id, Value: group[index + offset] });
        return member && <SettingsRow key={id} title={member.Name} description={state.Displays.find(item => item.Id === screen)?.Name} icon={Grid2X2}>
          <button type="button" disabled={busy || index === 0} onClick={() => move(-1)}>前移</button>
          <button type="button" disabled={busy || index === group.length - 1} onClick={() => move(1)}>后移</button>
        </SettingsRow>;
      }))}
      {!state.CapsuleGroups?.length && <p className="grid-explain">当前没有可排列的胶囊。</p>}
    </GridFold>}
    {tab === 'grid-extras' && <GridFold title="定时快照" icon={HardDrive} id="grid-timed-backup"
      hint={options?.BackupHours ? `每 ${options.BackupHours} 小时` : '已关闭'}>
      {row('保存间隔', select('定时快照间隔', String(options?.BackupHours ?? 0),
        [['0', '关闭'], ['1', '1 小时'], ['6', '6 小时'], ['24', '每天']], local('backup-hours')),
        '格子控制器运行时，仅在布局有变化时保存。只保留布局和引用。')}
      {!!options?.BackupHours && row('轮换份数', select('快照轮换份数', String(options.BackupCount),
        [['3', '3 份'], ['5', '5 份'], ['10', '10 份']], local('backup-count')), '减少份数或关闭后，已有快照仍保留。')}
      {state?.BackupError && <p className="notice error" role="alert">定时快照失败 · {state.BackupError}</p>}
      {state?.AutomaticBackups?.map(item => <SettingsRow key={item.Id} title={new Date(item.Time).toLocaleString()}
        description={item.Count + ' 个格子'} icon={HardDrive}>
        {repair?.key === 'restore-timed' && repair.stamp === item.Id ? <>
          <button type="button" disabled={busy} onClick={() => setRepair(undefined)}>取消</button>
          <button type="button" disabled={busy} onClick={() => {
            setRepair(undefined);
            void run({ Action: 'command', Key: 'restore-timed', Value: item.Id });
          }}>确认恢复布局</button>
        </> : <button type="button" disabled={busy} onClick={() => setRepair({ key: 'restore-timed', stamp: item.Id })}>恢复此快照</button>}
      </SettingsRow>)}
    </GridFold>}
    {tab === 'grid-files' && <GridFold id="grid-stack-rules" title="自定义叠放规则" icon={Layers} hint={`${state?.StackRules?.length ?? 0} 条`}>
      {row('按扩展名叠放', <button type="button" disabled={disabled || ruleEdit != null ||
        (state?.StackRules?.length ?? 0) >= 64} onClick={() => setRuleEdit('new')}>添加规则</button>,
        '在文件叠放中选择「自定义格式」后生效，靠前的规则优先。', Files)}
      {ruleEdit === 'new' && <RuleEditor busy={busy} cancel={() => setRuleEdit(undefined)} save={request => void run(request)} />}
      {state?.StackRules?.map((rule, index, all) => ruleEdit === rule.Id
        ? <RuleEditor key={rule.Id} rule={rule} busy={busy} cancel={() => setRuleEdit(undefined)} save={request => void run(request)} />
        : <SettingsRow key={rule.Id} title={rule.Name} description={rule.Extensions.join(' · ')} icon={Layers}>
          <button type="button" disabled={disabled || ruleEdit != null} onClick={() => setRuleEdit(rule.Id)}>编辑</button>
          {(['up', 'down', 'remove'] as const).map(key => <button type="button" key={key}
            disabled={disabled || ruleEdit != null || (key === 'up' && !index) || (key === 'down' && index === all.length - 1)}
            onClick={() => void run({ Action: 'stack', Key: key, Value: rule.Id })}>
            {{ up: '上移', down: '下移', remove: '移除' }[key]}</button>)}
        </SettingsRow>)}
    </GridFold>}
    {tab === 'grid-organize' && <SettingsGroup title="归类规则">
      <p className="grid-explain">用中英文分号分隔规则，例如 *.lnk；报告*.pdf。按列表顺序匹配，留空则跳过该格子。</p>
      {state?.Boxes.flatMap(owner => owner.Tabs.filter(member => !member.Mapped && !member.Search).map(member =>
        <SettingsRow key={member.Id} title={member.Name} description={owner.Tabs.length > 1 ? `所属格子 · ${owner.Name}` : undefined} icon={Grid2X2}>
          {editRules(owner, member)}
        </SettingsRow>))}
      {state && !state.Boxes.some(owner => owner.Tabs.some(member => !member.Mapped && !member.Search)) &&
        <p className="grid-explain">在格子管理中新建普通格子后，即可设置归类规则。</p>}
    </SettingsGroup>}
  </div>;
}
