// ---- images ----
const gbs=b=>b>=1e9?(b/1e9).toFixed(1)+' GB':(b/1e6).toFixed(0)+' MB';
// Hardware health (metrics.rs, pushed by the agent). badge = compact line for the Machines table; bad disk / hot → red.
const mxDiskBad=d=>d.predict_fail||(d.realloc||0)>0||(d.pending||0)>0||(d.health&&!/^(ok|healthy)$/i.test(d.health));
function mxBadge(m){if(!m)return'';
  const hot=m.temps&&m.temps.some(t=>t>=85), badDisk=(m.disks||[]).some(mxDiskBad);
  const bits=[`CPU ${m.cpu}%`,`RAM ${m.ram}%`];
  if(m.temps&&m.temps.length)bits.push(Math.max(...m.temps)+'°C');
  bits.push('⛁ '+(badDisk?'check':'OK'));
  return ` <span class="badge ${hot||badDisk?'text-bg-danger':'text-bg-light border'}" title="${esc(mxText(m))}">${bits.join(' · ')}</span>`;}
// Uptime ≈ since the agent connected (it starts with Windows); traffic = what the server sends it now (sysmon.rs).
function dur(secs){const s=Math.max(0,secs|0),d=s/86400|0,h=(s%86400)/3600|0,m=(s%3600)/60|0;
  return d?`${d}d ${h}h`:h?`${h}h ${m}m`:`${m}m`;}
const upFor=since=>dur(Date.now()/1000-since);
const trText=t=>`iSCSI ${(t[0]/1e6).toFixed(1)} MB/s · golden HTTP ${(t[1]/1e6).toFixed(1)} MB/s`;
function upBadge(m){let s='';
  if(m.agent_since)s+=` <span class="badge text-bg-light border" title="agent connected ${new Date(m.agent_since*1000).toLocaleString()}">up ${upFor(m.agent_since)}</span>`;
  const t=m.traffic;if(t&&t[0]+t[1]>=1e5)s+=` <span class="badge text-bg-info" title="${esc(trText(t))}">↓ ${((t[0]+t[1])/1e6).toFixed(1)} MB/s</span>`;
  if(m.dns_blocked&&m.online)s+=` <span class="badge text-bg-warning" title="${esc(_t('the_dns_server_refuses_its_names_no_remo','the DNS server refuses its names (no Remote agent, no recent PXE boot, not exempt): no internet — Network page → DNS'))}">${esc(_t('no_dns','no DNS'))}</span>`;
  return s;}
function mxText(m){const l=[`CPU ${m.cpu}%  RAM ${m.ram}%`];
  if(m.temps&&m.temps.length)l.push('ACPI temps (best-effort): '+m.temps.map(t=>t+'°C').join(', '));
  for(const d of (m.disks||[])){let s=d.name+': '+(d.health||'?');
    if(d.temp!=null)s+=', '+d.temp+'°C';
    if(d.realloc!=null||d.pending!=null)s+=', bad sectors '+(d.realloc||0)+' reallocated / '+(d.pending||0)+' pending';
    if(d.predict_fail)s+=' — SMART predicts FAILURE';
    l.push(s);}
  if(m.free!=null)l.push('system drive free: '+gbs(m.free));
  return l.join('\n');}
