// ---- Maintenance page: one session for Windows (C:) and the games disks, on a PC or in the VM on this server, and
// its work saved in one place. A PC's session is what the server knows as a golden's maintenance machine
// (diskless.rs) and a games disk's update machine (games.rs), set together here; the VM is vmmaint.rs, its screen at
// /vm-console. Nothing is done to a PC by itself: once it is set up, the page asks what should happen to it. ----
let mtD=null,mtAsk=null,mtTimer=null;   // mtAsk: the PC (id) just set up, asked about now
const can=p=>document.body.dataset.role==='owner'||(document.body.dataset.perms||'').split(' ').includes(p);
const mtRun=s=>!!s&&['starting','running','stopping'].includes(s.state);
const mtWho=id=>{const m=mtD.d.machines.find(m=>m.id===id);return m?m.name:'machine '+id;};
const mtBytes=i=>i.st?i.st.update_bytes:0, mtBusy=i=>!!(i.st&&i.st.update_connected);
const mtName=i=>i.kind==='golden'?(i.os==='windows'?'Windows (C:)':'System disk')+' of golden '+i.name:'games disk '+i.name+' ('+i.letter+':)';
const mtItem=(kind,name)=>(kind==='golden'?mtD.golds:mtD.disks).find(i=>i.name===name);
const mtSay=t=>say(document.getElementById('mt_msg'),t);
async function loadMaint(){
  const [d,g,vm,ms]=await Promise.all([j('/api/diskless'),j('/api/games'),j('/api/vm').catch(()=>null),j('/api/status').catch(()=>allMachines)]);
  mtD={d,g,vm,ms,
    golds:d.goldens.map(x=>({kind:'golden',name:x.golden.name,os:x.golden.os,groups:x.golden.groups,pc:x.golden.maint,st:x.status&&x.status.disk,check:x.boot_check,cards:x.boot_cards})),
    disks:g.disks.map(x=>({kind:'games',name:x.disk.name,letter:x.disk.letter,groups:x.disk.groups,pc:x.disk.update,st:x.status}))};
  if(!document.getElementById('mt_sessions'))return;
  mtForm();mtRender();mtSaved();mtVmSize();
  // Followed while a session is open (a PC set up, the VM running).
  clearTimeout(mtTimer);
  if(pageFromPath()==='maintenance'&&mtSessions().some(x=>x.pc!=null||x.vm))mtTimer=setTimeout(()=>loadMaint().catch(()=>{}),5000);
}
// The sessions: one per PC that holds something, the VM while it runs, and what was written but is held by neither
// (a VM that has ended, a session that was closed) — still there for Save or Discard.
function mtSessions(){
  const all=[...mtD.golds,...mtD.disks],s=mtD.vm&&mtD.vm.session,out=[],taken=new Set();
  for(const id of [...new Set(all.map(i=>i.pc).filter(id=>id!=null))]){
    const items=all.filter(i=>i.pc===id);items.forEach(i=>taken.add(i));out.push({key:'pc'+id,pc:id,items});}
  if(mtRun(s)){const items=all.filter(i=>!taken.has(i)&&(i.kind==='golden'?s.keep&&i.name===s.golden:(s.games||[]).some(x=>x.name===i.name)));
    items.forEach(i=>taken.add(i));out.push({key:'vm',vm:s,items});
    // Not kept: what the golden holds now is this VM's own, thrown away when it stops - not unsaved work.
    if(!s.keep)all.filter(i=>i.kind==='golden'&&i.name===s.golden).forEach(i=>taken.add(i));}
  const rest=all.filter(i=>!taken.has(i)&&mtBytes(i)>0);
  if(rest.length)out.push({key:'rest',items:rest});
  return out;}
