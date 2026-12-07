declare module 'virtual:desktop-grid-settings' {
  type Row = { Key: string; Title: string; Description?: string; Route?: string; Children?: Row[] };
  const catalog: { Pages: Record<string, { Title: string; Rows: Row[] }> };
  export default catalog;
}
