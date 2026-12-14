import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

export const gridPatch = fileURLToPath(new URL('../src-tauri/desktop-grid-winui/deskbox.patch', import.meta.url));

// 只把主设置实际使用的分区和说明打进网页，完整上游目录留在固定补丁中。
const Groups = {
  'grid-general': [],
  'grid-files': ['AppearanceDetail', 'FileDisplaySettings', 'FileStackSettings'],
  'grid-appearance': ['Appearance', 'AppearanceMaterialSettings', 'AppearanceDensitySettings', 'AppearanceWindowSettings'],
  'grid-layout': ['CapsuleMode', 'CapsuleOverridesSettings', 'WidgetGroups', 'Interaction', 'Displays'],
  'grid-organize': ['DesktopOrganizationSettings'],
  'grid-extras': ['SearchSettings', 'BackupRestoreSettings'],
};

const gridSectionTitles: Record<string, string> = {
  Appearance: '格子主题', AppearanceDetail: '文件夹', AppearanceMaterialSettings: '材质、背景与边框',
  AppearanceWindowSettings: '标题栏与默认尺寸', CapsuleOverridesSettings: '单格展开设置',
  Interaction: '打开与吸附', DesktopOrganizationSettings: '自动整理', SearchSettings: 'Everything 搜索',
  BackupRestoreSettings: '本机布局与快照',
};

const gridLabels: Record<string, [string, string]> = {
  'Settings.Theme.Title': ['格子主题', '只改变桌面格子的明暗，不改变主界面。'],
  'Settings.Density.Scale.Title': ['整体密度', '调整格子内的行距和留白。'],
  'Settings.HideShortcutArrow.Title': ['隐藏快捷方式小箭头', '仅影响格子中的图标。'],
  'Settings.InteractiveWidgetChrome.Title': ['标题栏样式', '调整文件格子标题栏的显示方式。'],
  'Settings.Opacity.Title': ['背景不透明度', '数值越高，背景越实。单格设置优先。'],
  'Settings.Capsule.Overrides.Empty.Title': ['单格设置', '在格子管理中可分别调整展开方式、方向和宽度。'],
  'Settings.WidgetGroups.Existing.Empty.Title': ['已有格子组', '在格子管理的标签分组中合并或拆分。'],
  'Settings.Displays.MoveAll': ['移动全部格子', '将已有格子绑定到所选显示器。'],
  'Settings.DataBackup.Export': ['本地布局文件', '导出或导入位置、外观、规则和文件引用。'],
  'DesktopOrganization.Auto.Title': ['自动整理新文件', '仅整理开启后新增的文件。已有文件可通过「预览归类」整理。'],
};

type Row = { Key: string; Title: string; Description?: string; Children?: Row[] };
type Page = { Title: string; Rows: Row[] };
const keep: Record<string, string[]> = {
  Appearance: ['Settings.Theme.Title', 'Settings.Accent.Source.Title'],
  AppearanceDetail: ['Settings.FileWidget.FolderOpenBehavior.Title'],
  Interaction: ['Settings.OpenMethod.Title', 'Settings.Interaction.Hover.Title', 'Settings.ResizeSnap.Title'],
  Displays: ['Settings.Displays.MoveAll', 'Settings.Displays.NewWidgets.Header'],
  DesktopOrganizationSettings: ['DesktopOrganization.Auto.Title'],
  SearchSettings: ['Settings.Search.Everything.Title'],
  BackupRestoreSettings: ['Settings.DataBackup.Snapshots.Title', 'Settings.DataBackup.Export'],
};
const excluded = new Set([
  'Settings.Capsule.Direction.Title', 'Settings.Capsule.Overrides.Title', 'Settings.FileStacks.Custom.Rules.Title',
  'Settings.DisplayWidgetChrome.Title', 'Settings.SystemTransparency.Title', 'Settings.WindowShadow.Title',
]);

function visibleRows(rows: Row[]): Row[] {
  return rows.filter(row => !excluded.has(row.Key)).map(({ Key, Title, Description, Children }) => ({
    Key, Title: gridLabels[Key]?.[0] ?? Title, Description: gridLabels[Key]?.[1] ?? Description,
    Children: Children && visibleRows(Children),
  }));
}

export function readGridSettingsCatalog() {
  const patch = readFileSync(gridPatch, 'utf8');
  const catalog = patch.split('+++ b/src/DeskBox/Views/ReferenceSettingsCatalog.json')[1]?.split('\ndiff --git ')[0];
  if (!catalog) throw new Error('桌面格子设置目录缺失');
  const json = catalog.split(/\r?\n/).filter(line => line.startsWith('+')).map(line => line.slice(1)).join('\n');
  const source: Record<string, Page> = JSON.parse(json).Pages;
  const Pages: Record<string, Page> = {};
  for (const id of Object.values(Groups).flat()) {
    const page = source[id];
    if (!page) throw new Error('桌面格子设置分区缺失 ' + id);
    const rows = page.Rows.filter(row => !keep[id] || keep[id].includes(row.Key));
    Pages[id] = { Title: gridSectionTitles[id] ?? page.Title, Rows: visibleRows(rows) };
  }
  return { Groups, Pages };
}