// A session's PC: its row of /api/status (on, Broom agent connected), and whether it has started into the session.
const mtPcOf=x=>({m:mtD.ms.find(m=>m.id===x.pc)||{},live:x.items.some(mtBusy)});
// Save / Discard wait for the PC to be off (the server checks it again) and for the VM to have ended.
const mtHeld=x=>x.vm?true:x.pc!=null?(()=>{const {m,live}=mtPcOf(x);return live&&!!m.online;})():false;
// What the session's guard reported about the golden's network cards (diskless.rs BootCheck), next to Save.
function mtCheck(i){
  if(i.kind!=='golden'||i.os!=='windows')return '<span class="text-body-secondary">'+esc(_t('none_needed','none needed'))+'</span>';
  const c=i.check,at=t=>new Date(t*1000).toLocaleTimeString();
  if(!c)return '<span class="text-body-secondary" title="'+esc(_t('windows_reports_it_when_it_starts_in_a_m','Windows reports it when it starts in a maintenance session: Broom then keeps the network cards\' drivers flagged for network boot while the session runs'))+'">'+esc(_t('network_boot_driver_not_checked_in_a_ses','Network-boot driver: not checked in a session yet'))+'</span>';
  if(c.missing.length)return `<span class="text-danger">${ic('err')} Network-boot driver not ready: ${esc(c.missing.join(', '))}. PCs with that card will not start from this golden: install the card again with Add hardware (Diskless page).</span>`;
  if(c.restored.length)return `${ic('ok')} Network-boot driver: OK. Its network-boot flag was gone during the session (${esc(c.restored.map(r=>r.service+' at '+at(r.at)).join(', '))}: a driver installer does that) and Broom set it again.`;
  if(!c.ok.length)return '<span class="text-body-secondary">'+esc(_t('network_boot_driver_no_card_to_check_add','Network-boot driver: no card to check (Add hardware has put none into this golden)'))+'</span>';
  return `${ic('ok')} Network-boot driver: OK <span class="text-body-secondary">(${esc(c.ok.join(', '))}; checked ${esc(at(c.at))})</span>`;}
