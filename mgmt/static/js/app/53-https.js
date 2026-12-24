// ---- HTTPS for the web admin (tls.rs; owners) ----
const fpFmt=h=>(h||'').toUpperCase().match(/../g)?.join(':')||'';
async function loadTls(){if(!me.role)await loadMe();const el=document.getElementById('tls_info');if(!el||me.role!=='owner')return;
  let t;try{t=await j('/api/config/tls');}catch(e){say(el,' ✗ '+e.message);return;}
  document.getElementById('tls_on').checked=!!t.https;
  const until=t.until?new Date(t.until*1000):null,soon=until&&until-Date.now()<30*86400e3;
  el.innerHTML=(t.listening?_t('https_on_port','{0} HTTPS on port {1}',[ic('ok'),esc(t.port)]):_t('https_is_not_running_port_taken_see_logs','{0} HTTPS is not running (port {1} taken? see Logs) — the web admin is on plain HTTP',[ic('err'),esc(t.port)]))
    +`<br>${t.kind==='uploaded'?esc(_t('your_certificate','Your certificate')):esc(_t('self_signed_certificate','Self-signed certificate'))+(t.names?.length?' '+esc(_t('for','for'))+' '+esc(t.names.join(', ')):'')}`
    +(until?` · valid until <span class="${soon?'text-danger fw-semibold':''}">${esc(until.toLocaleDateString())}</span>${t.kind!=='uploaded'?' ('+esc(_t('renewed_by_itself','renewed by itself)')):''}`:'')
    +`<br>SHA-256 <span class="mono" style="word-break:break-all">${esc(fpFmt(t.sha256))}</span>`;}
async function tlsOn(el){const on=el.checked;
  if(!on&&!await sure(_t('serve_the_web_admin_on_plain_http_too_pa','Serve the web admin on plain http:// too? Passwords never travel, but the session and every page do, readable on the network.'))){el.checked=true;return;}
  await post('/api/config/tls',{https:on},'tls_msg',on?_t('https_only','HTTPS only'):_t('plain_http_too','plain HTTP too'),loadTls);}
async function tlsUpload(){const m=document.getElementById('tls_msg'),c=document.getElementById('tls_cert').files[0],k=document.getElementById('tls_key').files[0];
  if(!c||!k){say(m,' ✗ '+_t('pick_the_certificate_and_its_key','pick the certificate and its key'));return;}
  if(!await sure(_t('use_this_certificate_now_open_the_page_b','Use this certificate now? Open the page by a name it was made for, or browsers will warn.')))return;
  await post('/api/config/tls',{cert:await c.text(),key:await k.text()},'tls_msg',_t('in_use_reload_the_page','in use — reload the page'),loadTls);
  document.getElementById('tls_key').value='';}
async function tlsSelfSigned(){if(!await sure(_t('make_a_new_self_signed_certificate_brows','Make a new self-signed certificate? Browsers warn again once (new fingerprint).')))return;
  await post('/api/config/tls',{self_signed:true},'tls_msg',_t('new_certificate_in_use_reload_the_page','new certificate in use — reload the page'),loadTls);}
async function setTimeout_(){await j('/api/config/timeout',mk({seconds:+document.getElementById('timeout').value}));say(document.getElementById('to_msg'),' ✓ saved');}
// The boot menu on the PCs (boot.rs): off → each PC boots what the server holds for it, chosen on the Devices page.
async function setPcMenu(el){const on=el.checked;
  if(!on&&!await sure(_t('turn_the_boot_menu_on_the_pcs_off_every','Turn the boot menu on the PCs off?\n\nEvery PC then boots what the server holds for it, with no menu and no command line on its screen: the system chosen for it on the Devices page, else the automatic one of its group. A PC with nothing to boot waits and says so.'))){el.checked=true;return;}
  try{await j('/api/config/boot-menu',mk({on}));toast(on?_t('the_pcs_show_the_boot_menu_again','The PCs show the boot menu again'):_t('no_boot_menu_on_the_pcs_the_server_decid','No boot menu on the PCs: the server decides'));}catch(e){el.checked=!on;toast(e.message,true);}}
async function setBootDebug(el){const on=el.checked;
  try{await j('/api/config/boot-debug',mk({on}));toast(on?_t('boot_debug_screen_on','Boot debug screen on, from each PC\'s next start'):_t('boot_debug_screen_off','Boot debug screen off'));}catch(e){el.checked=!on;toast(e.message,true);}}
async function setSsd(){const m=document.getElementById('ssd_msg');
  try{await j('/api/config/ssd',mk({room_gb:+v('ssd_room'),warn_gb:+v('ssd_warn'),reboot_gb:+v('ssd_reboot'),pagefile_gb:+v('ssd_pagefile')}));say(m,' ✓ saved');}
  catch(e){say(m,' ✗ '+e.message);}}
// Golden download queue: "auto" (number from the link speed) or the admin's number; 0 = no queue.
let gsAuto=8;
function showGoldenStreams(c){const sel=document.getElementById('gs_mode');if(!sel)return;
  gsAuto=c.golden_streams_auto;const auto=c.golden_streams==='auto';sel.value=auto?'auto':'manual';
  document.getElementById('gs_n').value=auto?gsAuto:c.golden_streams;gsMode();
  document.getElementById('gs_info').textContent=_t('auto_now_downloading_waiting','Auto: {0} ({1}). Now: {2} downloading, {3} waiting.',[gsAuto,c.golden_link||_t('no_network_interface_found','no network interface found'),c.golden_active,c.golden_waiting]);}
function gsMode(){const auto=document.getElementById('gs_mode').value==='auto',n=document.getElementById('gs_n');
  n.disabled=auto;if(auto)n.value=gsAuto;}
async function setGoldenStreams(){const m=document.getElementById('gs_msg');
  const value=document.getElementById('gs_mode').value==='auto'?'auto':String(+v('gs_n'));
  try{await j('/api/config/golden-streams',mk({value}));say(m,' ✓ saved');}catch(e){say(m,' ✗ '+e.message);}}
async function setAlert(){const m=document.getElementById('al_msg');
  try{await j('/api/config/alert',mk({pct:+document.getElementById('alert_pct').value}));say(m,' ✓ saved');}catch(e){say(m,' ✗ '+e.message);}}
async function setZramReserve(){await j('/api/config/zram-reserve',mk({mb:+document.getElementById('zram_reserve').value}));say(document.getElementById('zr_msg'),' ✓ saved');}

