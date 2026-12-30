// ---- Update (update.rs; owners) ----
let updTimer=null;
const BUSY_LABEL={iscsi:'PCs connected (iSCSI)',upload:'upload / capture',deploy:'deploy','image-job':'image job',benchmark:'benchmark','add-hardware':'Add hardware','maintenance-vm':'maintenance VM',diagnostics:'diagnostics',packages:'package install'};
const updBusyText=a=>a.map(b=>`${b.count} × ${BUSY_LABEL[b.kind]||b.kind}${b.detail?' ('+b.detail+')':''}`).join(' · ');
async function loadUpdate(){clearTimeout(updTimer);if(!me.role)await loadMe();
  const el=document.getElementById('upd_info');if(!el||me.role!=='owner')return;
  let s;try{s=await j('/api/update/status');}catch(e){say(el,' ✗ '+e.message);return;}
  el.innerHTML=`Running <span class="mono">${esc(s.version)}</span> ${s.runtime.kind==='service'?`as the service <span class="mono">${esc(s.runtime.unit)}</span>`:esc(_t('by_hand','by hand'))} from <span class="mono">${esc(s.exe)}</span>`
    +(!s.latest?'<br>'+esc(_t('latest_release_not_checked_yet','Latest release: not checked yet'))+'.'
      :s.latest.error?`<br>${ic('err')} Latest release: ${esc(s.latest.error)}`
      :`<br>${esc(_t('latest_release','Latest release'))}: <span class="mono">${esc(s.latest.tag)}</span> ${s.latest.newer?`${ic('warn')} newer`:`${ic('ok')} you have it`}`);
  document.getElementById('upd_busy').innerHTML=s.busy?_t('running_now','{0} Running now: {1}',[ic('warn'),esc(updBusyText(s.activity))]):_t('nothing_is_running_on_the_server','{0} Nothing is running on the server.',[ic('ok')]);
  const r=s.result,res=document.getElementById('upd_result'),bits=[];
  if(r)bits.push(`${ic(r.ok?'ok':'err')} ${esc(r.msg)} <span class="text-body-secondary">(${esc(new Date(r.when*1000).toLocaleString())})</span>`
    +(r.log?`<details><summary>${esc(_t('log_of_the_failed_start','Log of the failed start'))}</summary><pre class="small mono mb-0" style="max-height:18em;overflow:auto">${esc(r.log)}</pre></details>`:''));
  if(s.note)bits.push(`${ic('warn')} ${esc(s.note)}`);
  if(s.at)bits.push(`${ic('wait')} Scheduled for ${esc(new Date(s.at*1000).toLocaleString())}`);
  res.innerHTML=bits.join('<br>')+((r||s.note)?' <button class="btn btn-sm btn-link p-0 ms-2" data-click="updDismiss">'+esc(_t('dismiss','Dismiss'))+'</button>':'');
  const c=document.getElementById('upd_cluster');c.hidden=!s.cluster;
  c.textContent=s.cluster==='primary'?_t('upd_cluster_primary','Here for all servers of the cluster: they are updated one after the other, this one last.')
    :s.cluster?_t('upd_cluster_secondary','The primary updates all servers of the cluster: the automatic update and the schedule are chosen on its page.'):'';
  document.getElementById('upd_auto').checked=!!s.auto;document.getElementById('upd_auto').disabled=s.cluster==='secondary';
  if(curPage==='system')updTimer=setTimeout(loadUpdate,5000);}
async function updCheck(){const m=document.getElementById('upd_msg');say(m,' ⏳ '+_t('asking_github','asking GitHub…'));
  try{await j('/api/update/check',mk({}));say(m,'');}catch(e){say(m,' ✗ '+e.message);}loadUpdate();}
// Install: the server answers 409 {activity, downgrade} until the sysadmin has seen what a restart cuts off.
async function updApply(tag){const m=document.getElementById('upd_msg'),body=tag?{tag}:{};let r;
  say(m,' ⏳ checking…');
  for(;;){
    try{r=await j('/api/update/apply',mk(body));break;}
    catch(e){let d=null;try{d=JSON.parse(e.message);}catch(_){}
      if(!d||d.error!=='confirm'){say(m,' ✗ '+e.message);return;}
      const t=[];
      if(d.activity.length)t.push('Running now: '+updBusyText(d.activity)+'.\n\nUpdating restarts the server and cuts these off.');
      if(d.downgrade)t.push('This is an OLDER release than the one running. Its database may not understand what the newer one wrote; a copy of the database is kept next to it (bootrom.db.before-'+d.tag+').');
      if(!await sure(t.join('\n\n')+'\n\n'+_t('update_to','Update to')+' '+d.tag+' anyway?')){say(m,'');return;}
      body.confirm=true;}}
  if(/^already/.test(r.msg)){say(m,' ✓ '+r.msg);return;}
  say(m,' ⏳ '+r.msg);
  let down=false;
  for(let i=0;i<150;i++){await new Promise(f=>setTimeout(f,2000));
    try{const x=await fetch('/api/auth/status',{cache:'no-store'});if(x.ok&&(down||i>10)){location.reload();return;}}catch(_){down=true;}}
  say(m,' ✗ '+_t('the_server_did_not_answer_again_in_5_min','the server did not answer again in 5 minutes — look at its log'));}
const updNow=()=>updApply('');
function updTag(){const t=document.getElementById('upd_tag').value.trim();
  if(!/^\d{4}-\d\d-\d\dT\d\d-\d\d-\d\dZ$/.test(t)){say(document.getElementById('upd_msg'),' ✗ '+_t('a_release_tag_looks_like_2026_12_13t00_5','a release tag looks like 2026-12-13T00-51-49Z'));return;}
  return updApply(t);}
async function updAuto(el){const on=el.checked;
  try{await j('/api/update/settings',mk({auto:on}));toast(on?_t('updating_by_itself_only_while_nothing_ru','Updating by itself (only while nothing runs)'):_t('automatic_updates_off','Automatic updates off'));}catch(e){el.checked=!on;toast(e.message,true);}}
async function updSchedule(){const m=document.getElementById('upd_at_msg'),v=document.getElementById('upd_at').value;
  if(!v){say(m,' ✗ '+_t('pick_a_date_and_time','pick a date and time'));return;}
  await post('/api/update/settings',{at:Math.floor(new Date(v).getTime()/1000)},'upd_at_msg','scheduled',loadUpdate);}
async function updUnschedule(){await post('/api/update/settings',{clear_at:true},'upd_at_msg',_t('schedule_cancelled','schedule cancelled'),loadUpdate);}
async function updDismiss(){try{await j('/api/update/dismiss',mk({}));}catch(e){toast(e.message,true);}loadUpdate();}
