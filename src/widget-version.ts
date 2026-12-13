import appPackage from '../package.json' with { type: 'json' };

export const hostVersion = appPackage.version;

export interface WidgetVersionSnapshot {
  instances: { id: string; packageId: string }[];
  packages: { id: string; digest?: string; version?: string }[];
}

export function widgetVersion(data: WidgetVersionSnapshot | undefined, instance: string) {
  const packageId = data?.instances.find(item => item.id === instance)?.packageId;
  const pkg = data?.packages.find(item => item.id === packageId);
  return pkg?.digest ?? pkg?.version;
}