// A session's button: for who has `perm` ('' = anyone who sees the page), an ACTIONS entry and its arguments.
const mtBtn=(perm,label,cls,...a)=>`<button class="btn btn-sm ${esc(cls)}" ${perm?`data-perm="${esc(perm)}"`:''} ${act(...a)}>${label}</button>`;
function mtCard(x){
  const held=mtHeld(x),any=x.items.some(i=>mtBytes(i)>0);
  let head='',ctl='',ask='',note='';
  if(x.pc!=null){
    const {m,live}=mtPcOf(x),name=mtWho(x.pc),on=!!m.online,agent=on&&!!m.remote,win=x.items.some(i=>i.kind==='golden');
    if(live&&mtAsk===x.pc)mtAsk=null;
    head=`<b>${esc(name)}</b> ${led(on)} <span class="small text-body-secondary">${live?esc(_t('in_the_session','in the session')):on?esc(_t('not_in_the_session_yet_it_begins_at_its','not in the session yet: it begins at its next start from the network')):''}</span>`;
    if(mtAsk===x.pc)ask=`<div class="alert alert-info py-2 mb-3" role="status"><div class="mb-2"><b>${esc(name)} is set up.</b> ${esc(_t('nothing_has_happened_to_the_pc_the_sessi','Nothing has happened to the PC: the session begins at its next start from the network. What should happen now?'))}</div>
      <div class="d-flex flex-wrap gap-2">${agent?mtBtn('power','Restart it now','btn-primary','mtPower','restart',x.pc):''}${!on&&m.mac?mtBtn('wake','Wake it','btn-primary','mtWake',m.mac):''}
        ${mtBtn('','I\'ll start it myself','btn-outline-secondary','mtAskDone')}${mtBtn('','Cancel the session','btn-outline-danger','mtEndAsk',x.pc,true)}</div>
      ${on&&!agent?'<div class="small mt-2">'+esc(_t('it_is_on_with_no_broom_agent_connected_s','It is on with no Broom agent connected, so Broom cannot restart it: restart it at the PC'))+'.</div>':''}</div>`;
    else ctl=(agent?mtBtn('power','Restart it now','btn-outline-secondary','mtPower','restart',x.pc)+mtBtn('power','Shut it down','btn-outline-secondary','mtPower','shutdown',x.pc):'')
      +(!on&&m.mac?mtBtn('wake','Wake it','btn-outline-secondary','mtWake',m.mac):'')
      +(agent&&m.hostname?mtBtn('remote','Remote','btn-outline-primary','remoteTo',m.hostname):'')
      +(live&&on?'':mtBtn('','End the session','btn-outline-danger','mtEndAsk',x.pc,false));
    if(live&&on)note=(!agent&&win?'Windows (C:) is open for changes here, so no Broom agent runs on this PC (its key would be saved into the golden): Remote has no screen for it, and it is restarted or shut down at the PC itself. ':'')
      +'Shut the PC down when the work is done: Save, Discard and ending the session unlock then.';
  }else if(x.vm){const s=x.vm,p=s.keep?'maintain':'vm';
    head=`<b>${esc(_t('the_vm_on_this_server','The VM on this server'))}</b> <span class="badge ${s.state==='running'?'text-bg-success':'text-bg-info'}">${esc(s.state)}</span> <span class="small text-body-secondary">golden ${esc(s.golden)} · started ${esc(new Date(s.started*1000).toLocaleString())} by ${esc(s.by)} · Windows changes ${s.keep?esc(_t('kept_for_save','kept for Save')):esc(_t('thrown_away_at_the_end','thrown away at the end'))}</span>`;
    ctl=`<a class="btn btn-sm btn-primary" data-perm="${esc(p)}" href="/vm-console" target="_blank" rel="noopener">${esc(_t('open_the_screen','Open the screen'))}</a>
      <button class="btn btn-sm btn-outline-secondary" data-perm="${esc(p)}" ${act('vmStop',false)}>${esc(_t('shut_down','Shut down'))}</button>
      <button class="btn btn-sm btn-outline-danger" data-perm="${esc(p)}" ${act('vmStop',true)} title="${esc(_t('like_pulling_the_plug_only_if_windows_ha','like pulling the plug: only if Windows hangs'))}">${esc(_t('turn_off','Turn off'))}</button>`;
    note='Shut the VM down when the work is done: Save and Discard unlock then.';
  }else head='<b>'+esc(_t('unsaved_work','Unsaved work'))+'</b> <span class="small text-body-secondary">'+esc(_t('written_in_a_session_that_has_ended_save','written in a session that has ended: save it or throw it away'))+'</span>';
  const rows=x.items.map(i=>{const n=mtBytes(i),p=i.kind==='golden'?'maintain':'games',off=held||!n;
    return `<tr><td><b>${esc(i.kind==='golden'?(i.os==='windows'?'Windows (C:)':'System disk'):i.name+' ('+i.letter+':)')}</b>
        <span class="text-body-secondary">${esc(i.kind==='golden'?'golden '+i.name:'games disk')}${i.st?' · g'+esc(i.st.ver)+' → g'+esc(i.st.ver+1):' · '+esc(_t('not_served','not served'))}</span>${mtBusy(i)?' <span class="text-success text-nowrap">'+ic('dot','')+' writable now</span>':''}</td>
      <td class="mono">${n?(n<1e6?esc(_t('under_1_mb','under 1 MB')):gbs(n)):esc(_t('nothing_yet_2','nothing yet'))}</td><td class="small" style="white-space:normal;min-width:14rem">${mtCheck(i)}</td>
      <td class="text-nowrap text-end"><button class="btn btn-sm btn-outline-primary" data-perm="${esc(p)}" ${act('mtSave',i.kind,i.name)}${off?' disabled':''}>${esc(_t('save','Save'))}</button>
        <button class="btn btn-sm btn-outline-secondary" data-perm="${esc(p)}" ${act('mtDiscard',i.kind,i.name)}${off?' disabled':''}>${esc(_t('discard','Discard'))}</button></td></tr>`;}).join('');
  return `<div class="card card-body mb-3">
    <div class="d-flex flex-wrap gap-2 align-items-center mb-3"><h2 class="h6 text-uppercase text-body-secondary mb-0">${x.key==='rest'?esc(_t('no_session','No session')):esc(_t('session','Session'))}</h2><span>${head}</span><span class="flex-grow-1"></span>${ctl}</div>
    ${ask}
    ${rows?`<div class="table-responsive"><table class="table table-sm align-middle mb-2"><thead><tr><th>${esc(_t('open_for_changes','Open for changes'))}</th><th>${esc(_t('changed_so_far','Changed so far'))}</th><th>${esc(_t('before_saving','Before saving'))}</th><th></th></tr></thead><tbody>${rows}</tbody></table></div>`
      :'<div class="small text-body-secondary mb-2">'+esc(_t('nothing_is_open_for_changes_what_is_done','Nothing is open for changes: what is done in this VM is thrown away when it stops'))+'.</div>'}
    <div class="d-flex flex-wrap gap-2 align-items-center justify-content-end"><span class="small text-body-secondary" style="flex:1 1 20rem">${esc(note)}</span>
      ${any?`<button class="btn btn-sm btn-primary" ${act('mtSaveAll',x.key)}${held?' disabled':''} title="Saves each of them as its new version${x.pc!=null?', '+esc(_t('then_ends_the_session','then ends the session')):''}">${esc(_t('save_all','Save all'))}</button>`:''}</div>
  </div>`;}
// Redrawn only when something changed: a button being reached with the keyboard keeps its focus between refreshes.
function mtRender(){const box=document.getElementById('mt_sessions');if(!box||!mtD)return;
  const h=mtSessions().map(mtCard).join('');if(box.dataset.h!==h){box.innerHTML=h;box.dataset.h=h;}}
