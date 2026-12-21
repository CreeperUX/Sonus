#!/usr/bin/env bash
# 只读检查 Unraid 上的 Sonus：不打印环境值、凭证、曲目、对象名或宿主机路径。
# 在 NAS 上运行 bash r2-preflight.sh [容器名] [before|candidate|upload] [预期桶名]，也可通过 SSH 标准输入传入。
set -euo pipefail
container=${1:-Sonus}
phase=${2:-before}
bucket=${3:-}
[[ $container =~ ^[a-zA-Z0-9][a-zA-Z0-9_.-]*$ ]] && [[ $phase == before || $phase == candidate || $phase == upload ]] || { printf '用法：r2-preflight.sh [容器名] [before|candidate|upload] [预期桶名]\n' >&2; exit 2; }
if [[ $phase != before && ! $bucket =~ ^[a-z0-9][a-z0-9-]{1,61}[a-z0-9]$ ]]; then printf '请明确指定预期私有桶名。\n' >&2; exit 2; fi
fail() { printf '未通过：%s\n' "$1" >&2; exit 1; }
for tool in docker jq sqlite3; do command -v "$tool" >/dev/null || fail "需要 $tool"; done
# 只保留统计所需的字段。配置有值并不证明密钥有效，S3 健康状态需单独核对。
info=$(docker inspect --type container "$container" | jq -ce --arg expected "$bucket" '.[0] |
  (.Config.Env | map(capture("^(?<name>[^=]+)=(?<value>.*)$") | select(.value != "") | {key:.name,value:.value}) | from_entries) as $e |
  {id:.Id,running:.State.Running,status:.State.Status,image:.Config.Image,
   matches:($e.SONUS_R2_BUCKET==$expected and $e.SONUS_R2_ENDPOINT==null and ($e.SONUS_R2_ACCOUNT_ID // "" | test("^[0-9a-fA-F]{32}$"))),
   secretMount:[.Mounts[] | select(.Destination==$e.SONUS_R2_SECRET_ACCESS_KEY_FILE and .Type=="bind" and .RW==false) | .Source],
   limits:((($e.SONUS_R2_DAILY_UPLOAD // "20GB")=="20GB") and (($e.SONUS_R2_UPLOAD_RATE // "2MB")=="2MB") and (($e.SONUS_R2_UPLOAD_HOURS // "00:00-07:00")=="00:00-07:00") and (($e.SONUS_R2_DELETE_BRAKE // "10%")=="10%")),
   paths:[.Mounts[] | select(.Destination=="/data" or .Destination=="/music") | {target:.Destination,source:.Source,rw:.RW}],
   mirror:([$e.SONUS_R2_ACCOUNT_ID // $e.SONUS_R2_ENDPOINT, $e.SONUS_R2_BUCKET, $e.SONUS_R2_ACCESS_KEY_ID, $e.SONUS_R2_SECRET_ACCESS_KEY_FILE // $e.SONUS_R2_SECRET_ACCESS_KEY] | map(select(.!=null)) | length),
   fileOnly:($e.SONUS_R2_SECRET_ACCESS_KEY_FILE!=null and $e.SONUS_R2_SECRET_ACCESS_KEY==null),
   direct:($e.SONUS_R2_REDIRECT // "away"), renditions:($e.SONUS_RENDITIONS_ENABLED=="true"),
   standardPaths:(($e.ND_DATAFOLDER // "/data")=="/data" and ($e.ND_MUSICFOLDER // "/music")=="/music" and $e.ND_DBPATH==null)}')
field() { jq -er "$1" <<<"$info"; }
field '.standardPaths and (.paths|length==2)' >/dev/null || fail '不是预期的 /data、/music 布局，请人工核对。'
if [[ $phase == candidate ]]; then
  field '.status=="created" and .running==false' >/dev/null || fail '候选容器必须处于已创建、从未启动的状态。'
else
  field .running >/dev/null || fail '容器未运行。'
fi
id=$(field .id)
data=$(field '.paths[]|select(.target=="/data" and .rw)|.source') || fail '/data 不是可写挂载。'
music=$(field '.paths[]|select(.target=="/music")|.source') || fail '缺少 /music 挂载。'
[[ $data == /* && $music == /* && $data != "$music" && -d $data && -d $music ]] || fail '数据或音乐目录不可用。'
printf '容器：%s，镜像：%s\n' "$container" "$(field .image)"
if [[ $phase != candidate ]]; then docker exec "$id" date '+容器当前时间：%F %T %Z (%z)' </dev/null; fi
sql() { [[ -s $data/$1 ]] || fail "缺少 $1"; sqlite3 -readonly -bail -cmd '.timeout 5000' "$data/$1" "$2"; }
tracks=$(sql navidrome.db 'SELECT count(*),coalesce(sum(size),0) FROM media_file WHERE missing=0;')
[[ ${tracks%%|*} -gt 0 ]] || fail '没有可用曲目。'
printf '可用原曲：%s 首，%s 字节\n' "${tracks%%|*}" "${tracks#*|}"
# 数据库里有记录并不代表阵列实际挂载成功，核查至少一条真实路径。
sample=$(sql navidrome.db "SELECT m.path FROM media_file m JOIN library l ON m.library_id=l.id WHERE m.missing=0 AND rtrim(l.path,'/')='/music' AND m.path NOT LIKE '/%' AND ('/'||m.path||'/') NOT LIKE '%/../%' ORDER BY m.id LIMIT 1;")
[[ -n $sample && -s $music/$sample ]] || fail '首个曲库样本与 /music 挂载不匹配，禁止据此开启镜像。'
field .renditions >/dev/null || fail '播放库未启用。'
high=$(sql sonus-renditions.db "SELECT count(*),coalesce(sum(file_size),0) FROM sonus_rendition WHERE gone_since IS NULL AND tier='high' AND state='ready';")
printf '高档播放版：%s 首，%s 字节\n' "${high%%|*}" "${high#*|}"
mirror=$(field .mirror)
printf '镜像必需设置：%s/4\n' "$mirror"
if [[ $phase == before ]]; then
  [[ $mirror == 0 && ! -e $data/sonus-mirror.db ]] || fail '已有镜像设置或账本；不要重复初始化。'
else
  [[ $mirror == 4 && $(field .direct) == never ]] || fail '不是明确的只上传阶段（必须设为 never）。'
  field .matches >/dev/null || fail '桶名不符、账户格式异常或指定了其他 S3 端点。'
  field .limits >/dev/null || fail '限速、上传时段、日上限或删除保护与首轮计划不符。'
  field '.fileOnly and (.secretMount|length==1)' >/dev/null || fail '必须单独只读挂载密钥文件，不允许明文环境变量。'
  secret=$(field '.secretMount[0]')
  [[ -f $secret && -s $secret && ! -L $secret ]] || fail '密钥文件缺失、为空或是符号链接。'
  mode=$(stat -c %a "$secret" 2>/dev/null || stat -f %Lp "$secret")
  [[ $mode == 600 ]] || fail '密钥文件权限应为 0600。'
  if [[ $phase == candidate ]]; then
    [[ ! -e $data/sonus-mirror.db ]] || fail '已存在账本，请确认桶与账本的对应关系。'
  else
    sql sonus-mirror.db "SELECT kind,state,count(*),sum(size),sum(failures>0) FROM sonus_r2_object GROUP BY kind,state; SELECT day,bytes FROM sonus_r2_day ORDER BY day DESC LIMIT 7;"
  fi
fi
[[ $(docker inspect --type container -f '{{.Id}} {{.State.Status}}' "$container") == "$id $(field .status)" ]] || fail '检查期间容器已更换或状态已变化。'
printf '本机预检通过（%s），未检查云端权限或执行上传。\n' "$phase"