let imgRows=[];
async function loadImages(){
  const [rows]=await Promise.all([j("/api/images"),loadVols()]);imgRows=rows;
  document.querySelector('#images tbody').innerHTML=rows.map(i=>
    `<tr><td>${esc(i.name)}${i.export?`<div class="mono" style="font-size:12px" title="exported ${i.export.created?new Date(i.export.created*1000).toLocaleString():''} — save both into one folder, open the .vmx in VMware">${ic('down','')} <a href="/api/images/export-file?id=${i.id}&f=vmx">.vmx</a> · <a href="/api/images/export-file?id=${i.id}&f=vmdk">.vmdk ${gbs(i.export.size)}</a> (${esc(i.export.version)})</div>`:''}</td><td>${osPill(i.os)}</td>
       <td><a href="#" ${act('editImgGroups',i.id,i.name,i.groups)} title="${esc(_t('machine_groups_that_get_it_in_their_boot_2','machine groups that get it in their boot menu'))}">${i.groups.length?esc(i.groups.join(', ')):'all'}</a></td>
       <td class="mono">${i.cache_mode==='zram'?'RAM':'disk'}</td>
       <td>${i.is_default?ic('ok'):''}</td>
       <td>${i.boot_script?ic('ok'):'<span class="mono">no</span>'}</td>
       <td class="mono" title="${esc(_t('used_on_disk_virtual_disk','used on disk / virtual disk'))}">${i.size==null?'—':gbs(i.used)+' / '+gbs(i.size)}${i.active_version?' <span class="badge rounded-pill text-bg-success">'+esc(i.active_version)+'</span>':''}</td>
       <td>${volCell('image',i.name,i.volume)}</td>
       <td class="mono" title="${esc(i.hash||'')}">${i.hash?esc(i.hash).slice(0,10):'—'}</td>
       <td><div class="d-flex flex-wrap gap-1" style="min-width:320px">
         <button class="btn btn-sm btn-outline-secondary" ${act('setDefault',i.id)}>${esc(_t('default','Default'))}</button>
         <button class="btn btn-sm btn-outline-secondary" ${act('toggleCache',i.id,i.cache_mode||'disk',i.name)}>${(i.cache_mode==='zram')?'→disk':'→RAM'}</button>
         ${i.os==='windows'?'':`<button class="btn btn-sm btn-outline-secondary" ${act('toggleSsd',i.id,!i.use_ssd)} title="${esc(_t('on_the_golden_is_cached_and_the_session','On: the golden is cached and the session\'s writes go to the machine\'s SSD (reset every boot). Off (one-time): nothing touches the SSD — golden over the network, writes in RAM, gone at power-off'))}.">${i.use_ssd?esc(_t('ssd_on','SSD: on')):esc(_t('ssd_off_one_time','SSD: off (one-time)'))}</button>`}
         ${i.os==='windows'?`<button class="btn btn-sm btn-outline-secondary" ${act('togglePreload',i.id,!i.preload)} title="${esc(_t('on_every_machine_that_may_boot_it_keeps','On: every machine that may boot it keeps it on its SSD ahead of use (fetched while another image boots: that boot takes longer once), so choosing it needs no download (its base is still built on its first boot). Off: fetched the first time it is chosen'))}.">${i.preload?esc(_t('preload_on','Preload: on')):esc(_t('preload_off','Preload: off'))}</button>`:''}
         <button class="btn btn-sm btn-outline-secondary" ${act('republish',i.id,i.name)}>${esc(_t('republish','Republish'))}</button>
         <button class="btn btn-sm btn-outline-secondary" ${act('showVersions',i.id,i.name,i.os)}>${esc(_t('versions','Versions'))}</button>
         <button class="btn btn-sm btn-outline-secondary" ${act('exportImage',i.id,i.name,null)} title="${esc(_t('download_as_a_vmware_vm_vmx_vmdk_to_edit','download as a VMware VM (.vmx + .vmdk) to edit the golden'))}">${esc(_t('export','Export'))}</button>
         <button class="btn btn-sm btn-outline-secondary" ${act('editBoot',i.id)}>${esc(_t('boot','Boot'))}</button>
         <button class="btn btn-sm btn-outline-danger" ${act('delImage',i.id,i.name)}>${esc(_t('delete','Delete'))}</button>
       </div></td></tr>`).join('') || '<tr><td colspan=10 class="mono">'+esc(_t('no_images_yet','no images yet'))+'</td></tr>';
  // A job still running that this tab doesn't follow (page reloaded / opened meanwhile) → follow it on the status line.
  for(const i of rows)if(i.job&&i.job.startsWith('⏳')&&!jobWatch[i.name])watchJob(i.name,document.getElementById('img_status'));
  // srvhost inside the images fragment → set after it is injected.
  for(const id of ['srvhost2','srvhost3']){const e=document.getElementById(id);if(e)e.textContent=location.host;}
}
async function toggleCache(id,cur,name){const mode=cur==='zram'?'disk':'zram';
  if(!await sure(_t('switch_image_cache_to','Switch image cache to "')+(mode==='zram'?'RAM':'disk')+_t('republish_ram_keeps_a_compressed_copy_of','"? (republish; RAM keeps a compressed copy of the golden in memory and serves clients from it)')))return;
  const el=document.getElementById('img_status');
  try{await j('/api/images/cache-mode',mk({id,mode}));watchJob(name,el);}catch(e){say(el,' ✗ '+e.message);}}