// The form: what can be picked follows where the session runs (a PC, or the VM) and what is free.
function mtForm(){
  if(!mtD)return;const {d,vm,ms}=mtD,E=id=>document.getElementById(id);if(!E('mt_pc'))return;
  const inVm=E('mt_where_vm').checked,s=vm&&vm.session,run=mtRun(s);
  const fill=(e,h)=>{if(document.activeElement!==e&&e.dataset.h!==h){const keep=e.value;e.innerHTML=h;e.dataset.h=h;if([...e.options].some(o=>o.value===keep))e.value=keep;}};
  fill(E('mt_pc'),d.machines.map(m=>{const st=ms.find(x=>x.id===m.id)||{};
    return `<option value="${esc(m.id)}">${esc(m.name)}${m.ip?' · '+esc(m.ip):''}${m.group?' · group '+esc(m.group):''} · ${st.online?'on':'off'}</option>`;}).join('')||'<option value="">'+esc(_t('no_machine_registered_yet','no machine registered yet'))+'</option>');
  E('mt_pc').disabled=inVm;
  const pc=d.machines.find(m=>String(m.id)===E('mt_pc').value),win=E('mt_win').checked;
  // The VM runs a Windows golden; a PC can also open a Linux one, or a blank one to install.
  const golds=inVm?mtD.golds.filter(i=>vm&&vm.goldens.some(x=>x.name===i.name)):mtD.golds;
  fill(E('mt_golden'),golds.map(i=>`<option value="${esc(i.name)}">${esc(i.name)}${i.st?' · g'+esc(i.st.ver):''}</option>`).join('')||'<option value="">'+esc(_t('no_golden_yet_diskless_page','no golden yet (Diskless page)'))+'</option>');
  // First shown: the golden the chosen PC's group boots.
  if(!E('mt_golden').dataset.first){E('mt_golden').dataset.first='1';
    const g=pc&&golds.find(i=>i.groups.some(x=>grpSame(x,pc.group)));if(g)E('mt_golden').value=g.name;}
  E('mt_golden').disabled=!inVm&&!win;
  E('mt_golden_l').hidden=can('maintain');   // who may not keep Windows changes has no "Windows (C:) of golden" box before the list
  // Games disks: those served; on a PC, those its group gets.
  const was=new Set([...document.querySelectorAll('#mt_games input:checked')].map(i=>i.value));
  const gh=mtD.disks.map(i=>{const mine=inVm||!pc||!i.groups.length||i.groups.some(x=>grpSame(x,pc.group));
    const why=!i.st?'not served':!mine?'not for the group of this PC':'';
    return `<label class="form-check mb-0"${why?` title="${esc(why)}"`:''}><input class="form-check-input" type="checkbox" value="${esc(i.name)}"${was.has(i.name)&&!why?' checked':''}${why?' disabled':''}> <b>${esc(i.name)} (${esc(i.letter)}:)</b> <span class="text-body-secondary">${esc(_t('games_disk','games disk'))}${i.st?' · g'+esc(i.st.ver):''}${why?' · '+esc(why):''}</span></label>`;}).join('')
    ||'<span class="text-body-secondary small">'+esc(_t('no_games_disk_yet_iscsi_disks_page','no games disk yet (iSCSI Disks page)'))+'</span>';
  const gb=E('mt_games');if(gb.dataset.h!==gh){gb.innerHTML=gh;gb.dataset.h=gh;}
  E('mt_note').textContent=win?(inVm?'':_t('no_remote_screen_in_this_session','No Remote screen in this session.')):_t('windows_changes_are_discarded','Windows changes are discarded.');
  E('mt_vm_note').innerHTML=!inVm?'':vm&&vm.problem?`<span class="text-danger">${esc(_t('not_possible_on_this_server_yet_2','Not possible on this server yet'))}: ${esc(vm.problem)} (Diskless page, Server packages)</span>`
    :run?'<span class="text-body-secondary">'+esc(_t('the_vm_is_running_one_at_a_time_on_the_s','The VM is running: one at a time on the server'))+'.</span>'
    :s&&s.msg?`<span class="text-body-secondary">${esc(_t('last_vm_session','Last VM session'))}: ${esc(s.golden)} · ${esc(s.state)}${s.ended?' '+esc(new Date(s.ended*1000).toLocaleString()):''} · ${esc(s.msg)}</span>`:'';
  const st=E('mt_start');st.textContent=inVm?_t('start_the_vm','Start the VM'):_t('start_session','Start session')+(pc?' on '+pc.name:'');
  st.disabled=inVm?!vm||!!vm.problem||run:!pc;}
