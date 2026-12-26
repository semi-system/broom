// ---- accounts (users.rs; owners): who is signed in decides what the page shows (body[data-role]) ----
let me={};
async function loadMe(){try{me=await j('/api/auth/status');}catch(e){return;}
  // owner / the role's name: CSS shows the owner's controls to the owner, and each [data-perm] to who has it.
  document.body.dataset.role=me.role||'';
  document.body.dataset.perms=(me.perms||[]).join(' ');
  const w=document.getElementById('whoami');if(w)w.textContent=me.user?`${me.user} · ${me.role}`:'';
  // A secondary of a cluster (cluster.rs): what is changed there is refused.
  const f=document.getElementById('followbar');if(f){f.hidden=!me.primary;if(me.primary)f.querySelector('a').href=location.protocol+'//'+me.primary+'/';}}
async function loadUsers(){if(!me.role)await loadMe();
  const tb=document.querySelector('#users tbody');if(!tb||me.role!=='owner')return;
  const [u,ro]=await Promise.all([j('/api/users'),j('/api/roles')]);
  const names=ro.roles.map(r=>r.name);
  tb.innerHTML=u.map(x=>`<tr><td class="mono">${esc(x.name)}${x.name===me.user?' <span class="badge text-bg-secondary">you</span>':''}</td>
    <td><select class="form-select form-select-sm w-auto" data-change="userRole" data-args="${esc(JSON.stringify([x.name]))}">${[...new Set([...names,x.role])].map(r=>`<option${r===x.role?' selected':''}>${esc(r)}</option>`).join('')}</select>${names.includes(x.role)?'':' <span class="text-danger small">'+esc(_t('this_role_no_longer_exists_the_account_c','this role no longer exists: the account can only look'))+'</span>'}</td>
    <td><div class="d-flex gap-1">${x.name===me.user?'':`<button class="btn btn-sm btn-outline-secondary" ${act('userPw',x.name,x.role)}>${esc(_t('new_password','New password'))}</button> <button class="btn btn-sm btn-outline-danger" ${act('userDel',x.name)}>${esc(_t('delete','Delete'))}</button>`}</div></td></tr>`).join('');
  const sel=document.getElementById('us_role');
  if(sel){const keep=sel.value||'staff';sel.innerHTML=[...names].reverse().map(r=>`<option${r===keep?' selected':''}>${esc(r)}</option>`).join('');}
  renderRoles(ro);}
// Roles (users.rs): owner and staff are fixed; the others are a name + ticked permissions. Saved per role.
function renderRoles(ro){const tb=document.querySelector('#roles tbody');if(!tb)return;
  tb.innerHTML=ro.roles.map(r=>`<tr data-role-row="${esc(r.name)}"><td class="mono">${esc(r.name)}${r.builtin?' <span class="badge text-bg-secondary">'+esc(_t('built_in','built in'))+'</span>':''}</td>
    <td>${r.name==='owner'?'<span class="small text-body-secondary">everything</span>':ro.perms.map(p=>`<label class="form-check form-check-inline mb-0 small" title="${esc(p.text)}"><input class="form-check-input" type="checkbox" value="${esc(p.id)}"${r.perms.includes(p.id)?' checked':''}${r.builtin?' disabled':''}> ${esc(p.id)}</label>`).join('')}</td><td class="small">${esc(r.users)}</td>
    <td>${r.builtin?'':`<div class="d-flex gap-1"><button class="btn btn-sm btn-outline-primary" ${act('roleSave',r.name)}>${esc(_t('save','Save'))}</button> <button class="btn btn-sm btn-outline-danger" ${act('roleDel',r.name)}>${esc(_t('delete','Delete'))}</button></div>`}</td></tr>`).join('');}
const rolePerms=name=>[...document.querySelectorAll(`#roles tr[data-role-row="${CSS.escape(name)}"] input:checked`)].map(i=>i.value);
const roleSave=name=>post('/api/roles',{name,perms:rolePerms(name)},'ro_msg',()=>name+' '+_t('saved_counts_from_their_next_click','saved - counts from their next click'),loadUsers);
const roleAdd=()=>post('/api/roles',{name:v('ro_name').toLowerCase(),perms:[]},'ro_msg',()=>_t('added_tick_what_it_may_do_then_save','added - tick what it may do, then Save'),loadUsers);
async function roleDel(name){if(await sure(_t('delete_role','Delete role')+' '+name+'?'))post('/api/roles/delete',{name},'ro_msg',()=>name+' deleted',loadUsers);}
const userCall=(url,body,done)=>post(url,body,'us_msg',done,loadUsers);
async function userAdd(){const name=v('us_name').toLowerCase(),p=document.getElementById('us_pw');let cred;
  try{cred=sealFor(name,p.value);}catch(e){say(document.getElementById('us_msg'),' ✗ '+e.message);return;}
  await userCall('/api/users',{name,role:document.getElementById('us_role').value,cred},name+' saved');p.value='';}
const userRole=(name,el)=>userCall('/api/users',{name,role:el.value},name+' is now '+el.value);
async function userPw(name,role){const p=await ask(_t('new_password_for','New password for')+' '+name,_t('at_least_8_characters_their_open_session','At least 8 characters. Their open sessions end.'),'');
  if(p==null)return;let cred;
  try{cred=sealFor(name,p);}catch(e){say(document.getElementById('us_msg'),' ✗ '+e.message);return;}
  userCall('/api/users',{name,role,cred},'password of '+name+' changed');}
async function userDel(name){if(await sure(_t('delete_account','Delete account')+' '+name+_t('their_open_sessions_end','? Their open sessions end.')))userCall('/api/users/delete',{name},name+' deleted');}
