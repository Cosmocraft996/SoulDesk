import { spawnSync } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { mkdirSync, readFileSync, readdirSync, realpathSync, statSync, writeFileSync } from 'node:fs';
import { arch, release } from 'node:os';
import { basename, dirname, join, resolve, sep } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { comparePanels } from './compare-panel-residency.mjs';

const [before, after, packages, cache, order] = process.argv.slice(2);
if (!cache || process.argv.length > 7 || (order && order !== '--reverse')) {
  throw new Error('用法：pnpm verify:panel-regression <旧宿主> <新宿主> <单个行情 ZIP 所在目录> <隔离缓存> [--reverse]');
}
const artifacts = realpathSync('artifacts');
function local(file, name) {
  const path = realpathSync(file);
  if (!path.startsWith(artifacts + sep) || basename(path) !== name || !statSync(path).isFile()) {
    throw new Error('只接受项目 artifacts 内的 ' + name);
  }
  return path;
}
const sha = path => createHash('sha256').update(readFileSync(path)).digest('hex');
const hosts = { before: local(before, 'souldesk.exe'), after: local(after, 'souldesk.exe') };
const source = local(cache, 'market-cache.sqlite');
if (!statSync(join(dirname(source), 'isolated-test-data.marker')).isFile()) throw new Error('缺少隔离标识');
const dir = realpathSync(packages);
function packageInfo() {
  const zips = readdirSync(dir).filter(name => name.toLowerCase().endsWith('.zip'));
  if (zips.length !== 1 || !/^local\.souldesk\.market-.+\.zip$/i.test(zips[0])) throw new Error('请只放一个行情组件 ZIP');
  return { name: zips[0], sha256: sha(join(dir, zips[0])) };
}
const folder = join(artifacts, 'desktop-integration-panel-regression-' + randomUUID());
mkdirSync(folder);
const report = join(folder, 'comparison.json');
const seed = join(folder, 'market-cache.sqlite');
// 已结束的隔离运行也可能留下 WAL。先冻结一份一致快照，两次都读这一份。
const db = new DatabaseSync(source, { readOnly: true });
try {
  const rows = db.prepare('SELECT count(*) AS n FROM candle_cache WHERE series=?').get('binance/usd_m/BTCUSDT/Last/1h');
  if (rows.n < 2) throw new Error('热开对照需要 BTCUSDT 小时线，请另用 --cold-detail 验证冷详情');
  db.prepare('VACUUM INTO ?').run(seed);
} finally { db.close(); }
writeFileSync(join(folder, 'isolated-test-data.marker'), '', { flag: 'wx' });
const identify = () => ({ before: sha(hosts.before), after: sha(hosts.after), market: packageInfo(), cache: sha(seed) });
const inputs = identify();
if (inputs.before === inputs.after) throw new Error('两份宿主字节相同');
const result = { status: 'running', inputs, system: [process.platform, release(), arch(), process.version], runs: [] };
const save = () => writeFileSync(report, JSON.stringify(result, null, 2));
console.log(report);
const raw = {};
try {
  for (const role of order ? ['after', 'before'] : ['before', 'after']) {
    const run = { role, started: new Date().toISOString() };
    result.runs.push(run);
    save();
    const child = spawnSync(process.execPath, [resolve('scripts/verify-panel-residency.mjs'), hosts[role], dir,
      'hidden-panel-early', seed], { encoding: 'utf8', windowsHide: true });
    run.finished = new Date().toISOString();
    run.exitCode = child.status;
    run.report = /^hidden-panel-early (.+\.json)\r?$/m.exec(child.stdout ?? '')?.[1];
    writeFileSync(join(folder, role + '.log'), [child.stdout, child.stderr, child.error?.message].join('\n'));
    if (JSON.stringify(inputs) !== JSON.stringify(identify())) throw new Error('采样期间输入发生变化');
    if (run.report && !child.status && !child.error) raw[role] = JSON.parse(readFileSync(run.report, 'utf8'));
    save();
  }
  if (result.runs.some(run => run.exitCode !== 0 || !raw[run.role])) throw new Error('至少一轮未通过，已保留原始报告和日志');
  result.comparison = comparePanels(raw.before, raw.after);
  result.status = 'passed';
  console.log(JSON.stringify(result.comparison, null, 2));
} catch (error) {
  result.status = 'failed';
  result.error = error.message;
  throw error;
} finally { save(); }
