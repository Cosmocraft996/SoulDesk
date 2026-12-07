import test from 'node:test';
import assert from 'node:assert/strict';
import { repositoryPolicyErrors } from './repository-policy.mjs';

const lockfiles = ['pnpm-lock.yaml', 'src-tauri/Cargo.lock'];

test('锁文件必须由 Git 跟踪，路径与大小写必须匹配', () => {
  assert.deepEqual(repositoryPolicyErrors(lockfiles), []);
  assert.match(repositoryPolicyErrors(['pnpm-lock.yaml', 'src-tauri/cargo.lock'])[0], /src-tauri\/Cargo\.lock/);
  assert.equal(repositoryPolicyErrors(['src-tauri/Cargo.lock', 'examples/pnpm-lock.yaml']).length, 1);
});

test('拒绝已被强制暂存的本地数据和私钥文件，允许环境示例与测试夹具源码', () => {
  const allowed = [...lockfiles, '.env.example', 'tests/.env.fixture.example', 'tests/fixtures/minimal.json', 'sdk/host.js'];
  assert.deepEqual(repositoryPolicyErrors(allowed), []);

  const prohibited = ['artifacts/测试报告.json', 'data/导出.json', 'scripts/.env.local', 'tests/user.sqlite-wal', 'sign/update.KEY'];
  const errors = repositoryPolicyErrors([...allowed, ...prohibited]);
  assert.equal(errors.length, prohibited.length);
  for (const path of prohibited) assert.ok(errors.some(message => message.endsWith(path)), path);
});
