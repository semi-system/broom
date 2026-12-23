// ---- diskless goldens (Diskless page) ----
let dlData=null;
const mac12=m=>(m||'').toLowerCase().replace(/[^0-9a-f]/g,'');
async function loadDiskless(){
  const [d,vl]=await Promise.all([j('/api/diskless'),j('/api/volumes').catch(()=>({volumes:[]})),loadVersions(),loadGroupNames()]);
  dlData=d;const tb=document.querySelector('#dl_goldens tbody');if(!tb)return;
  tb.innerHTML=d.goldens.map(x=>{const g=x.golden,s=x.status?x.status.disk:null;
    return `<tr><td><b>${esc(g.name)}</b></td><td>${osPill(g.os)}</td><td class="mono">${esc(g.size_gb)} GB</td>
      <td><div class="mono small" style="max-width:16rem;white-space:normal;overflow-wrap:anywhere">${esc(g.iso||'—')}</div></td>
      <td>${g.groups.length?esc(g.groups.join(', ')):'<span class="text-body-secondary">none</span>'}</td>
      <td class="mono text-nowrap">${s?verCell('golden',g.name,s):'<span class="text-danger">'+esc(_t('not_served','not served'))+'</span>'}</td>
      <td class="mono">${x.status?x.status.machines.filter(m=>m.connected).length:''}</td>
      <td>${g.maint!=null?esc((d.machines.find(m=>m.id===g.maint)||{}).name||'machine '+g.maint):x.vm?esc(_t('the_vm_on_this_server_2','the VM on this server')):'—'}${s&&s.update_connected?' <span class="text-success text-nowrap">'+ic('dot','')+' writable now</span>':''}</td>
      <td class="mono">${s&&s.update_bytes?gbs(s.update_bytes)+' <a href="/maintenance" data-click="go" data-args=\'["maintenance"]\'>'+esc(_t('save_it','save it'))+'</a>':'—'}</td>
      <td class="text-nowrap"><button class="btn btn-sm btn-outline-secondary" data-owner ${act('editGolden',g.name)}>${esc(_t('edit','Edit'))}</button> <button class="btn btn-sm btn-outline-danger" data-owner ${act('delGolden',g.name)}>${esc(_t('delete','Delete'))}</button></td></tr>`+verRow('golden',g.name,10);}).join('')
    ||'<tr><td colspan="10" class="mono">'+esc(_t('no_golden_yet_create_one_below','no golden yet — create one below'))+'</td></tr>';
  const vp=document.getElementById('ver_pct');if(vp&&verData&&document.activeElement!==vp)vp.value=verData.min_free_pct;
  const rm=dlData&&dlData.room;
  if(rm){for(const [id,val] of [['room_gb',rm.pc_gb],['room_pct',rm.free_pct],['room_pf',rm.pagefile_gb]]){const e=document.getElementById(id);if(e&&document.activeElement!==e)e.value=val;}}
  const vk=document.getElementById('ver_keep');if(vk&&verData&&document.activeElement!==vk)vk.checked=!!verData.keep;
  const wn=dlData&&dlData.windows;
  if(wn)for(const [id,val] of [['win_update',wn.block_update],['win_browser',wn.block_browser_update],['win_drivers',wn.block_driver_search],['win_games',wn.games_first],['win_defender',wn.defender_skip_games],['win_firewall',wn.firewall_off],['win_uac',wn.uac_no_prompt],['win_gamemode',wn.game_mode]]){const e=document.getElementById(id);if(e&&document.activeElement!==e&&!winDirty)e.checked=!!val;}
  // Their machines: each with its own layers (from the daemon) and target.
  const mb=document.querySelector('#dl_machines tbody');
  const rows=d.goldens.flatMap(x=>x.machines.map(m=>{const st=x.status?x.status.machines.find(y=>y.mac===mac12(m.mac)):null;
    return `<tr><td>${esc(x.golden.name)}</td><td>${esc(m.name)}</td><td class="mono">${esc(m.mac)}</td><td class="mono">${esc(m.ip)}</td>
      <td class="mono">${st&&st.session_ver!=null?gbs(st.session_bytes)+' on g'+esc(st.session_ver):'—'}</td>
      <td class="mono">${st&&st.base_ver!=null?gbs(st.base_bytes)+' (g'+esc(st.base_ver)+')':'—'}</td>
      <td>${st&&st.connected?'<span class="text-success">'+ic('dot','')+' on</span>':'—'}${st&&st.refused?' <span class="text-danger" title="'+esc(_t('its_session_takes_no_more_writes_its_lim','its session takes no more writes (its limit, or the drive\'s reserve): Windows restarts by itself'))+'">'+esc(_t('out_of_room','out of room'))+'</span>':''}</td>
      <td class="mono small">${esc(m.target)}</td>
      <td><button class="btn btn-sm btn-outline-secondary" data-perm="maintain" title="${esc(_t('its_base_is_dropped_at_its_next_start_na','its base is dropped at its next start: name, Remote agent key and first-boot setup made anew'))}" ${act('dlRebuild',x.golden.name,m.id,m.name)}>${esc(_t('set_up_again','Set up again'))}</button>${m.hook_at?` <button class="btn btn-sm btn-outline-secondary" data-owner title="what the set-up step kept on the server printed on this machine, ${esc(new Date(m.hook_at*1000).toLocaleString())}" ${act('hookOut',x.golden.name,m.id)}>${esc(_t('step_output','Step output'))}</button>`:''}</td></tr>`;})).join('');
  hookFill();
  mb.innerHTML=rows||'<tr><td colspan="9" class="mono">'+esc(_t('no_machine_yet_put_registered_machines_w','no machine yet: put registered machines with a fixed IP in a golden\'s group'))+'</td></tr>';
  const noip=d.goldens.filter(x=>x.machines_without_fixed_ip.length).map(x=>x.golden.name+': '+x.machines_without_fixed_ip.join(', ')+' (no fixed IP — not served)');
  document.getElementById('dl_noip').textContent=noip.join(' · ');
  grpBoxes('dl_groups',grpTicked('dl_groups'));
  grpBoxes('dlu_groups',grpTicked('dlu_groups'));
  dlIsoOptions();
  // ISO library.
  const ib=document.querySelector('#dl_isos tbody');
  ib.innerHTML=d.isos.map(i=>`<tr><td class="mono">${esc(i.name)}</td>
      <td><select class="form-select form-select-sm d-inline-block w-auto" data-owner data-change="isoOs" data-args="${esc(JSON.stringify([i.name]))}"><option value="windows"${i.os==='windows'?' selected':''}>${esc(_t('windows','Windows'))}</option><option value="linux"${i.os==='linux'?' selected':''}>${esc(_t('linux','Linux'))}</option></select></td>
      <td class="mono">${gbs(i.size)}</td><td class="mono">${i.added?new Date(i.added*1000).toLocaleString():''}</td>
      <td data-owner><button class="btn btn-sm btn-outline-danger" ${act('delIso',i.name)}>${esc(_t('delete','Delete'))}</button></td></tr>`).join('')
    ||'<tr><td colspan="5" class="mono">'+esc(_t('no_iso_yet_upload_an_installer_below','no ISO yet — upload an installer below'))+'</td></tr>';
  // Places: broom's own folder or a server disk each.
  const labels={golden:'Goldens',writeback:'Machines\' layers (writeback)',iso:'ISO library'};
  document.getElementById('dl_places').innerHTML=Object.keys(labels).map(k=>{const p=d.places[k]||{};
    const opt='<option value="">'+esc(_t('broom_s_own_folder','broom\'s own folder'))+'</option>'+(vl.volumes||[]).map(v=>`<option value="${esc(v.id)}"${v.id===p.volume?' selected':''}>${esc(v.id)} — ${esc(v.path)}</option>`).join('');
    return `<div class="d-flex flex-wrap gap-2 align-items-center"><span style="min-width:220px">${esc(labels[k])}</span>
      <select class="form-select form-select-sm w-auto" id="dl_place_${esc(k)}">${opt}</select>
      <button class="btn btn-sm btn-outline-primary" ${act('setPlace',k)}>${esc(_t('set','Set'))}</button>
      <span class="mono small text-body-secondary">${esc(p.path||'')}</span></div>`;}).join('');
  // The machines reach the server at its boot-LAN address, which may not be the one this page came from.
  const srv=d.server||location.host;
  const sc=document.getElementById('dl_scriptcmd');if(sc)sc.textContent=_t('irm_http','irm http://')+srv+_t('broom_diskless_ps1_iex','/broom-diskless.ps1 | iex');
  const sh=document.getElementById('dl_scriptcmd_sh');if(sh)sh.textContent=_t('curl_fss_http','curl -fsS http://')+srv+_t('broom_diskless_sh_sudo_sh','/broom-diskless.sh | sudo sh');
  const m=document.getElementById('dl_msg');if(m)say(m,d.error?' ✗ '+_t('not_served_2','not served:')+' '+d.error:'');
  loadPackages().catch(()=>{});loadOnboard().catch(()=>{});}