async function toggleSsd(id,on){
  const el=document.getElementById('img_status');
  try{await j('/api/images/ssd',mk({id,on}));loadImages();}catch(e){say(el,' ✗ '+e.message);}}
async function togglePreload(id,on){
  const el=document.getElementById('img_status');
  try{await j('/api/images/preload',mk({id,on}));loadImages();}catch(e){say(el,' ✗ '+e.message);}}
async function editImgGroups(id,name,groups,el,e){e.preventDefault();
  const g=await ask(_t('groups_of','Groups of')+' '+name,_t('machine_groups_that_get','Machine groups that get')+' '+name+' '+_t('in_their_boot_menu_comma_separated_devic','in their boot menu, comma-separated (Devices page groups). Empty = every machine.'),groups.join(', '));
  if(g===null)return;const st=document.getElementById('img_status');
  try{await j('/api/images/groups',mk({id,groups:[g]}));loadImages();}catch(err){say(st,' ✗ '+err.message);}}
async function setDefault(id){await j('/api/images/default',mk({id}));loadImages()}
// Job status by image name, pushed over SSE (/api/events "job") → text of el until ✓/✗.
// done(): optional, called when the job finishes (e.g. refresh the versions list).
const jobWatch={};
function showJob(name,s){const w=jobWatch[name];if(!w||!s)return;
  // The page may have been rebuilt since the watch started (tab switch): then the Images page's status line.
  const el=w.el.isConnected?w.el:document.getElementById(name.startsWith('bench:')?'bench_msg':name.startsWith('golden:')?'dlu_msg':'img_status');
  say(el,' '+(el===w.el?'':name+': ')+s);
  if(s.startsWith('✓')||s.startsWith('✗')){delete jobWatch[name];
    if(curPage==='images')loadImages().then(()=>{   // an open Versions panel of this image follows too (new v1, rollback…)
      const r=imgRows.find(x=>x.name===name);if(r&&verImg&&verImg.name===name)showVersions(r.id,r.name,r.os);}).catch(()=>{});
    if(w.done)w.done();}}
function watchJob(name,el,done){
  say(el,' ⏳ working...');jobWatch[name]={el,done};
  // catch up once: the job may have moved on (or finished) before this tab started watching
  j('/api/images/job?name='+encodeURIComponent(name)).then(r=>showJob(name,r.status)).catch(()=>{});
}
// ---- image versions (versions.rs: hard links to the golden; snapshot/rollback run as jobs) ----
let verImg=null;
async function showVersions(id,name,os){verImg={id,name,os};
  const el=document.getElementById('img_versions');
  el.innerHTML=`<h2 class="h6 mb-2">${esc(_t('versions','Versions'))} — ${esc(name)}</h2><p class="mono">${ic('wait')} loading...</p>`;
  const r=await j('/api/images/snapshots?id='+id);
  el.innerHTML=`<h2 class="h6 mb-2">${esc(_t('versions','Versions'))} — ${esc(name)} <button class="btn btn-sm btn-outline-primary ms-2" ${act('snapshotImage')}>+ ${esc(_t('snapshot_now','Snapshot now'))}</button> <button class="btn btn-sm btn-outline-secondary" ${act('dedupImage')} title="versions give back the data they have in common with the golden (XFS with reflink, btrfs; the golden clients load is never changed): for versions saved earlier, or after a move — a new upload does it by itself">${esc(_t('dedup','Dedup'))}</button></h2>
    <div class="table-responsive"><table class="table table-sm table-hover align-middle"><thead><tr><th>${esc(_t('version','Version'))}</th><th>${esc(_t('label','Label'))}</th><th>${esc(_t('created','Created'))}</th><th></th></tr></thead><tbody>${
    r.versions.map(v=>`<tr><td class="mono">${esc(v.version)} ${v.version===r.active?'<span class="badge rounded-pill text-bg-success">active</span>':''}</td>
      <td>${esc(v.label)}</td><td class="mono">${new Date(v.created*1000).toLocaleString()}</td>
      <td><div class="d-flex flex-wrap gap-1" style="min-width:320px"><button class="btn btn-sm btn-outline-secondary" ${act('rollbackImage',v.version)}>${esc(_t('rollback','Rollback'))}</button>
        <button class="btn btn-sm btn-outline-secondary" ${act('exportImage',id,name,v.version)}>${esc(_t('export','Export'))}</button>
        <button class="btn btn-sm btn-outline-secondary" ${act('versionToImage',v.version)} title="${esc(_t('add_this_version_as_a_new_image_on_the_l','add this version as a new image on the list'))}">${esc(_t('new_image','→ New image'))}</button>
        <button class="btn btn-sm btn-outline-danger" ${act('deleteVersion',v.version)}>${esc(_t('delete','Delete'))}</button></div></td></tr>`).join('')
    || '<tr><td colspan=5 class="mono">'+esc(_t('no_versions_yet_snapshot_now_saves_the_c','no versions yet — Snapshot now saves the current golden'))+'</td></tr>'}</tbody></table></div>`;}
