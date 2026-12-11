import { createRoot } from 'react-dom/client';
import { App } from './App';
import { DesktopProbe } from './DesktopProbe';
import { WidgetFrame } from './WidgetFrame';
import './style.css';
import './app-theme.css';
import './official-gallery.css';
import './settings.css';

const query = new URLSearchParams(location.search);
const probeKind = query.get('desktopProbe');
const probe = probeKind !== null && ['clock', 'card', 'panel', 'trial'].includes(probeKind);
const keyboardOverlay = new URLSearchParams(location.search).get('keyboardOverlay');
const breakOverlay = new URLSearchParams(location.search).get('breakOverlay');
const clipboardPopup = new URLSearchParams(location.search).get('clipboardPopup');
const assistantPanel = new URLSearchParams(location.search).get('assistantPanel');
const jobPanel = new URLSearchParams(location.search).get('jobPanel');
const pomodoroWindow = new URLSearchParams(location.search).get('pomodoroWindow');
if (pomodoroWindow) document.documentElement.dataset.surface = 'pomodoro';
if (jobPanel) document.documentElement.dataset.surface = 'job';
if (assistantPanel) document.documentElement.dataset.surface = 'assistant';
if (clipboardPopup) document.documentElement.dataset.surface = 'clipboard';
if (breakOverlay) document.documentElement.dataset.surface = 'reminder';
if (keyboardOverlay) document.documentElement.dataset.surface = 'keyboard';
if (probe) document.documentElement.dataset.desktopProbe = probeKind;
const root = createRoot(document.getElementById('root')!);
const special = pomodoroWindow ? <WidgetFrame instance={pomodoroWindow} page="clock" />
  : jobPanel ? <WidgetFrame instance={jobPanel} page="job-panel" jobShell />
  : assistantPanel ? <WidgetFrame instance={assistantPanel} page="assistant-panel" assistantShell />
  : clipboardPopup ? <WidgetFrame instance={clipboardPopup} page={query.get('page') ?? 'clipboard-history'} />
  : breakOverlay ? <WidgetFrame instance={breakOverlay} page="break-overlay" />
  : keyboardOverlay ? <WidgetFrame instance={keyboardOverlay} page="keyboard-overlay" />
  : probeKind === 'trial' ? <WidgetFrame probe instance={query.get('instance') ?? ''} />
  : probe ? <DesktopProbe kind={probeKind} /> : null;
if (special) root.render(special);
else if (['panel', 'edge', 'instance', 'detail', 'trial'].some(key => query.has(key))) {
  void import('./PresentationApp').then(({ PresentationApp }) => root.render(<PresentationApp />));
} else root.render(<App />);