// Another PC: the golden its group boots is the one offered.
function mtPcChanged(){const pc=mtD&&mtD.d.machines.find(m=>String(m.id)===v('mt_pc'));
  const g=pc&&mtD.golds.find(i=>i.groups.some(x=>grpSame(x,pc.group))),e=document.getElementById('mt_golden');
  if(g&&[...e.options].some(o=>o.value===g.name))e.value=g.name;mtForm();}
async function mtStart(){
  const E=id=>document.getElementById(id),win=E('mt_win').checked,golden=v('mt_golden');
  const games=[...document.querySelectorAll('#mt_games input:checked')].map(i=>i.value);
  if(E('mt_where_vm').checked){
    if(!golden){mtSay(' ✗ pick the golden the VM runs');return;}
    if(!win&&!games.length){mtSay(' ✗ tick what to open for changes: Windows (C:), a games disk, or both');return;}
    await post('/api/vm/start',{golden,games,keep:win},'mt_msg',()=>_t('the_vm_is_starting_open_the_screen','the VM is starting: Open the screen'),loadMaint);return;}
  const id=+v('mt_pc'),s=mtD.vm&&mtD.vm.session,run=mtRun(s);
  if(!v('mt_pc')){mtSay(' ✗ pick the PC');return;}
  if(!win&&!games.length){mtSay(' ✗ tick what to open for changes: Windows (C:), a games disk, or both');return;}
  if(win&&!golden){mtSay(' ✗ pick the golden');return;}
  // Each of them is open in one place at a time.
  const want=[...(win?[mtItem('golden',golden)]:[]),...games.map(n=>mtItem('games',n))];
  for(const i of want){
    if(i.pc!=null&&i.pc!==id){mtSay(' ✗ '+mtName(i)+' is open on '+mtWho(i.pc)+': end that session first');return;}
    if(run&&(i.kind==='golden'?s.golden===i.name:(s.games||[]).some(x=>x.name===i.name))){mtSay(' ✗ '+mtName(i)+' is in the VM: shut it down first');return;}}
  const set=(i,to)=>j(i.kind==='golden'?'/api/diskless/maint':'/api/games/update',mk({name:i.name,id:to}));
  const done=[];
  try{for(const i of want)if(i.pc!==id){await set(i,id);done.push(i);}}
  catch(e){for(const i of done)await set(i,null).catch(()=>{});mtSay(' ✗ '+e.message+' — nothing was set up');loadMaint();return;}
  mtAsk=id;mtSay(' ✓ '+mtWho(id)+' is set up');
  await loadMaint();document.getElementById('mt_sessions').scrollIntoView({behavior:'smooth',block:'start'});}
const mtAskDone=()=>{mtAsk=null;mtRender();};
async function mtPower(action,id){const name=mtWho(id);
  if(!await sure((action==='restart'?_t('restart','Restart')+' ':_t('shut_down','Shut down')+' ')+name+' '+_t('now_whoever_is_using_it_loses_what_is_no','now? Whoever is using it loses what is not saved.')))return;
  try{const r=await j('/api/power',mk({action,ids:[id],delay:0,msg:''})),x=r.results[0];
    if(x&&x.ok){toast(name+': '+(action==='restart'?'restarting':_t('shutting_down','shutting down')));if(mtAsk===id)mtAsk=null;}else toast(name+': '+(x?x.msg:_t('not_done_2','not done')),true);}
  catch(e){toast(e.message,true);}
  loadMaint();}
async function mtWake(mac){try{await wake(mac);if(mtAsk!=null)mtAsk=null;}catch(e){toast(e.message,true);}mtRender();}
// End a PC's session: it is the maintenance / update machine of nothing any more (its next start is a normal one).
// What it wrote and nobody saved stays, under "No session". cancel = from the question right after the start.
async function mtEnd(id,cancel,quiet){
  const x=mtSessions().find(x=>x.pc===id);if(!x)return true;
  const {m,live}=mtPcOf(x),name=mtWho(id);
  if(!quiet&&live&&m.online){toast(name+' '+_t('is_in_the_session_shut_it_down_first','is in the session: shut it down first'),true);return false;}
  const left=x.items.filter(i=>mtBytes(i)>0);
  if(!quiet&&!await sure(cancel?_t('cancel_the_session_on','Cancel the session on')+' '+name+_t('nothing_has_happened_to_the_pc','? Nothing has happened to the PC.')
    :_t('end_the_session_on','End the session on')+' '+name+_t('its_next_start_is_a_normal_one_2','? Its next start is a normal one.')+(left.length?'\n\n'+_t('not_saved_yet','Not saved yet:')+' '+left.map(mtName).join(', ')+'. '+_t('that_work_stays_on_this_page_for_save_or','That work stays on this page for Save or Discard.'):'')))return false;
  let ok=true;
  for(const i of x.items)try{await j(i.kind==='golden'?'/api/diskless/maint':'/api/games/update',mk({name:i.name,id:null}));}catch(e){ok=false;toast(e.message,true);}
  if(mtAsk===id)mtAsk=null;
  if(!quiet){if(ok)toast(_t('session_on','Session on')+' '+name+' ended');await loadMaint();}
  return ok;}
