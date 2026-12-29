// ---- Servers page (cluster.rs): several Broom servers, who is alive ----
let svNow=null,svEditId=null,svCode=null,svTimer=0;
const svById=id=>(svNow?.servers||[]).find(s=>s.id===id);
async function loadServers(){clearTimeout(svTimer);
  if(curPage!=='servers')return;
  try{svNow=await j('/api/cluster');renderServers();}catch(e){toast(e.message,true);}
  svTimer=setTimeout(loadServers,document.hidden?15000:2000);}
const SV_STATE={live:['success',()=>_t('sv_live','running')],lan_down:['danger',()=>_t('sv_lan_down','its cable to the PCs is out')],
  silent:['danger',()=>_t('sv_silent','not answering')],never:['secondary',()=>_t('sv_never','not heard yet')],
  leaving:['warning',()=>_t('sv_leaving','restarting')],newer:['warning',()=>_t('sv_newer','runs a later version: update this server')]};
function svState(s){const [c,text]=SV_STATE[s.state]||SV_STATE.never;
  return `<span class="badge text-bg-${esc(c)}">${esc(text())}</span>`+(s.state==='silent'&&s.lan_ago!=null?` <span class="small text-body-secondary">${esc(ago(s.lan_ago))}</span>`:'')
    +(s.waits?` <span class="small text-danger-emphasis">${esc(_t('sv_waits','something was changed only there: put its cable in, then the two compare'))}</span>`:'');}
// Of the shared data: what the primary has and this server not yet.
function svData(s){if(s.primary)return '';
  const [c,text]=s.behind==null?['secondary',_t('sv_data_unknown','not known')]:s.behind<0?['warning',_t('sv_copying','copying')]:
    s.behind?['warning',_t('sv_behind','changes missing:')+' '+s.behind]:['success',_t('sv_up_to_date','up to date')];
  return `<span class="badge text-bg-${esc(c)}">${esc(text)}</span>`;}
// Goldens, disks, images...: which servers have each, and why one does not (cluster/files.rs).
const SV_KIND={golden:()=>_t('sv_k_golden','Diskless golden'),games:()=>_t('sv_k_games','iSCSI disk'),image:()=>_t('sv_k_image','Image'),iso:()=>_t('sv_k_iso','ISO file'),driver:()=>_t('sv_k_driver','Driver package')};
function svLate(on){return on.filter(o=>!o.ok).map(o=>{const s=svById(o.server),t=o.pct!=null?_t('sv_copying','copying')+' '+o.pct+' %':o.why||(o.ver!=null?_t('sv_older','older version'):_t('sv_missing','not there yet'));
  return `<div class="small ${o.why&&o.pct==null?'text-danger-emphasis':'text-body-secondary'}"><b>${esc(s?.name||'')}</b>: ${esc(t)}</div>`;}).join('');}
function svDisk(d){const ok=d.on.filter(o=>o.ok).length,all=d.on.length;
  return `<tr><td>${esc((SV_KIND[d.kind]||SV_KIND.golden)())}</td><td class="mono">${esc(d.name)}${d.ver?' <span class="text-body-secondary">g'+esc(d.ver)+'</span>':''}</td>
    <td><span class="badge text-bg-${ok===all?'success':'warning'}">${esc(_t('sv_on','on')+' '+ok+' / '+all)}</span></td><td>${svLate(d.on)}</td></tr>`;}
// Which server each PC starts from (cluster/tell.rs): Broom's own choice, and the administrator's.
let svWho=null;
const svName=id=>svById(id)?.name||id;
const svPc=m=>svWho?.pcs.find(p=>p.mac===m);
async function svLoadWho(){svWho={pcs:[],groups:[]};
  try{const [m,g]=await Promise.all([j('/api/status'),j('/api/groups')]);
    svWho={pcs:m.map(x=>({mac:x.mac.toLowerCase().replaceAll('-',':'),name:x.hostname||x.mac})),groups:g.groups};
    document.getElementById('sv_hwho').innerHTML=svWho.groups.map(n=>`<option value="g:${esc(n)}">${esc(_t('group','Group')+' '+n)}</option>`).join('')
      +svWho.pcs.map(p=>`<option value="p:${esc(p.mac)}">${esc(p.name)}</option>`).join('');renderServers();}catch(e){svWho=null;toast(e.message,true);}}
