// Bootstrap colour mode follows the OS (light / dark), also when it changes while the page is open.
const darkQ=matchMedia('(prefers-color-scheme: dark)');
const setTheme=()=>document.documentElement.dataset.bsTheme=darkQ.matches?'dark':'light';
setTheme();darkQ.addEventListener('change',setTheme);
async function j(url,opt){let r=await fetch(url,opt);
  if(r.status===428){await pwAgain();r=await fetch(url,opt);}
  if(r.status===401){location.replace('/login');throw new Error(_t('login_required','login required'));}
  if(!r.ok)throw new Error(await r.text());return r.json()}
const esc=s=>(s==null?'':String(s)).replace(/[&<>"'`]/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;','`':'&#96;'}[c]));
// Icons = symbols of /icons.svg, drawn in the text colour (class n colours ok / err / wait / warn; '' = none).
const ICON_LABEL={ok:'ok',err:'error',wait:'working',warn:'warning'};
const ic=(n,c)=>`<svg class="ic ${c??n}" ${ICON_LABEL[n]?`role="img" aria-label="${ICON_LABEL[n]}"`:'aria-hidden="true"'}><use href="/icons.svg#${n}"/></svg>`;
// Status text keeps its ✓ / ✗ / ⏳ marks (the server's job statuses start with them, and code checks them):
// say() shows it in el, escaped, with the marks drawn as icons.
const MARK={'✓':'ok','✗':'err','⏳':'wait'};
function say(el,t){if(el)el.innerHTML=esc(t).replace(/[✓✗⏳]/g,c=>ic(MARK[c]));}
// Badges used in several tables: machine on/off, image OS.
const led=on=>`<span class="badge ${on?'text-bg-success':'text-bg-secondary'}">${esc(_t(on?'on':'off',on?'ON':'OFF'))}</span>`;
const osPill=os=>`<span class="badge rounded-pill ${os==='linux'?'text-bg-success':'text-bg-info'}">${esc(os==='linux'?_t('linux','Linux'):os==='windows'?_t('windows','Windows'):os)}</span>`;
// No data in inline JS (onclick="f('${esc(x)}')" is unsafe: the browser decodes &#39; back to ' before running
// it; the CSP blocks inline handlers anyway). Elements name an ACTIONS entry in data-click / data-change /
// data-input and carry JSON args in data-args; one listener per event type calls ACTIONS[name](...args, el, event).
const act=(name,...args)=>`data-click="${name}" data-args="${esc(JSON.stringify(args))}"`;
for(const ev of ['click','change','input'])document.addEventListener(ev,e=>{
  const el=e.target.closest&&e.target.closest('[data-'+ev+']');if(!el)return;
  const f=ACTIONS[el.dataset[ev]];if(f)f(...JSON.parse(el.dataset.args||'[]'),el,e);
});

// ---- pick, don't type: the groups Broom knows (in use, or made on the Groups page) fill lists and tick boxes ----
let grpNames=[];
async function loadGroupNames(){try{grpNames=(await j('/api/groups')).groups||[];}catch(e){}return grpNames;}
const grpSame=(a,b)=>(a||'').toLowerCase()===(b||'').toLowerCase();
const GRP_NEW='+new';   // no group can be called that (letters / digits / _ / -)
// A list's options. none = what "no group" is called there (null = no such choice); cur = the chosen one, kept even
// when it is no group any more; fresh = also "New group…" (grpNew asks for its name and makes it).
function grpOpts(cur,none,fresh){
  const l=!cur||grpNames.some(g=>grpSame(g,cur))?grpNames:[...grpNames,cur];
  return (none==null?'':`<option value="">${esc(none)}</option>`)+l.map(g=>`<option value="${esc(g)}"${grpSame(g,cur)?' selected':''}>${esc(g)}</option>`).join('')
    +(fresh?`<option value="${esc(GRP_NEW)}">${esc(_t('new_group_2','New group…'))}</option>`:'');}
// The list `id` filled, its choice kept (cur given = that one chosen instead).
function grpFill(id,none,fresh,cur){const e=document.getElementById(id);if(!e||document.activeElement===e)return;
  e.innerHTML=grpOpts(cur===undefined?(e.value===GRP_NEW?'':e.value):cur,none,fresh);}
// "New group…" chosen in a list: its name is asked, the group made, and chosen in that list.
async function grpNew(el){if(el.value!==GRP_NEW)return;
  const none=el.options[0]&&el.options[0].value===''?el.options[0].textContent:null;
  const n=((await ask(_t('new_group','New group'),_t('its_name_letters_digits_and_at_most_32','Its name (letters, digits, _ and -, at most 32):')))||'').trim();
  let cur='';
  if(n){try{await j('/api/groups/create',mk({name:n}));await loadGroupNames();cur=n;}catch(e){toast(e.message,true);}}
  el.innerHTML=grpOpts(cur,none,true);}
// Tick boxes, one per group, in element `id`; on = the ticked names (one that is no group any more keeps its box).
function grpBoxes(id,on){const e=document.getElementById(id);if(!e)return;on=on||[];
  const l=[...grpNames,...on.filter(x=>!grpNames.some(g=>grpSame(g,x)))];
  e.innerHTML=l.map(g=>`<label class="form-check mb-0"><input class="form-check-input" type="checkbox" value="${esc(g)}"${on.some(x=>grpSame(x,g))?' checked':''}> ${esc(g)}</label>`).join('')
    ||'<span class="text-body-secondary">'+esc(_t('no_group_yet_groups_page','no group yet (Groups page)'))+'</span>';}
const grpTicked=id=>[...document.querySelectorAll('#'+CSS.escape(id)+' input:checked')].map(e=>e.value);

// ---- tabs: load HTML fragments on demand (/ui/<page>) + only load data for the tab being viewed ----
const loaders={machines:()=>{loadDispLists().catch(()=>{});loadSessionMarks().then(()=>curPage==='machines'&&allMachines.length&&renderMachines());return loadStatus();},remote:loadRemote,server:loadServer,servers:loadServers,devices:loadDevices,groups:loadGroups,images:loadImages,games:loadGames,diskless:loadDiskless,maintenance:loadMaint,drivers:loadDrivers,network:loadDhcp,windows:loadCafe,system:()=>{loadCafe();loadUsers();loadTls();loadUpdate();},benchmark:loadBench,diagnostics:loadDiag,logs:loadLogs,disks:loadServerDisks};
const fragCache={};
let curPage=null;
async function showPage(p){
  if(iscsiES&&p!=='server'){iscsiES();iscsiES=null;}
  if(p!=='remote'){if(rmWs){rmWs.onclose=null;rmWs.close();rmWs=null;rmCtx=null;}rmCloseDec();closeWall();}
  document.querySelectorAll('nav a').forEach(x=>x.classList.toggle('active',x.dataset.page===p));
  const grp=document.querySelector(`nav a[data-page="${CSS.escape(p)}"]`)?.closest('details');if(grp)grp.open=true; // its group shows
  if(fragCache[p]===undefined){
    try{const r=await fetch('/ui/'+p);
      if(r.status===401){location.replace('/login');return;} // session expired: never cache the "login required" text
      if(!r.ok)throw new Error(r.status);
      fragCache[p]=await r.text();}
    catch(e){document.getElementById('main').innerHTML='<p class="form-text">'+esc(_t('failed_to_load_page','failed to load page'))+' '+p+'</p>';return;}
  }
  document.getElementById('main').innerHTML=fragCache[p];
  await i18nReady;applyI18n(document.getElementById('main'));fillLang(document.getElementById('main'));
  curPage=p;
  if(loaders[p])loaders[p]();
}
// Page from the URL (/machines, /images, ...); "/" or unknown → machines.
const pageFromPath=()=>{const p=location.pathname.slice(1);return loaders[p]?p:'machines';};
document.querySelectorAll('nav a').forEach(a=>a.onclick=e=>{
  if(e.ctrlKey||e.metaKey||e.shiftKey||e.button!==0)return;   // new tab/window: let the browser handle it
  e.preventDefault();
  bootstrap.Offcanvas.getInstance('#sidebar')?.hide();   // small screens: close the slid-in menu
  if(a.dataset.page!==curPage)history.pushState(null,'','/'+a.dataset.page);
  showPage(a.dataset.page);
});
window.onpopstate=()=>showPage(pageFromPath());
// Menu groups: folded by default, each one's open/closed remembered in this browser (localStorage may be off: then
// everything just starts folded, the current page's group open).
document.querySelectorAll('nav details[data-group]').forEach(d=>{
  const k='navgrp:'+d.dataset.group;
  try{if(localStorage.getItem(k)==='1')d.open=true;}catch(e){}
  d.addEventListener('toggle',()=>{try{localStorage.setItem(k,d.open?'1':'0');}catch(e){}});
});

