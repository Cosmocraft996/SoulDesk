import { execFileSync } from 'node:child_process';
import { pathToFileURL } from 'node:url';

const applicationLocks = ['pnpm-lock.yaml', 'src-tauri/Cargo.lock'];
const localDirectories = /^(?:artifacts|backups|data|logs|output|playwright-report|test-results)\//i;
const localFile = /(?:^|\/)(?:\.env(?:\.[^/]+)?|[^/]+\.(?:sqlite3?|db)(?:-(?:shm|wal|journal))?|[^/]+\.(?:key|pfx|p12))$/i;
const environmentExample = /(?:^|\/)\.env(?:\.[^/]+)?\.example$/i;

export function repositoryPolicyErrors(trackedPaths) {
  const tracked = new Set(trackedPaths);
  const missing = applicationLocks.filter(path => !tracked.has(path))
    .map(path => `应用依赖锁文件必须纳入版本库：${path}`);
  const prohibited = [...tracked].filter(path => localDirectories.test(path) ||
    (localFile.test(path) && !environmentExample.test(path)))
    .sort().map(path => `本地运行数据、诊断产物或私有凭据文件不得纳入版本库：${path}`);
  return [...missing, ...prohibited];
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const tracked = execFileSync('git', ['ls-files', '--cached', '-z'], {
    cwd: new URL('../', import.meta.url),
    encoding: 'utf8',
  });
  const errors = repositoryPolicyErrors(tracked.split('\0').filter(Boolean));
  if (errors.length) {
    console.error(errors.join('\n'));
    process.exitCode = 1;
  }
}