async function snapshotImage(){const label=await ask(_t('snapshot','Snapshot')+' '+verImg.name,_t('label_for_this_version_optional','Label for this version (optional):'),'');if(label===null)return;
  const el=document.getElementById('img_status');
  try{await j('/api/images/snapshot',mk({id:verImg.id,label}));watchJob(verImg.name,el,()=>showVersions(verImg.id,verImg.name,verImg.os));}catch(e){say(el,' ✗ '+e.message);}}
async function dedupImage(){const el=document.getElementById('img_status');
  try{await j('/api/images/dedup',mk({id:verImg.id}));watchJob(verImg.name,el,()=>showVersions(verImg.id,verImg.name,verImg.os));}catch(e){say(el,' ✗ '+e.message);}}
async function rollbackImage(version){
  if(!await sure(_t('roll','Roll')+' '+verImg.name+' '+_t('back_to','back to')+' '+version+'?'+(verImg.os==='windows'?' '+_t('every_client_will_download_the_golden_ag','Every client will download the golden again.'):' '+_t('running_clients_lose_their_iscsi_disk_un','Running clients lose their iSCSI disk until publish finishes.'))))return;
  const el=document.getElementById('img_status');
  try{await j('/api/images/rollback',mk({id:verImg.id,version}));watchJob(verImg.name,el,()=>showVersions(verImg.id,verImg.name,verImg.os));}catch(e){say(el,' ✗ '+e.message);}}
async function deleteVersion(version){if(!await sure(_t('delete_version','Delete version')+' '+version+' of '+verImg.name+'?'))return;
  try{await j('/api/images/version-delete',mk({id:verImg.id,version}));}catch(e){toast(e.message,true);}
  showVersions(verImg.id,verImg.name,verImg.os);}
async function exportImage(id,name,version){
  if(!await sure(_t('export','Export')+' '+name+(version?' '+version:' ('+_t('current_golden','current golden)'))+' '+_t('as_a_vmware_vm_vmx_vmdk_needs_free_disk','as a VMware VM (.vmx + .vmdk)?\nNeeds free disk space on the server ≈ the golden size; replaces the previous export of this image.')))return;
  const el=document.getElementById('img_status');
  try{await j('/api/images/export',mk({id,version}));watchJob(name,el);}catch(e){say(el,' ✗ '+e.message);}}
async function versionToImage(version){
  const name=await ask(_t('version','Version')+' '+version+' '+_t('new_image_2','→ new image'),_t('new_image_name_for','New image name for')+' '+verImg.name+' '+version+' ('+_t('letters_digits','letters, digits, _ -):'),verImg.name+'-'+version);
  if(!name)return;
  const el=document.getElementById('img_status');
  try{await j('/api/images/from-version',mk({id:verImg.id,version,name}));loadImages();watchJob(name,el);}catch(e){say(el,' ✗ '+e.message);}}
