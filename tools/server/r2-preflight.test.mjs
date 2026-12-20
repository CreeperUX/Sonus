// 不需要 Docker / NAS / R2。模拟 inspect 与挂载，用本机 SQLite 跑真实的只读查询。
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, writeFileSync, rmSync, chmodSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { execFileSync, spawnSync } from 'node:child_process';

const script = fileURLToPath(new URL('./r2-preflight.sh', import.meta.url));
test('首次上线和只上传必须分开；不输出凭据和路径', t => {
  const dir = mkdtempSync(join(tmpdir(), 'sonus-r2-check-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const music = join(dir, '音乐 目录'), data = join(dir, 'data');
  mkdirSync(music); mkdirSync(data);
  const song = join(music, 'private.flac'); writeFileSync(song, 'audio');
  const sql = (db, statements) => execFileSync('sqlite3', [join(data, db), statements]);
  sql('navidrome.db', `CREATE TABLE media_file(id,path,library_id,missing,size); CREATE TABLE library(id,path);
    INSERT INTO library VALUES(1,'/music'); INSERT INTO media_file VALUES(1,'private.flac',1,0,5);`);
  sql('sonus-renditions.db', `CREATE TABLE sonus_rendition(gone_since,tier,state,file_size);
    INSERT INTO sonus_rendition VALUES(NULL,'high','ready',4);`);
  writeFileSync(join(dir, 'docker'), `#!/bin/sh
case "$1-$4" in
  exec-*) [ "$STATUS" = running ] || exit 9; echo 'test clock';;
  inspect--f) echo "test-id $STATUS";;
  inspect-*) printf '%s\\n' "$FAKE";;
  *) exit 9;;
esac\n`, { mode: 0o700 });
  const secret = join(dir, 'test-sensitive'); writeFileSync(secret, 'test-sensitive', {mode:0o600});
  function check(phase, settings, ok, {status = phase === 'candidate' ? 'created' : 'running', writable = false} = {}) {
    const fake = [{ Id:'test-id', State:{Running:status==='running', Status:status}, Config:{ Image:'test', Env:['SONUS_RENDITIONS_ENABLED=true', ...settings] },
      Mounts:[{Destination:'/music',Source:music,RW:false}, {Destination:'/data',Source:data,RW:true},
        {Destination:'/run/secrets/sonus-r2', Source:secret, Type:'bind', RW:writable}] }];
    const result = spawnSync('bash', [script, 'Sonus', phase, 'test-bucket'], { encoding:'utf8', env:{ ...process.env, PATH:`${dir}:${process.env.PATH}`, FAKE:JSON.stringify(fake),STATUS:status } });
    const out = result.stdout + result.stderr;
    assert.doesNotMatch(out, /test-sensitive|private\.flac|音乐 目录/);
    assert.equal(result.status, ok ? 0 : 1, out);
    if (ok) assert.match(out, /可用原曲：1 首，5 字节/);
  }
  const keys = ['SONUS_R2_ACCOUNT_ID='+'a'.repeat(32), 'SONUS_R2_BUCKET=test-bucket','SONUS_R2_ACCESS_KEY_ID=test-sensitive','SONUS_R2_SECRET_ACCESS_KEY_FILE=/run/secrets/sonus-r2'];
  const ready = [...keys, 'SONUS_R2_REDIRECT=never'];
  check('before', [], true); check('before', keys.slice(0,1), false); check('upload', [], false);
  check('candidate',ready,true); check('candidate',ready,false,{status:'running'});
  check('candidate',ready,false,{writable:true}); check('candidate',keys,false);
  for (const bad of ['BUCKET=wrong','ENDPOINT=https://other.example','DAILY_UPLOAD=0','UPLOAD_RATE=0','UPLOAD_HOURS=all','DELETE_BRAKE=off','REDIRECT=away']) {
    check('candidate',[...ready,`SONUS_R2_${bad}`],false);
  }
  chmodSync(secret,0o644); check('candidate',ready,false); chmodSync(secret,0o600);
  sql('sonus-mirror.db', 'CREATE TABLE sonus_r2_object(kind,state,size,failures); CREATE TABLE sonus_r2_day(day,bytes);');
  check('before', [], false); check('upload', keys, false);
  check('candidate',ready,false); check('upload', ready, true);
  check('upload', [...ready, 'SONUS_R2_SECRET_ACCESS_KEY=test-sensitive'], false);
  rmSync(song); check('upload', ready, false);
});