function svHomes(d,lead){const $=id=>document.getElementById(id),h=d.homes,many=d.servers.length>1&&!!h;
  $('sv_homes').hidden=!many;if(!many){svWho=null;return;}
  $('sv_hset').hidden=!lead;
  $('sv_hcount').innerHTML=d.servers.map(s=>`<span class="badge text-bg-secondary">${esc(s.name)}: ${esc(h.homes[s.id]||0)}</span>`).join('');
  const why=Object.entries(h.bases_why||{}).map(([id,w])=>`<div class="text-danger-emphasis"><b>${esc(svName(id))}</b>: ${esc(w)}</div>`).join('');
  $('sv_hbases').innerHTML=`<span>${esc(_t('sv_bases','PCs whose own set-up is on two servers:')+' '+h.bases_twice+' / '+h.bases)}</span>`+why;
  const own=[...Object.entries(h.groups).map(([n,s])=>['g:'+n,_t('group','Group')+' '+n,s]),...Object.entries(h.pcs).map(([m,s])=>['p:'+m,svPc(m)?.name||m,s])];
  $('sv_hlist').hidden=!own.length;
  document.querySelector('#sv_hlist tbody').innerHTML=own.map(([k,n,s])=>`<tr><td>${esc(n)}</td><td>${esc(svName(s))}</td><td>${lead?`<button class="btn btn-sm btn-outline-secondary" ${act('svHomeAuto',k)}>${esc(_t('sv_auto','Let Broom choose'))}</button>`:''}</td></tr>`).join('');
  const sel=$('sv_hserver'),want=d.servers.map(s=>s.id+s.name).join();
  if(sel.dataset.of!==want){sel.dataset.of=want;sel.innerHTML=`<option value="">${esc(_t('sv_auto','Let Broom choose'))}</option>`+d.servers.map(s=>`<option value="${esc(s.id)}">${esc(s.name)}</option>`).join('');}
  if(lead&&!svWho)svLoadWho();}
async function svSetHome(who,server){if(!who)return;const n=who.slice(2);
  try{await j('/api/cluster/home',mk({[who[0]==='g'?'group':'pc']:n,server:server||null}));toast(_t('saved','Saved'));}catch(e){toast(e.message,true);}loadServers();}
function svHome(){svSetHome(v('sv_hwho'),v('sv_hserver'));}
function svHomeAuto(k){svSetHome(k,null);}
function svSpread(){post('/api/cluster/spread',{},'sv_hmsg',()=>_t('sv_spread_done','shared out'),loadServers);}
const ago=s=>s<120?s+' s':s<7200?Math.floor(s/60)+' min':Math.floor(s/3600)+' h';
function svLink(s){if(!s.link)return '';
  const up=s.me?null:s.link_ago!=null&&s.link_ago<6;
  return `<span class="mono">${esc(s.link)}</span>${up==null?'':` <span class="badge ${up?'text-bg-success':'text-bg-danger'}">${esc(up?_t('sv_connected','connected'):_t('sv_not_connected','not connected'))}</span>`}`;}