const mtEndAsk=(id,cancel)=>mtEnd(id,cancel,false);
const mtSaveUrl=(i,what)=>'/api/'+(i.kind==='golden'?'diskless':'games')+'/'+what;
const mtSaveQ=i=>i.kind==='golden'?'Save the work on '+mtName(i)+' as its next version? Every machine gets it at its next start (and sets itself up again).'
  :'Save the update of '+mtName(i)+' as its new version? Each machine gets it at its next start.';
async function mtSave(kind,name){const i=mtItem(kind,name);if(!i||!await sure(mtSaveQ(i)))return;
  try{const r=await j(mtSaveUrl(i,'save'),mk({name}));toast(mtName(i)+': '+(r.status||'saved'));}catch(e){toast(e.message,true);}
  loadMaint();}
async function mtDiscard(kind,name){const i=mtItem(kind,name);if(!i||!await sure(_t('throw_the_work_on','Throw the work on')+' '+mtName(i)+' '+_t('away_it_cannot_be_brought_back','away? It cannot be brought back.')))return;
  try{await j(mtSaveUrl(i,'discard'),mk({name}));toast(mtName(i)+': discarded');}catch(e){toast(e.message,true);}
  loadMaint();}
// Every changed item of one session as its new version — games disks first, Windows last — then a PC's session ends.
async function mtSaveAll(key){
  const x=mtSessions().find(x=>x.key===key);if(!x)return;
  const todo=x.items.filter(i=>mtBytes(i)>0).sort((a,b)=>(a.kind==='golden')-(b.kind==='golden'));
  if(!todo.length||!await sure(_t('save_as_new_versions','Save as new versions:')+' '+todo.map(mtName).join(', ')+_t('every_machine_gets_them_at_its_next_star','?\n\nEvery machine gets them at its next start (Windows machines set themselves up again after a new Windows version).')
    +(x.pc!=null?'\n\n'+_t('the_session_on','The session on')+' '+mtWho(x.pc)+' '+_t('ends_with_it_its_next_start_is_a_normal','ends with it: its next start is a normal one.'):'')))return;
  const out=[];let bad=false;
  for(const i of todo){try{const r=await j(mtSaveUrl(i,'save'),mk({name:i.name}));out.push(mtName(i)+': '+(r.status||'saved'));}
    catch(e){bad=true;out.push(mtName(i)+': NOT saved — '+e.message);break;}}
  if(!bad&&x.pc!=null){await loadMaint();if(!await mtEnd(x.pc,false,true))out.push('the session could not be ended');}
  toast(out.join('\n'),bad);loadMaint();}
// The versions saved last, newest first (what each golden / games disk still keeps).
function mtSaved(){const tb=document.querySelector('#mt_saved tbody');if(!tb)return;
  const l=[...mtD.golds,...mtD.disks].flatMap(i=>((i.st&&i.st.versions)||[]).filter(x=>x.saved).map(x=>({i,x}))).sort((a,b)=>b.x.saved-a.x.saved).slice(0,8);
  tb.innerHTML=l.map(({i,x})=>`<tr><td class="mono">${esc(new Date(x.saved*1000).toLocaleString())}</td><td>${esc(mtName(i))}</td><td class="mono">g${esc(x.ver)}</td><td class="mono">${x.bytes?gbs(x.bytes):'—'}</td></tr>`).join('')
    ||'<tr><td colspan="4" class="mono">'+esc(_t('nothing_saved_yet','nothing saved yet'))+'</td></tr>';}
// The VM's size (owner), used from its next start.
function mtVmSize(){const r=mtD.vm,vc=document.getElementById('vm_cpus'),vg=document.getElementById('vm_gb');if(!r||!vc)return;
  if(document.activeElement!==vc&&document.activeElement!==vg){vc.value=r.cpus;vc.max=r.max_cpus;vg.value=r.mem_gb;vg.max=r.max_gb;}
  document.getElementById('vm_size_txt').textContent=_t('cpu_threads_and_gb_of_memory','{0} CPU threads and {1} GB of memory',[r.cpus,r.mem_gb]);
  document.getElementById('vm_size_max').textContent=_t('at_most_threads_and_gb_here_4_threads_an','at most {0} threads and {1} GB here: 4 threads and 4 GB always stay with the server. Used from the VM\'s next start.',[r.max_cpus,r.max_gb]);}
