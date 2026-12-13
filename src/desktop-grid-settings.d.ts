declare module 'virtual:desktop-grid-settings' {
  type Row = { Key: string; Title: string; Description?: string; Children?: Row[] };
  const catalog: {
    Groups: Record<import('./SettingsLayout').GridTab, string[]>;
    Pages: Record<string, { Title: string; Rows: Row[] }>;
  };
  export default catalog;
}