function renderServers(){const $=id=>document.getElementById(id),d=svNow;if(!$('sv_in'))return;
  const lead=d.role==='primary'&&d.sure,others=(d.servers||[]).filter(s=>!s.me);
  $('sv_trouble').hidden=!d.trouble;$('sv_trouble').textContent=d.trouble||'';
  $('sv_alone').hidden=$('sv_single').hidden=d.in;$('sv_in').hidden=!d.in;$('sv_exp').hidden=!d.in;
  $('sv_mode').hidden=false;$('sv_mode').className='badge '+(d.in?'text-bg-primary':'text-bg-secondary');
  $('sv_mode').textContent=d.in?_t('sv_mode_cluster','Clustering'):_t('sv_mode_single','Standalone');
  $('sv_not_ready').textContent=d.not_ready||'';$('sv_first').disabled=!!d.not_ready;
  if(!!me.primary!==(d.role==='secondary'))loadMe();
  if(!d.in||!d.code_left)svCode=null;
  $('sv_codebox').hidden=!svCode;
  if(svCode){$('sv_codetext').textContent=svCode;
    $('sv_codeleft').textContent=_t('sv_code_help','On the new server: Servers page, Join a cluster, with this address and this code:')+' '+d.addr+' · '+_t('sv_minutes_left','minutes left:')+' '+Math.ceil(d.code_left/60);}
  if(!d.in){$('sv_disks').hidden=$('sv_homes').hidden=$('sv_asides').hidden=$('sv_kept').hidden=true;svClose();return;}
  $('sv_more').hidden=!lead;$('sv_primary').hidden=d.role==='primary';
  $('sv_leave').hidden=d.role==='primary'&&others.length>0;
  $('sv_asks').hidden=d.sure;svUpdating(d,lead&&others.length>0);
  $('sv_since').textContent=d.since?_t('sv_since','The primary changed last:')+' '+dgWhen(d.since):'';
  const p=d.servers.find(s=>s.primary);
  if(p)$('sv_primary').href=location.protocol+'//'+p.addr+'/servers';
  document.querySelector('#sv_list tbody').innerHTML=d.servers.map(s=>`<tr>
    <td><b>${esc(s.name)}</b>${s.me?' <span class="badge text-bg-secondary">'+esc(_t('this_server','this server'))+'</span>':''}</td>
    <td class="mono">${esc(s.addr)}</td><td>${esc(s.weight)}</td>
    <td>${s.primary?'<span class="badge text-bg-primary">'+esc(_t('primary','primary'))+'</span>':esc(_t('secondary','secondary'))}</td>
    <td>${svState(s)}</td><td>${svData(s)}</td><td>${svLink(s)}</td><td>${s.state==='live'?esc(s.pcs):''}</td><td class="mono small">${esc(s.version)}</td>
    <td>${lead?`<div class="d-flex gap-1"><button class="btn btn-sm btn-outline-secondary" ${act('svEdit',s.id)}>${esc(_t('edit','Edit'))}</button>${s.me?'':` <button class="btn btn-sm btn-outline-secondary" ${s.state==='live'?'':'disabled'} ${act('svLead',s.id)}>${esc(_t('sv_make_primary','Make primary'))}</button> <button class="btn btn-sm btn-outline-danger" ${act('svRemove',s.id)}>${esc(_t('remove','Remove'))}</button>`}</div>`:''}</td></tr>`).join('');
  const disks=d.servers.length>1?d.disks||[]:[];
  $('sv_disks').hidden=!disks.length;
  document.querySelector('#sv_disks tbody').innerHTML=disks.map(svDisk).join('');
  svHomes(d,lead);svAsides(d.homes?.asides||[]);
  const kept=d.homes?.kept||[];$('sv_kept').hidden=!kept.length;
  $('sv_klist').innerHTML=kept.map(k=>`<div class="small mb-2"><b>${esc(svName(k.server))}</b>${k.files.map(f=>`<div class="mono text-break">${esc(f)}</div>`).join('')}</div>`).join('');
  if(svEditId&&!svById(svEditId))svClose();}
// Changes made on a server while another one was the primary too: they did not go to the others (cluster/role.rs).
const SV_WHAT={machines:()=>_t('machine','Machine'),images:()=>_t('sv_k_image','Image'),drivers:()=>_t('sv_k_driver','Driver package'),config:()=>_t('sv_setting','Setting')};
function svAsides(all){const box=document.getElementById('sv_asides');box.hidden=!all.length;
  const want=JSON.stringify(all);if(box.dataset.of===want)return;box.dataset.of=want; // an open list stays open
  document.getElementById('sv_alist').innerHTML=all.map(({server,list:l})=>`<details class="mb-2"><summary><b>${esc(svName(server))}</b> · ${esc(dgWhen(l.at))} · ${esc(_t('sv_changes','changes:')+' '+l.n)}</summary>
    <div class="table-responsive"><table class="table table-sm align-middle mb-2 mt-2"><thead><tr><th>${esc(_t('when','When'))}</th><th>${esc(_t('sv_who','Who'))}</th><th>${esc(_t('what','What'))}</th><th>${esc(_t('sv_was_here','What it was on that server'))}</th></tr></thead>
    <tbody>${l.changes.map(c=>`<tr><td class="text-nowrap">${esc(dgWhen(c.at))}</td><td>${esc(c.who||'Broom')}</td><td>${esc((SV_WHAT[c.what]||SV_WHAT.config)())} <b>${esc(c.name)}</b></td><td class="mono small text-break">${esc(c.now??_t('sv_deleted','deleted'))}</td></tr>`).join('')}</tbody></table></div>
    <div class="small mb-2">${esc(_t('sv_aside_file','The whole database as it was is on that server, in the Broom folder:')+' '+l.file)}</div>
    <button class="btn btn-sm btn-outline-secondary" ${act('svAsideDone',server,l.id)}>${esc(_t('sv_aside_done','Done, do not show it any more'))}</button></details>`).join('');}
async function svAsideDone(server,id){post('/api/cluster/aside',{server,id},'sv_amsg',()=>_t('saved','Saved'),loadServers);}
async function svLead(id){const s=svById(id);if(!s||!await sure(s.name+' ('+s.addr+'): '+_t('sv_lead_sure','make this server the primary? PCs go on working. From then on changes are made on its page.')))return;
  post('/api/cluster/primary',{id},'sv_msg',()=>s.name+' '+_t('sv_leads_now','is the primary now'),loadServers);}