function vmSize(){post('/api/vm/size',{cpus:+v('vm_cpus'),mem_gb:+v('vm_gb')},'vm_msg',()=>_t('saved_used_from_the_vm_s_next_start','saved — used from the VM\'s next start'),loadMaint);}
const vmStop=force=>sure(force?_t('turn_the_vm_off_at_once_like_pulling_the','Turn the VM off at once, like pulling the plug? Unsaved work in Windows is lost; use it only if Windows hangs.'):_t('press_the_vm_s_power_button_windows_shut','Press the VM\'s power button? Windows shuts down (close what you are doing first).')).then(ok=>ok&&post('/api/vm/stop',{force},'mt_msg',r=>r.msg,loadMaint));
const startOnboard=()=>post('/api/onboard/start',{golden:v('ob_golden'),machine:+v('ob_machine')},'ob_msg',r=>r.status||'started',loadOnboard);
const retryOnboard=()=>post('/api/onboard/retry',{},'ob_msg',r=>r.status||'running',loadOnboard);
const cancelOnboard=()=>sure(_t('cancel_adding_hardware_a_running_vm_is_s','Cancel adding hardware? A running VM is stopped and its work thrown away.')).then(ok=>ok&&post('/api/onboard/cancel',{},'ob_msg',()=>'cancelled',loadOnboard));
// The installer ISO choice follows the OS chosen for the golden (Windows by default).
function dlIsoOptions(keep){const sel=document.getElementById('dl_iso');if(!sel||!dlData)return;
  const os=document.getElementById('dl_os').value,cur=keep??sel.value;
  sel.innerHTML='<option value="">— none —</option>'+dlData.isos.filter(i=>i.os===os).map(i=>
    `<option value="${esc(i.name)}"${i.name===cur?' selected':''}>${esc(i.name)}</option>`).join('');}
function dlOsChanged(){const os=document.getElementById('dl_os').value,sz=document.getElementById('dl_size');
  if(sz&&(sz.value==='256'||sz.value==='64'))sz.value=os==='linux'?'64':'256';dlIsoOptions('');}
const dlCall=(url,body,q,msg)=>(q?sure(q):Promise.resolve(true)).then(ok=>ok&&post(url,body,msg||'dl_msg',r=>r.status||'saved',loadDiskless));
const saveGolden=()=>dlCall('/api/diskless/golden',{name:v('dl_name'),os:v('dl_os'),size_gb:+v('dl_size'),iso:v('dl_iso')||null,groups:grpTicked('dl_groups')},null,'dl_fmsg');
const delGolden=name=>dlCall('/api/diskless/golden/delete',{name},'Delete golden '+name+', all its versions and every machine\'s layers of it?');
const isoOs=(name,el)=>dlCall('/api/diskless/iso/os',{name,os:el.value});
const delIso=name=>dlCall('/api/diskless/iso/delete',{name},'Delete '+name+' from the ISO library?');
// Windows on the machines: the boxes keep what was ticked until Save (the page reloads its data every few seconds).
let winDirty=false;
// The set-up step kept on the server, per Windows golden: the editor follows the golden picked, and what was typed
// is not replaced by a refresh.
let hookDirty=false;
document.addEventListener('input',e=>{if(e.target&&e.target.id==='hook_text')hookDirty=true;});
function hookFill(){const s=document.getElementById('hook_golden'),t=document.getElementById('hook_text');if(!s||!t||!dlData)return;
  const names=dlData.goldens.filter(x=>x.golden.os==='windows').map(x=>x.golden.name),cur=s.value;
  if(s.dataset.h!==names.join('|')){s.dataset.h=names.join('|');s.innerHTML=names.map(n=>`<option>${esc(n)}</option>`).join('');if(names.includes(cur))s.value=cur;}
  if(!hookDirty&&document.activeElement!==t){const x=dlData.goldens.find(x=>x.golden.name===s.value);t.value=x?x.hook||'':'';}}
function hookPick(){hookDirty=false;hookFill();}
const setHook=()=>post('/api/diskless/hook',{name:v('hook_golden'),script:document.getElementById('hook_text').value},'hook_msg',()=>{hookDirty=false;return 'saved - each machine runs it when it next sets itself up';},loadDiskless);
async function hookOut(golden,id){const o=document.getElementById('hook_out');
  try{const r=await j('/api/diskless/hook/out?name='+encodeURIComponent(golden)+'&id='+id);o.textContent=r.name+', '+new Date(r.at*1000).toLocaleString()+':\n'+r.text;}catch(e){o.textContent=e.message;}
  o.hidden=false;o.scrollIntoView({block:'nearest'});}
