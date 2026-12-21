// 在保有原测试签名的电脑运行。只生成本地候选包，不读取私钥内容，不上传、不创建 Release。
import { execFileSync } from 'node:child_process';
import { constants, copyFileSync, existsSync, mkdirSync, readFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { homedir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const android = fileURLToPath(new URL('../', import.meta.url));
const win = process.platform === 'win32';
const previous = '07f9527ad72b1d8fabdb30da44f8f3a65c522ef6e57948c3d820b4a834666b89'; // android-v0.6.0-test.1
const sdk = process.env.ANDROID_HOME || process.env.ANDROID_SDK_ROOT || (win && process.env.LOCALAPPDATA && join(process.env.LOCALAPPDATA, 'Android', 'Sdk'));
if (!sdk) throw Error('请设置 ANDROID_HOME，指向 Android SDK。');
const tools = join(sdk, 'build-tools', '37.0.0');
const aapt = join(tools, win ? 'aapt.exe' : 'aapt');
const signer = join(tools, 'lib', 'apksigner.jar');
const java = process.env.JAVA_HOME ? join(process.env.JAVA_HOME, 'bin', win ? 'java.exe' : 'java') : 'java';
if (!existsSync(aapt) || !existsSync(signer)) throw Error('需要 Android SDK Build Tools 37.0.0。');
const settings = readFileSync(join(android, 'app/build.gradle.kts'), 'utf8');
const version = settings.match(/^\s*versionName\s*=\s*"(\d+\.\d+\.\d+)"/m)?.[1];
const code = Number(settings.match(/^\s*versionCode\s*=\s*(\d+)/m)?.[1]);
if (!version || !(code > 10)) throw Error('版本必须高于测试版 0.6.0（10）。');
const input = process.argv[2];
const apk = input ? resolve(input) : join(android, 'app/build/outputs/apk/preview/app-preview.apk');
const output = join(android, 'dist', `Sonus-Android-${version}-test.apk`);
if (existsSync(output)) throw Error('目标 APK 已存在，请先核对原文件并移至其他位置。');
if (!input) {
  const config = process.env.ANDROID_USER_HOME || join(homedir(), '.android');
  if (!existsSync(join(config, 'debug.keystore'))) throw Error('找不到原测试签名，请在上次发版电脑上运行；不要新建或上传私钥。');
  if (win) execFileSync('cmd.exe', ['/d','/c','gradlew.bat :app:assemblePreview --console=plain'], { cwd:android, stdio:'inherit' });
  else execFileSync('./gradlew', [':app:assemblePreview', '--console=plain'], { cwd:android, stdio:'inherit' });
}
const check = (cmd,args) => execFileSync(cmd,args,{cwd:android,encoding:'utf8',maxBuffer:8*1024*1024});
const certs = check(java,['-jar',signer,'verify','--print-certs',apk]);
const digests = [...certs.matchAll(/^Signer #\d+ certificate SHA-256 digest:\s*([0-9a-f]{64})\s*$/gim)];
if (digests.length !== 1 || digests[0][1].toLowerCase() !== previous) throw Error('签名与已发布测试版不一致，禁止发布。');
const info = check(aapt,['dump','badging',apk]);
const pkg = info.match(/^package: name='([^']+)' versionCode='(\d+)' versionName='([^']+)'/m);
if (!pkg || pkg[1] !== 'com.creeperux.sonus.debug' || Number(pkg[2]) !== code || pkg[3] !== version || /^application-debuggable/m.test(info)) {
  throw Error('安装包标识、版本或构建类型不符，请使用 preview。');
}
mkdirSync(join(android,'dist'),{recursive:true});
copyFileSync(apk,output,constants.COPYFILE_EXCL);
console.log('原签名和包信息校验通过：', output);
console.log('SHA-256:',createHash('sha256').update(readFileSync(output)).digest('hex'));
