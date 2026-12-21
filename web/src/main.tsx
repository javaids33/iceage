import React from 'react';
import ReactDOM from 'react-dom/client';
import App from './App';
import './styles/theme.css';

if (__ICEAGE_PLAY__) {
  void import('./play/PlayChrome').then((m) => m.mountPlay());
} else if (__ICEAGE_DEMO__) {
  void import('./demo/DemoChrome').then((m) => m.mountDemo());
}

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>
);
