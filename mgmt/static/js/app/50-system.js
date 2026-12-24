// ---- system ----
async function loadCafe(){
  j('/api/config').then(c=>{const t=document.getElementById('timeout'),z=document.getElementById('zram_reserve');
    if(t)t.value=c.boot_timeout;if(z)z.value=c.zram_reserve_mb;
    const pm=document.getElementById('pc_menu');if(pm)pm.checked=c.pc_boot_menu!==false;
    const bd=document.getElementById('boot_debug');if(bd)bd.checked=!!c.boot_debug;
    const al=document.getElementById('alert_pct');if(al)al.value=c.alert_pct;
    for(const k of ['room','warn','reboot']){const e=document.getElementById('ssd_'+k);if(e)e.value=c['ssd_'+k+'_gb'];}
    const pf=document.getElementById('ssd_pagefile');if(pf)pf.value=c.pagefile_gb;
    showGoldenStreams(c);}).catch(()=>{});
  const c=await j('/api/cafe-user');
  const u=document.getElementById('cafe_user');if(u)u.value=c.user||'';
  const p=document.getElementById('cafe_password');if(p)p.placeholder=c.password_set?'(unchanged)':_t('set_a_password','set a password');}
async function saveCafe(){const m=document.getElementById('cafe_msg');
  // Password is write-only: send it only when the field is filled (blank = keep the stored one).
  const body={user:v('cafe_user')},pw=document.getElementById('cafe_password').value;if(pw)body.password=pw;
  try{await j('/api/cafe-user',mk(body));say(m,' ✓ saved');document.getElementById('cafe_password').value='';loadCafe();}
  catch(e){say(m,' ✗ '+e.message);}}
async function savePw(){const m=document.getElementById('pw_msg'),g=id=>document.getElementById(id).value;
  if(g('pw_new').length<8){say(m,' ✗ '+_t('password_short','at least 8 characters'));return;}
  if(g('pw_new')!==g('pw_new2')){say(m,' ✗ '+_t('password_mismatch','passwords do not match'));return;}
  // A fresh handshake with the current password; the new one goes as its verifier sealed with that handshake's key.
  say(m,' …');
  try{if(!me.user)await loadMe();
    const h=await handshake(me.user,g('pw_cur'));
    const r=await j('/api/password',mk({hs:h.hs,proof:h.proof,cred:sealPw(h.sk,me.user,g('pw_new'))}));
    if(!h.serverOk(r.server_proof))throw new Error(_t('the_server_could_not_prove_it_holds_this','the server could not prove it holds this account'));
    keepSk(h.sk);say(m,' ✓ '+_t('changed_your_other_sessions_signed_out','changed, your other sessions signed out'));
    for(const id of ['pw_cur','pw_new','pw_new2'])document.getElementById(id).value='';}
  catch(e){say(m,' ✗ '+e.message);}}
// Another account's new password, sealed with this session's key (crypto.js): it never crosses the network.
function sealFor(name,pw){if(pw.length<8)throw new Error(_t('password_at_least_8_characters','password: at least 8 characters'));
  const sk=sessionSk();if(!sk)throw new Error(_t('sign_out_and_in_again_this_browser_has_n','sign out and in again: this browser has no key to seal passwords with'));
  return sealPw(sk,name,pw);}