// "Server packages" (pkgmgr.rs): what the VM features need from the operating system, and the owner's Install.
let pkTimer=null,pkCmd={},pkWas=false,pkSince=0,pkStarting=false;
// A bar, the time gone and the newest line of output, from the click on: apt can be silent for a long while.
function pkProgress(run,line){const p=document.getElementById('pk_prog');if(!p)return;p.hidden=!run;
  if(!run){pkSince=0;return;}
  pkSince=pkSince||Date.now();const s=Math.round((Date.now()-pkSince)/1000);
  document.getElementById('pk_now').textContent=_t('installing_elapsed','Installing… {0}',[Math.floor(s/60)+':'+String(s%60).padStart(2,'0')])+(line?' — '+line:'');}
async function loadPackages(){
  const r=await j('/api/packages').catch(()=>null);const st=document.getElementById('pk_state');if(!r||!st)return;
  const run=pkStarting||!!r.job&&r.job.state==='running';
  document.getElementById('pk_os').textContent=(r.os?r.os+'. ':'')+_t('package_manager','Package manager:')+' '+(r.manager||r.other&&r.other+' ('+_t('not_driven_by_broom','not driven by Broom)')||_t('none_found','none found'))+'.';
  // One block per need: what is missing, the command, and the owner's Install for it.
  const row=(key,title,f)=>{const miss=f.missing||[];pkCmd[key]=f.command||'';
    if(!miss.length)return `<div class="mb-2"><b>${esc(title)}:</b> <span class="text-success">✓ ${esc(_t('pk_installed','installed.'))}</span></div>`;
    return `<div class="mb-2"><b>${esc(title)}:</b> ${esc(_t('pk_missing','missing'))} ${esc(miss.map(m=>m.what+(m.package?' ('+m.package+')':'')).join(', '))}`
      +(r.supported?`<div class="mono mt-1">${esc(f.command)}</div><button class="btn btn-sm btn-primary mt-1" data-owner ${act('pkInstall',key)}${run?' disabled':''}>${esc(_t('install','Install'))}</button>`
        :`<div class="text-danger mt-1">${esc(f.hint||'')}</div>`)+'</div>';};
  let h=row('vm',_t('pk_vm_title','QEMU and OVMF (the maintenance VM, Add hardware)'),r.vm)+row('xfs',_t('pk_xfs_title','xfsprogs (XFS server disks, optional)'),r.xfs);
  if(!r.kvm)h+='<div class="text-danger">'+esc(_t('dev_kvm_is_missing_a_vm_needs_kvm_turn_o','/dev/kvm is missing: a VM needs KVM (turn on virtualisation in the firmware, or nested virtualisation when this server is itself a VM)'))+'.</div>';
  st.innerHTML=h;
  const lg=document.getElementById('pk_log'),jb=r.job;
  // Once installed the rows above say so; the output is only kept while it runs, or when it failed.
  lg.hidden=!jb||jb.state==='done';
  if(jb){lg.textContent=(jb.log||[]).join('\n')+(jb.state==='failed'?'\n✗ '+jb.msg:jb.state==='done'?'\n✓ '+jb.msg:'');lg.scrollTop=lg.scrollHeight;}
  pkProgress(run,run&&jb?(jb.log||[]).slice(-1)[0]:'');
  clearTimeout(pkTimer);
  if(run&&pageFromPath()==='diskless')pkTimer=setTimeout(()=>loadPackages().catch(()=>{}),1000);
  // Add hardware says what was missing: refreshed once an install has ended.
  if(pkWas&&!run)loadOnboard().catch(()=>{});
  pkWas=run;
}
async function pkInstall(feature){
  if(!await sure(_t('run_on_this_server_as_root','Run on this server, as root:')+'\n\n'+(pkCmd[feature]||'')+'\n\n'+_t('it_can_take_several_minutes','It can take several minutes.')))return;
  // Shown at once: the server looks at what is missing before it answers.
  pkStarting=true;pkProgress(true,'');
  for(const b of document.querySelectorAll('#pk_state button'))b.disabled=true;
  try{await j('/api/packages/install',mk({feature}));}catch(e){toast(e.message,true);}
  pkStarting=false;
  loadPackages().catch(()=>{});
}
// "Add hardware": a new PC's network card installed into a Windows golden (onboard.rs).
let obTimer=null;
async function loadOnboard(){
  const o=await j('/api/onboard').catch(()=>null);if(!o||!dlData)return;
  const gs=document.getElementById('ob_golden'),ms=document.getElementById('ob_machine');if(!gs)return;
  const keepG=gs.value,keepM=ms.value;
  gs.innerHTML=dlData.goldens.filter(x=>x.golden.os==='windows').map(x=>`<option value="${esc(x.golden.name)}"${x.golden.name===keepG?' selected':''}>${esc(x.golden.name)}</option>`).join('');
  ms.innerHTML=dlData.machines.map(m=>`<option value="${esc(m.id)}"${String(m.id)===keepM?' selected':''}>${esc(m.name)}${m.group?' ('+esc(m.group)+')':''}</option>`).join('');
  document.getElementById('ob_missing').textContent=o.missing?_t('not_possible_on_this_server_yet','Not possible on this server yet:')+' '+o.missing:'';
  const jb=o.job,box=document.getElementById('ob_job');
  if(jb){const cls={done:'text-success',failed:'text-danger',cancelled:'text-body-secondary'}[jb.state]||'text-primary';
    box.innerHTML=`<div><b>${esc(jb.golden)}</b> · <span class="${esc(cls)}">${esc(jb.state)}</span> · ${esc(jb.msg)}</div>`
      +(jb.nics&&jb.nics.length?'<div class="small">'+jb.nics.map(n=>esc(n.name)+' <span class="mono">'+esc(n.instance)+'</span>').join('<br>')+'</div>':'')
      +`<details class="small"><summary>${esc(_t('steps','Steps'))}</summary><pre class="mono small mb-0" style="white-space:pre-wrap">${esc((jb.log||[]).join('\n'))}</pre></details>`;}
  else box.innerHTML='';
  if(jb&&jb.boot_card)box.innerHTML+=`<div class="small">${esc(_t('network_card_seen_at_network_boot','Network card seen at network boot'))}: <span class="mono">${esc(jb.boot_card)}</span></div>`;
  if(o.hint)box.innerHTML+=`<div class="small text-warning-emphasis">${esc(o.hint)}</div>`;
  const rows=Object.entries(o.hardware||{}).flatMap(([g,l])=>l.map(h=>`<tr><td>${esc(g)}</td><td>${esc(h.name)}</td><td class="mono small" style="overflow-wrap:anywhere">${esc(h.instance)}</td>
    <td class="mono small">${esc(h.service)}${h.inf?' ('+esc(h.inf)+')':''}</td><td class="mono">g${esc(h.ver)}</td><td class="mono small">${h.added?new Date(h.added*1000).toLocaleString():''}</td></tr>`)).join('');
  document.querySelector('#ob_hw tbody').innerHTML=rows||'<tr><td colspan="6" class="mono">'+esc(_t('none_added_yet','none added yet'))+'</td></tr>';
  // Follow a running job.
  clearTimeout(obTimer);
  if(jb&&(jb.state==='waiting'||jb.state==='installing')&&pageFromPath()==='diskless')obTimer=setTimeout(()=>loadOnboard().catch(()=>{}),4000);
}
