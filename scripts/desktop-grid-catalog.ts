import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

export const gridPatch = fileURLToPath(new URL('../src-tauri/desktop-grid-winui/deskbox.patch', import.meta.url));

// 读取 WinUI 补丁中的目录，主设置和原有界面使用同一份条目。
export function readGridSettingsCatalog() {
  const patch = readFileSync(gridPatch, 'utf8');
  const catalog = patch.split('+++ b/src/DeskBox/Views/ReferenceSettingsCatalog.json')[1]?.split('\ndiff --git ')[0];
  if (!catalog) throw new Error('桌面格子设置目录缺失');
  const json = catalog.split(/\r?\n/).filter(line => line.startsWith('+')).map(line => line.slice(1)).join('\n');
  return JSON.parse(json);
}
