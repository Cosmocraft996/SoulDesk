import { useCallback, useEffect, useRef, useState } from 'react';
import { isTauri } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { invoke } from './host';
import type { Snapshot } from './HostWindow';

export function useHostSnapshot(mode: 'management' | 'display') {
  const [data, setData] = useState<Snapshot>();
  const [message, setMessage] = useState('');
  const snapshotRequest = useRef(0);
  const refresh = useCallback(async () => {
    const request = ++snapshotRequest.current;
    try {
      const snapshot = await invoke<Snapshot>('snapshot');
      if (request === snapshotRequest.current) setData(snapshot);
    } catch (error) {
      if (request === snapshotRequest.current) setMessage(String(error));
    }
  }, []);
  useEffect(() => {
    if (!isTauri()) return;
    let active = true;
    const sync = () => {
      if (active && (mode === 'display' || document.visibilityState !== 'hidden')) void refresh();
    };
    const off = listen('host:changed', sync);
    const first = () => { if (active) void refresh(); };
    void off.then(first, first);
    const timer = mode === 'management' ? setInterval(sync, 3000) : undefined;
    if (mode === 'management') document.addEventListener('visibilitychange', sync);
    return () => {
      active = false;
      snapshotRequest.current++;
      clearInterval(timer);
      document.removeEventListener('visibilitychange', sync);
      void off.then(unlisten => unlisten(), () => {});
    };
  }, [refresh, mode]);
  return { data, refresh, message, setMessage };
}
