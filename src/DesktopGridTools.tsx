import { useState } from 'react';

export type GridDisplay = { Id: string; Name: string; Primary: boolean; X: number; Y: number; Width: number; Height: number; Scale: number };
export type GridPlacement = { Id: string; Monitor: string; Offline: boolean; X: number; Y: number; Width: number; Height: number };

export function GridDisplayMap({ screens, placements, boxes, selected, onSelect }: {
  screens: GridDisplay[]; placements: GridPlacement[]; boxes: { Id: string; Name: string; Hidden: boolean }[];
  selected: string; onSelect: (id: string) => void;
}) {
  const displays = screens.filter(screen => screen.Width > 0 && screen.Height > 0);
  if (!displays.length) return null;
  const left = Math.min(...displays.map(screen => screen.X));
  const top = Math.min(...displays.map(screen => screen.Y));
  const width = Math.max(...displays.map(screen => screen.X + screen.Width)) - left;
  const height = Math.max(...displays.map(screen => screen.Y + screen.Height)) - top;
  const active = displays.find(screen => screen.Id === selected) ?? displays.find(screen => screen.Primary) ?? displays[0];
  const members = placements.filter(item => item.Monitor === active.Id).map(item => {
    const box = boxes.find(box => box.Id === item.Id);
    return box ? `${box.Name}${box.Hidden ? '（隐藏）' : item.Offline ? '（临时）' : ''}` : '';
  }).filter(Boolean);
  const css = (item: GridDisplay | GridPlacement, x: number, y: number, w: number, h: number) => ({
    left: (item.X - x) * 100 / w + '%', top: (item.Y - y) * 100 / h + '%',
    width: item.Width * 100 / w + '%', height: item.Height * 100 / h + '%',
  });
  return <div className="grid-displays">
    <div className="grid-screen-map" role="group" aria-label="显示器排列" style={{ aspectRatio: width / height, width: Math.min(600, 156 * width / height) }}>
      {displays.map((screen, i) => <button type="button" key={screen.Id} style={css(screen, left, top, width, height)}
        aria-label={screen.Name} aria-pressed={screen.Id === active.Id} onClick={() => onSelect(screen.Id)}>
        {placements.filter(item => item.Monitor === screen.Id && !boxes.find(box => box.Id === item.Id)?.Hidden).map(item =>
          <i key={item.Id} aria-hidden style={css(item, screen.X, screen.Y, screen.Width, screen.Height)} />)}
        <b>{i + 1}</b>
      </button>)}
    </div>
    <strong>{active.Name} · {active.Scale}%</strong>
    <p>{members.join('、') || '没有格子'}</p>
  </div>;
}

export function GridShortcut({ label, value, disabled, change }: {
  label: string; value: string; disabled: boolean; change: (value: string) => void;
}) {
  const [recording, setRecording] = useState(false);
  const [tip, setTip] = useState('');
  function stop() { setRecording(false); setTip(''); }
  return <div className="grid-key">
    <button type="button" aria-label={label} aria-pressed={recording} disabled={disabled}
      onClick={event => { event.currentTarget.focus(); if (recording) stop(); else setRecording(true); }}
      onBlur={stop} onKeyDown={event => {
        if (!recording || event.key === 'Tab') return;
        event.preventDefault();
        event.stopPropagation();
        if (event.key === 'Escape') { stop(); return; }
        if (event.repeat || ['Control', 'Alt', 'Shift', 'Meta'].includes(event.key)) return;
        const held = [event.ctrlKey && 'Ctrl', event.altKey && 'Alt', event.shiftKey && 'Shift'].filter(Boolean);
        const key = event.code.replace(/^(Key|Digit)/, '');
        if (event.metaKey || (!/^F([1-9]|10|11)$/.test(key) && !(held.length >= 2 && /^[A-Z0-9]$/.test(key)))) {
          setTip('请按 F1～F11，或两个修饰键加字母或数字。');
          return;
        }
        const shortcut = [...held, key].join('+');
        if (['Alt+F4', 'Ctrl+F4', 'Shift+F10'].includes(shortcut)) {
          setTip('请保留关闭窗口和打开菜单的快捷键，换一个组合。');
          return;
        }
        stop();
        change(shortcut);
      }}>{recording ? '请按快捷键…' : value || '录入快捷键'}</button>
    {value && <button type="button" disabled={disabled} aria-label={'清除' + label} onClick={() => change('')}>清除</button>}
    {recording && <small role="status">{tip || '按 Esc 取消'}</small>}
  </div>;
}
