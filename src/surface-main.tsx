import { createRoot } from 'react-dom/client';
import { PresentationApp } from './PresentationApp';
import './style.css';
import './app-theme.css';

createRoot(document.getElementById('root')!).render(<PresentationApp />);