document.addEventListener('change',e=>{if(e.target&&/^win_(update|browser|drivers|games|defender|firewall|uac|gamemode)$/.test(e.target.id))winDirty=true;});
const setWindows=()=>{const c=id=>document.getElementById(id).checked;
  return post('/api/diskless/windows',{block_update:c('win_update'),block_browser_update:c('win_browser'),block_driver_search:c('win_drivers'),games_first:c('win_games'),defender_skip_games:c('win_defender'),firewall_off:c('win_firewall'),uac_no_prompt:c('win_uac'),game_mode:c('win_gamemode')},'win_msg',()=>_t('saved_each_windows_machine_sets_itself_u','saved - each Windows machine sets itself up again at its next start'),()=>{winDirty=false;return loadDiskless();});};
const setRoom=()=>post('/api/diskless/room',{pc_gb:+v('room_gb'),free_pct:+v('room_pct'),pagefile_gb:+v('room_pf')},'room_msg',()=>_t('saved_machines_get_it_at_their_next_star','saved - machines get it at their next start'),loadDiskless);
const setPlace=k=>dlCall('/api/diskless/volume',{kind:k,id:document.getElementById('dl_place_'+k).value},null,'dl_pmsg');
function editGolden(name){const g=dlData.goldens.find(x=>x.golden.name===name).golden;
  for(const [k,val] of [['dl_name',g.name],['dl_os',g.os],['dl_size',g.size_gb]])document.getElementById(k).value=val;
  grpBoxes('dl_groups',g.groups);
  dlIsoOptions(g.iso||'');}
// A new golden from a disk image: the Hybrid page's upload (VM folder or one file), to its own API; converted on the
// server as a job ("golden:<name>" in the jobs table, pushed over /api/events), then it joins the list.
async function dlUploadGolden(){
  const dir=[...document.getElementById('dlu_dir').files].filter(f=>/\.(vmdk|vmx|img|raw)$/i.test(f.name));
  const one=document.getElementById('dlu_file').files[0],files=dir.length?dir:(one?[one]:[]);
  const name=v('dlu_name').trim().toLowerCase(),msg=document.getElementById('dlu_msg');
  if(!files.length||!name){toast(_t('enter_a_name_choose_a_vm_folder_or_a_fil','Enter a name + choose a VM folder or a file'),true);return;}
  try{await uploadFiles('/api/diskless/golden',name,files,document.getElementById('dlu_prog'),msg,{os:v('dlu_os'),groups:grpTicked('dlu_groups')});}
  catch(e){say(msg,' ✗ '+e.message);return;}
  say(msg,' ✓ '+_t('upload_done','upload done'));
  watchJob('golden:'+name,msg,()=>loadDiskless().catch(()=>{}));}
// ISO upload: same chunked protocol as goldens / drivers, with the OS chosen (Windows by default).
async function uploadIso(){const f=document.getElementById('dl_isofile').files[0],msg=document.getElementById('dl_isomsg');
  if(!f){toast(_t('choose_an_installer_iso','Choose an installer .iso'),true);return;}
  const name=f.name.replace(/[^A-Za-z0-9._-]/g,'-'),os=v('dl_isoos'),prog=document.getElementById('dl_isoprog');
  try{await j('/api/diskless/iso/upload-start',mk({name,os}));
    const q=[];for(let o=0;o===0||o<f.size;o+=CHUNK)q.push(o);
    const t0=Date.now();let done=0;const bar=prog.firstElementChild;prog.style.display='';bar.style.width='0%';
    const file=new File([f],name);
    const lane=async()=>{while(q.length){const o=q.shift();
      try{await putChunk('/api/diskless/iso',name,file,o);}catch(e){q.length=0;throw e;}
      done+=Math.min(CHUNK,f.size-o);bar.style.width=done/f.size*100+'%';
      msg.textContent=' upload '+Math.round(done/f.size*100)+'% · '+(done/1e6/Math.max(1,(Date.now()-t0)/1000)).toFixed(0)+' MB/s';}};
    await Promise.all(Array.from({length:LANES},lane));
    await j('/api/diskless/iso/upload-done',mk({name,os}));say(msg,' ✓ '+name+' added');}
  catch(e){say(msg,' ✗ '+e.message);}
  loadDiskless();}

