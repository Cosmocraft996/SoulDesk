import { mountDetailWindow } from './mount-detail';
import './style.css';
import './app-theme.css';

const query = new URLSearchParams(location.search);
document.documentElement.dataset.surface = 'detail';
const dispose = mountDetailWindow(
  document.getElementById('root')!, query.get('detail') ?? '', query.get('page') ?? 'quotes',
);
window.addEventListener('pagehide', dispose, { once: true });
