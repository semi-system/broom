// ---- helpers ----
function v(id){return document.getElementById(id).value.trim()}
function mk(body){return {method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify(body)}}
// POST `body`, its outcome in message element `msg` (`ok`: text, or made from the answer), then `reload` the page's list.
async function post(url,body,msg,ok,reload){const m=document.getElementById(msg);
  try{const r=await j(url,mk(body));say(m,' ✓ '+(typeof ok==='function'?ok(r):ok));}catch(e){say(m,' ✗ '+e.message);}
  if(reload)reload();}
// What the admin should know (notices.rs), on every page until dismissed (the owner): redrawn only when it changed.
let noticeIds=null;
async function loadNotices(){const b=document.getElementById('noticebar');if(!b)return;
  let l;try{l=await j('/api/notices');}catch(e){return;}
  const key=l.map(x=>x.id).join(',');if(key===noticeIds)return;noticeIds=key;b.hidden=!l.length;
  b.innerHTML=l.slice().reverse().map(x=>`<div class="alert alert-warning d-flex gap-2 align-items-start py-2 mb-2" role="alert">
    <div class="flex-grow-1"><span class="small text-body-secondary">${esc(new Date(x.at*1000).toLocaleString())}${x.n>1?' · seen '+esc(x.n)+' times':''}</span><br>${esc(x.text)}</div>
    <button class="btn btn-sm btn-outline-secondary" data-owner ${act('noticeDismiss',x.id)}>${esc(_t('dismiss','Dismiss'))}</button></div>`).join('')
    +(l.length>1?`<div class="text-end mb-2"><button class="btn btn-sm btn-link" data-owner ${act('noticeDismiss',null)}>${esc(_t('dismiss_all','Dismiss all'))}</button></div>`:'');}
async function noticeDismiss(id){try{await j('/api/notices/dismiss',mk(id==null?{}:{id}));}catch(e){toast(e.message,true);}noticeIds=null;loadNotices();}
async function dlRebuild(golden,id,name){
  if(!await sure(_t('set_up_again_at_its_next_start_its_base','Set {0} up again? At its next start its base is dropped: its name, Remote agent key and first-boot setup are made anew.',[name])))return;
  try{const r=await j('/api/diskless/rebuild',mk({name:golden,id}));toast(r.status);}catch(e){toast(e.message,true);}}
// Non-blocking notification (Bootstrap toast, bottom right); errors stay longer and in red.
function toast(msg,err){const t=document.getElementById('toast');
  document.getElementById('toast_text').textContent=msg;
  t.classList.toggle('text-danger-emphasis',!!err);t.classList.toggle('bg-danger-subtle',!!err);t.classList.toggle('border-danger',!!err);
  bootstrap.Toast.getInstance(t)?.dispose();   // the delay is fixed per instance
  new bootstrap.Toast(t,{delay:err?6000:3500}).show();}
// The app's dialog (#dlg in index.html) instead of prompt() / confirm(), which a browser lets the user silence.
// ask(): the typed text, or null on Cancel / Esc (multi = a textarea). sure(): true on OK. Both resolve once the
// dialog is fully hidden, so the caller can open it again at once (asking again after a bad value).
function dialog(title,text,value,multi){
  const $=id=>document.getElementById(id),m=$('dlg'),f=$(multi?'dlg_area':'dlg_input');
  $('dlg_title').textContent=title;$('dlg_text').textContent=text||'';$('dlg_text').hidden=!text;
  $('dlg_input').hidden=$('dlg_area').hidden=true;
  if(value!=null){f.hidden=false;f.value=value;}
  return new Promise(done=>{let ok=false;
    $('dlg_form').onsubmit=e=>{e.preventDefault();ok=true;bootstrap.Modal.getInstance(m).hide();};
    m.addEventListener('shown.bs.modal',()=>(value!=null?f:$('dlg_ok')).focus(),{once:true});
    m.addEventListener('hidden.bs.modal',()=>done(value!=null?(ok?f.value:null):ok),{once:true});
    bootstrap.Modal.getOrCreateInstance(m).show();});
}
const ask=(title,text,value,multi)=>dialog(title,text,value??'',multi);
const sure=text=>dialog(_t('confirm','Confirm'),text);
// The server asks for the password once more (428, auth.rs): a fresh handshake, good for five minutes.
async function pwAgain(){const f=document.getElementById('dlg_input');if(!me.user)await loadMe();
  f.type='password';let pw;
  try{pw=await ask(_t('pw_again','Your password'),_t('pw_again_why','Servers are only added, removed or put in charge with the password of {0}. It counts for 5 minutes.',[me.user]),'');}
  finally{f.type='text';f.value='';}
  if(!pw)throw new Error(_t('pw_again_needed','nothing was changed: the password is needed'));
  const h=await handshake(me.user,pw),r=await authPost('/api/password/again',{hs:h.hs,proof:h.proof});
  if(!h.serverOk(r.server_proof))throw new Error(_t('the_server_could_not_prove_it_holds_this','the server could not prove it holds this account'));}