// A new release on every server, one after the other, the primary last (cluster/update.rs).
function svUpdating(d,can){const b=document.getElementById('sv_update'),el=document.getElementById('sv_updating'),u=d.update;
  b.hidden=!can;b.disabled=!!u&&!u.stopped;el.hidden=!u;if(!u)return;
  el.className='small mb-2 '+(u.stopped?'text-danger-emphasis':'text-body-secondary');
  el.textContent=u.stopped?`${_t('sv_update_stopped','Stopped while updating to')} ${u.tag} · ${svName(u.stopped.server)}: ${u.stopped.why}`
    :`${_t('sv_update_runs','Updating all servers, one after the other, to')} ${u.tag}${u.at?' · '+_t('sv_update_at','now:')+' '+svName(u.at):''}`;}
async function svUpdate(){const m=document.getElementById('sv_msg'),body={};
  if(!await sure(_t('sv_update_sure','Update every server to the latest release? They restart one after the other, this one last. PCs go on working.')))return;
  say(m,' ⏳ '+_t('asking_github','asking GitHub…'));
  for(;;){
    try{const r=await j('/api/cluster/update',mk(body));
      say(m,r.already?' ✓ '+_t('sv_update_none','Every server that is on runs')+' '+r.tag:'');break;}
    catch(e){let d=null;try{d=JSON.parse(e.message);}catch(_){}
      if(!d||d.error!=='confirm'){say(m,' ✗ '+e.message);break;}
      const t=[];
      if(d.activity.length)t.push(_t('sv_update_busy','Running now:')+' '+updBusyText(d.activity));
      if(d.away.length)t.push(_t('sv_update_away','Not there now, they stay as they are:')+' '+d.away.join(', '));
      if(!await sure(t.join('\n\n')+'\n\n'+_t('sv_update_anyway','Update all the same?'))){say(m,'');break;}
      body.confirm=true;}}
  loadServers();}
async function svInvite(){try{const r=await j('/api/cluster/invite',mk({}));svCode=r.code;}catch(e){toast(e.message,true);}loadServers();}
async function svJoin(){const m=document.getElementById('sv_jmsg'),b=document.getElementById('sv_join'),body={addr:v('sv_addr'),code:v('sv_code')};
  if(!await sure(_t('sv_join_replaces','In a cluster every server has the data of the primary: the machines, settings and accounts of this server are replaced. Afterwards sign in with an account of the primary. Join?')+'\n\n'+_t('sv_keeps','The database it has now is kept in the Broom folder as')+' '+(svNow?.keeps||'')
    +(svNow?.in_use?'\n\n'+_t('sv_join_in_use','PCs that work with disks of this server now, and lose them:')+' '+svNow.in_use:'')))return;
  body.replace=true;
  b.disabled=true;say(m,' ⏳');
  try{await j('/api/cluster/join',mk(body));say(m,'');toast(_t('sv_joined','Joined'));}catch(e){say(m,' ✗ '+e.message);}
  b.disabled=false;loadServers();}
function svEdit(id){const s=svById(id);if(!s)return;svEditId=id;
  document.getElementById('sv_etitle').textContent=s.name+' · '+s.addr;
  document.getElementById('sv_weight').value=s.weight;document.getElementById('sv_link').value=s.link||'';
  say(document.getElementById('sv_emsg'),'');document.getElementById('sv_edit').hidden=false;document.getElementById('sv_weight').focus();}
function svClose(){svEditId=null;const e=document.getElementById('sv_edit');if(e)e.hidden=true;}
async function svSave(){try{await j('/api/cluster/server',mk({id:svEditId,weight:Number(v('sv_weight'))||0,link:v('sv_link')||null}));svClose();toast(_t('saved','Saved'));}
  catch(e){say(document.getElementById('sv_emsg'),' ✗ '+e.message);}loadServers();}
async function svRemove(id){const s=svById(id);if(!s||!await sure(s.name+' ('+s.addr+'): '+_t('sv_remove_sure','take this server out of the cluster? It becomes standalone, with its DHCP server off.')))return;
  post('/api/cluster/remove',{id},'sv_msg',()=>s.name+' '+_t('sv_removed','removed'),loadServers);}
async function svLeave(){const lead=svNow?.role==='primary';
  if(!await sure(lead?_t('sv_end_sure','End the cluster? This server becomes standalone, as before.'):_t('sv_leave_sure','Leave the cluster? This server becomes standalone, with its DHCP server off.')))return;
  try{const r=await j('/api/cluster/leave',mk({}));
    if(!r.told)toast(_t('sv_not_told','Left. The primary did not answer: remove this server on its page too.'),true);}
  catch(e){toast(e.message,true);}loadServers();}