async function republish(id,name){const el=document.getElementById('img_status');
  try{await j('/api/images/publish',mk({id}));watchJob(name,el);}catch(e){say(el,' ✗ '+e.message);}}
async function editBoot(id){const cur=(imgRows.find(i=>i.id===id)||{}).boot_script||'';const s=await ask(_t('ipxe_boot_script','iPXE boot script'),'',cur,true);if(s===null)return;
  await j('/api/images/boot-script',mk({id,boot_script:s}));loadImages();}
async function delImage(id,name){if(!await sure(_t('delete_image','Delete image "')+name+'"?'))return;
  await j('/api/images/delete',mk({id}));loadImages();}
// Chunked upload: every file in 8 MB pieces, 4 in flight; a failed piece is retried (2,4,8,16,32 s).
const CHUNK=8<<20,LANES=4;
async function putChunk(api,name,f,off){
  const url=api+'/upload-chunk?name='+encodeURIComponent(name)+'&file='+encodeURIComponent(f.name)+'&offset='+off+'&total='+f.size;
  for(let t=0;;t++){
    let r=null;try{r=await fetch(url,{method:'PUT',body:f.slice(off,off+CHUNK)});}catch(_){}   // null = network error
    if(r&&r.ok)return;
    if(r&&r.status<500)throw new Error(await r.text());   // rejected: retrying won't help
    if(t>=5)throw new Error(r?await r.text():_t('network_error','network error'));
    await new Promise(ok=>setTimeout(ok,2000<<t));
  }
}
// api = '/api/images' (golden), '/api/diskless/golden' (a new diskless golden) or '/api/drivers' (driver package): same
// start / chunk / done protocol. done = more fields for upload-done (a diskless golden's OS and groups).
async function uploadFiles(api,name,files,prog,msg,done){
  await j(api+'/upload-start',mk({name}));
  const q=[];for(const f of files)for(let o=0;o===0||o<f.size;o+=CHUNK)q.push([f,o]);
  const total=files.reduce((s,f)=>s+f.size,0)||1,t0=Date.now();let sent=0;
  const bar=prog.firstElementChild;prog.style.display='';bar.style.width='0%';
  const lane=async()=>{while(q.length){const [f,o]=q.shift();
    try{await putChunk(api,name,f,o);}catch(e){q.length=0;throw e;}   // one piece failed for good → stop all lanes
    sent+=Math.min(CHUNK,f.size-o);bar.style.width=sent/total*100+'%';
    msg.textContent=' upload '+Math.round(sent/total*100)+'% · '+(sent/1e6/Math.max(1,(Date.now()-t0)/1000)).toFixed(0)+' MB/s';}};
  await Promise.all(Array.from({length:LANES},lane));
  msg.textContent=' '+_t('upload_100_finishing_on_the_server','upload 100% — finishing on the server…');   // driver packages: unzip + read .inf + pack
  return j(api+'/upload-done',mk({name,...done}));
}
async function addImage(){
  const dir=[...document.getElementById('up_dir').files].filter(f=>/\.(vmdk|vmx|img|raw)$/i.test(f.name));
  const one=document.getElementById('up_file').files[0],files=dir.length?dir:(one?[one]:[]);
  const name=v('up_name'),msg=document.getElementById('up_msg'),cache=document.getElementById('up_cache').value;
  if(!files.length||!name){toast(_t('enter_a_name_choose_a_vm_folder_or_a_fil','Enter a name + choose a VM folder or a file'),true);return;}
  const os=document.getElementById('up_os').value;
  try{await j('/api/images',mk({name,os,cache_mode:cache,volume:v('up_vol')||null}));}catch(e){}
  try{await uploadFiles('/api/images',name,files,document.getElementById('up_prog'),msg);}
  catch(e){say(msg,' ✗ '+e.message);return;}
  say(msg,' ✓ '+_t('upload_done','upload done'));loadImages();watchJob(name,msg);   // convert + publish run in the background → SSE
}

