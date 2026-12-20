// 本地验收用播放库。使用仓库的实际 FLAC 音调、Ogg/Opus 音频帧及 MP3，不把 WAV 改后缀冒充播放版。
import { createServer } from 'node:http';
import { flac, opus, mp3 } from '../../tools/fixtures/lib/formats.mjs';
const mode = process.argv[2] ?? 'normal';
const songs = [{id:'first',title:'第一首',artist:'Sonus',album:'声学校验',suffix:'flac',duration:3},
               {id:'second',title:'第二首',artist:'Sonus',album:'声学校验',suffix:'flac',duration:8}];
if (mode.startsWith('live')) songs[0].duration=24;
const cache = new Map(), events = []; let version=1;
const audio = (id,fmt,offset) => {
  const key=[id,fmt,offset].join(':'); if(!cache.has(key)) {
    const seconds=Math.max(1,songs.find(s=>s.id===id).duration-offset);
    cache.set(key,({flac,opus,mp3})[fmt]({seconds,tags:{title:id},freq:id==='first'?330:660}));
  } return cache.get(key);
};
const server=createServer(async (req,res)=>{
  const u=new URL(req.url,'http://127.0.0.1'), q=u.searchParams, op=u.pathname.replace(/^\/rest\//,'').replace(/\.view$/,'');
  const json=body=>{res.writeHead(200,{'Content-Type':'application/json'});res.end(JSON.stringify(body));};
  if(u.pathname==='/events') return json(events);
  if(req.method==='POST') {let b='';for await(const chunk of req)b+=chunk; for(const [k,v] of new URLSearchParams(b))q.append(k,v);}
  const ok=extra=>json({'subsonic-response':{status:'ok',version:'1.16.1',...extra}}), id=q.get('id');
  switch(op) {
  case 'ping':case 'getPlayQueue':case 'savePlayQueue': return ok({});
  case 'scrobble':events.push({op,id,submitted:q.get('submission')});return ok({});
  case 'search3':return ok({searchResult3:{song:q.get('songOffset')==='0'?songs:[]}});
  case 'getOpenSubsonicExtensions':return ok({openSubsonicExtensions:[{name:'sonusRenditions',versions:[1]}]});
  case 'getSonusRenditions':return ok({sonusRenditions:{enabled:true,songs:[{id,sourceFormat:'flac',sourceLossless:true,sourceSampleRate:44100,sourceBitDepth:16,loudness:{trackLufs:-20,trackPeak:0.5},renditions:[]}]}});
  case 'stream':break;
  default:return ok({});
  }
  if(!songs.some(s=>s.id===id)){res.writeHead(404);res.end();return;}
  if(mode==='mirror-expired') {
    const mirror=q.get('sonusMirror'); events.push({op:'route',method:req.method,id,mirror});
    if(mirror==='1'){res.writeHead(403);res.end();return;}
  }
  const tier=q.get('sonusQuality'); const live=mode.startsWith('live') && !!tier; const offset=live?Number(q.get('timeOffset')||0):0;
  const fmt=live||(!tier && q.get('format')==='mp3')?'mp3':!tier||tier==='original'||tier==='lossless'?'flac':'opus';
  const data=mode==='broken'&&tier?Buffer.alloc(1024,0):audio(id,fmt,offset);
  const range=req.headers.range, validator=req.headers['if-range'];
  if (mode==='changed' && req.method==='GET' && version===1) version++;
  const tag=`"${id}-v${version}-${fmt}"`;
  let begin=0,end=data.length-1,code=200;
  const headers={'Content-Type':({flac:'audio/flac',opus:'audio/ogg',mp3:'audio/mpeg'})[fmt],ETag:tag,'Accept-Ranges':live?'none':'bytes',
    'X-Sonus-Quality':live?'transcode':tier??'transcode','X-Sonus-Format':fmt,'X-Sonus-Sample-Rate':fmt==='flac'?'44100':'48000'};
  if(fmt==='flac') headers['X-Sonus-Bit-Depth']='16'; else headers['X-Sonus-Bit-Rate']=fmt==='opus'?'160':'128';
  if(range && !live && (!validator || validator===tag)) {
    const match=/^bytes=(\d+)-(\d*)$/.exec(range); if(!match){res.writeHead(416);res.end();return;}
    begin=Number(match[1]); end=match[2]?Math.min(end,Number(match[2])):end;
    if(begin>end){res.writeHead(416,{'Content-Range':`bytes */${data.length}`});res.end();return;}
    headers['Content-Range']=`bytes ${begin}-${end}/${data.length}`;code=206;
  }
  events.push({op:'stream',method:req.method,id,fmt,tier:tier??'',offset,range:range??'',validator:validator??'',code});
  if (mode!=='live-chunked') headers['Content-Length']=String(end-begin+1);
  res.writeHead(code,headers);
  if(req.method!=='HEAD') { const mid=begin+Math.floor((end-begin)/2);res.write(data.subarray(begin,mid));res.end(data.subarray(mid,end+1)); } else res.end();
});
server.listen(0,'127.0.0.1',()=>console.log(server.address().port));
