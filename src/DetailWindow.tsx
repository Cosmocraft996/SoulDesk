import { useEffect, useRef } from 'react';
import { mountDetailWindow } from './mount-detail';

export function DetailWindow({ instance, initialPage }: { instance: string; initialPage: string }) {
  const root = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (root.current) return mountDetailWindow(root.current, instance, initialPage);
  }, [instance, initialPage]);
  return <div ref={root} />;
}
